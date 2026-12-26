//! Android screens through the emulator's own control port, which speaks gRPC on this
//! machine: pictures as raw pixels, made JPEGs here, and touches, keys and the clipboard.
//! What is on the screen comes from Android's `uiautomator`.
//!
//! The port's token stays in the daemon and out of its log.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use bytes::Bytes;
use pu_core::protocol::{SimButton, SimKeyAction, SimOrientation, SimTouchPhase};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use super::android::Adb;
use super::input::{join, unturned};
use super::seams::*;
use super::{SimError, SimResult, keys};

const SERVICE: &str = "/android.emulation.control.EmulatorController/";
const CONNECT: Duration = Duration::from_secs(20);
const ANSWER: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_millis(400);
/// Video streams that fail in a row before the screen counts as lost.
const TRIES: u32 = 8;
/// More than any screen's pixels.
const MOST_MESSAGE: usize = 64 * 1024 * 1024;
const JPEG_QUALITY: u8 = 75;
/// A wheel is a finger here, which lifts once the wheel rests this long.
const WHEEL_REST: Duration = Duration::from_millis(120);
/// How long the phone gets to take over the clipboard.
const CLIPBOARD: Duration = Duration::from_millis(400);
/// How many events of its keyboard the phone surely holds while it is too busy to read them.
/// Linux keeps 64, and throws them all away when one more comes.
const QUEUE: usize = 32;
/// `uiautomator` refuses while something on the screen keeps moving.
const LOOKS: u32 = 3;

fn failed(what: impl std::fmt::Display) -> SimError {
    SimError::new("SIM_FAILED", format!("the emulator's screen: {what}"))
}

// --- Messages (protobuf) ---

/// One message as it goes over the wire. Only what this needs of protobuf.
#[derive(Default)]
struct Message(Vec<u8>);

impl Message {
    fn varint(&mut self, mut value: u64) {
        while value > 0x7f {
            self.0.push((value & 0x7f) as u8 | 0x80);
            value >>= 7;
        }
        self.0.push(value as u8);
    }

    fn number(mut self, field: u64, value: u64) -> Self {
        self.varint(field << 3);
        self.varint(value);
        self
    }

    fn bytes(mut self, field: u64, value: &[u8]) -> Self {
        self.varint(field << 3 | 2);
        self.varint(value.len() as u64);
        self.0.extend_from_slice(value);
        self
    }
}

enum Value<'a> {
    Number(u64),
    Bytes(&'a [u8]),
}

fn read_varint(bytes: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (byte, rest) = bytes.split_first()?;
        *bytes = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

fn take<'a>(bytes: &mut &'a [u8], count: usize) -> Option<&'a [u8]> {
    let (taken, rest) = bytes.split_at_checked(count)?;
    *bytes = rest;
    Some(taken)
}

/// The fields of a message, or `None` when it is cut short.
fn fields(mut bytes: &[u8]) -> Option<Vec<(u64, Value<'_>)>> {
    let mut fields = Vec::new();
    while !bytes.is_empty() {
        let tag = read_varint(&mut bytes)?;
        let value = match tag & 7 {
            0 => Value::Number(read_varint(&mut bytes)?),
            1 => Value::Bytes(take(&mut bytes, 8)?),
            2 => {
                let length = usize::try_from(read_varint(&mut bytes)?).ok()?;
                Value::Bytes(take(&mut bytes, length)?)
            }
            5 => Value::Bytes(take(&mut bytes, 4)?),
            _ => return None,
        };
        fields.push((tag >> 3, value));
    }
    Some(fields)
}

/// RGB, three bytes a pixel, no larger than `longest` on a side.
fn image_format(longest: u32) -> Message {
    const RGB888: u64 = 2;
    Message::default()
        .number(1, RGB888)
        .number(3, longest.into())
        .number(4, longest.into())
}

/// The pixels in an `Image` message, with their width and height. The emulator also sends
/// empty ones, when the screen turns off.
fn pixels(message: &[u8]) -> Option<(u32, u32, &[u8])> {
    let (mut width, mut height, mut pixels) = (0, 0, &[][..]);
    for (field, value) in fields(message)? {
        match (field, value) {
            (1, Value::Bytes(format)) => {
                for (field, value) in fields(format)? {
                    match (field, value) {
                        (3, Value::Number(n)) => width = u32::try_from(n).ok()?,
                        (4, Value::Number(n)) => height = u32::try_from(n).ok()?,
                        _ => {}
                    }
                }
            }
            (4, Value::Bytes(bytes)) => pixels = bytes,
            _ => {}
        }
    }
    let whole = u64::from(width) * u64::from(height) * 3;
    (whole > 0 && whole == pixels.len() as u64).then_some((width, height, pixels))
}

fn picture(message: &[u8]) -> Option<Picture> {
    let (width, height, pixels) = pixels(message)?;
    let mut jpeg = Vec::with_capacity(pixels.len() / 16);
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY)
        .encode(pixels, width, height, image::ExtendedColorType::Rgb8)
        .ok()?;
    Some(Picture {
        data: base64::engine::general_purpose::STANDARD.encode(&jpeg),
        width,
        height,
    })
}

/// Fingers at `points`, in pixels of the upright panel, down or lifted.
fn touches(points: &[(f64, f64)], down: bool) -> Message {
    let mut message = Message::default();
    for (finger, (x, y)) in points.iter().enumerate() {
        let touch = Message::default()
            .number(1, x.max(0.0).round() as u64)
            .number(2, y.max(0.0).round() as u64)
            .number(3, finger as u64)
            .number(4, u64::from(down));
        message = message.bytes(1, &touch.0);
    }
    message
}

/// A key by its Linux code.
fn key(code: u32, action: SimKeyAction) -> Message {
    const LINUX: u64 = 1;
    let action = match action {
        SimKeyAction::Down => 0,
        SimKeyAction::Up => 1,
    };
    Message::default()
        .number(1, LINUX)
        .number(2, action)
        .number(3, code.into())
}

/// One of the phone's buttons, pressed and let go.
fn button(name: &str) -> Message {
    const PRESS: u64 = 2;
    Message::default()
        .number(2, PRESS)
        .bytes(4, name.as_bytes())
}

// --- The control port ---

#[derive(Debug, Clone, PartialEq)]
struct Port {
    port: u16,
    token: Option<String>,
}

/// Where running emulators say how to reach them, by platform.
fn notes() -> Vec<PathBuf> {
    let set = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let home = std::env::home_dir().unwrap_or_default();
    [
        Some(home.join("Library/Caches/TemporaryItems")),
        set("XDG_RUNTIME_DIR"),
        set("LOCALAPPDATA").map(|dir| dir.join("Temp")),
        Some(std::env::temp_dir()),
        Some(home.join(".android")),
    ]
    .into_iter()
    .flatten()
    .map(|dir| dir.join("avd/running"))
    .collect()
}

/// The control ports noted in `folders` for the emulator `adb` calls `serial`, newest
/// first: one that crashed leaves its note behind.
fn ports(folders: &[PathBuf], serial: &str) -> Vec<Port> {
    let console = serial.trim_start_matches("emulator-");
    let mut found = Vec::new();
    for entry in folders
        .iter()
        .filter_map(|folder| std::fs::read_dir(folder).ok())
        .flat_map(|entries| entries.flatten())
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("pid_") || !name.ends_with(".ini") {
            continue;
        }
        let Ok(note) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        let value = |key: &str| {
            note.lines().find_map(|line| {
                let (name, value) = line.split_once('=')?;
                (name.trim() == key).then_some(value.trim())
            })
        };
        if value("port.serial") != Some(console) {
            continue;
        }
        let Some(port) = value("grpc.port").and_then(|port| port.parse().ok()) else {
            continue;
        };
        let token = value("grpc.token").filter(|token| !token.is_empty());
        let when = entry.metadata().and_then(|about| about.modified()).ok();
        found.push((
            when,
            Port {
                port,
                token: token.map(Into::into),
            },
        ));
    }
    found.sort_by_key(|(when, _)| std::cmp::Reverse(*when));
    found.into_iter().map(|(_, port)| port).collect()
}

/// A connection to one emulator's control port.
#[derive(Clone)]
struct Rpc {
    requests: h2::client::SendRequest<Bytes>,
    port: Port,
}

type Connection = h2::client::Connection<TcpStream, Bytes>;

/// The messages of one answer, as they arrive.
struct Answers {
    body: h2::RecvStream,
    buffer: Vec<u8>,
}

fn status(headers: &http::HeaderMap) -> SimResult<()> {
    let text = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    match text("grpc-status") {
        None | Some("0") => Ok(()),
        Some(code) => {
            let why = text("grpc-message").unwrap_or_default();
            Err(failed(format!("it refused ({code}) {why}")))
        }
    }
}

impl Answers {
    async fn next(&mut self) -> SimResult<Option<Vec<u8>>> {
        loop {
            // A byte that says whether it is compressed (never: not asked for), and a length.
            if let Some(head) = self.buffer.first_chunk::<5>() {
                let length = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
                if head[0] != 0 || length > MOST_MESSAGE {
                    return Err(failed("it sent something unexpected"));
                }
                if self.buffer.len() >= 5 + length {
                    let rest = self.buffer.split_off(5 + length);
                    let mut message = std::mem::replace(&mut self.buffer, rest);
                    message.drain(..5);
                    return Ok(Some(message));
                }
            }
            match self.body.data().await {
                Some(chunk) => {
                    let chunk = chunk.map_err(failed)?;
                    self.buffer.extend_from_slice(&chunk);
                    let _ = self.body.flow_control().release_capacity(chunk.len());
                }
                None => {
                    if let Some(trailers) = self.body.trailers().await.map_err(failed)? {
                        status(&trailers)?;
                    }
                    return Ok(None);
                }
            }
        }
    }
}

impl Rpc {
    /// Connects to `port`. The connection does its work only while it is polled.
    async fn connect(port: Port) -> SimResult<(Self, Connection)> {
        /// A few pictures.
        const WINDOW: u32 = 8 * 1024 * 1024;
        let stream = TcpStream::connect(("127.0.0.1", port.port))
            .await
            .map_err(failed)?;
        let _ = stream.set_nodelay(true);
        let (requests, connection) = h2::client::Builder::new()
            .initial_window_size(WINDOW)
            .initial_connection_window_size(2 * WINDOW)
            .handshake(stream)
            .await
            .map_err(failed)?;
        Ok((Self { requests, port }, connection))
    }

    async fn call(&self, method: &str, message: Message) -> SimResult<Answers> {
        let mut request = http::Request::post(format!(
            "http://127.0.0.1:{}{SERVICE}{method}",
            self.port.port
        ))
        .header("content-type", "application/grpc")
        .header("te", "trailers");
        if let Some(token) = &self.port.token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let request = request
            .body(())
            .map_err(|_| failed("its token is unusable"))?;
        let mut framed = vec![0];
        framed.extend((message.0.len() as u32).to_be_bytes());
        framed.extend(message.0);
        let mut requests = self.requests.clone().ready().await.map_err(failed)?;
        let (answer, mut body) = requests.send_request(request, false).map_err(failed)?;
        body.send_data(framed.into(), true).map_err(failed)?;
        let answer = answer.await.map_err(failed)?;
        if !answer.status().is_success() {
            return Err(failed(format!("it answered {}", answer.status())));
        }
        status(answer.headers())?;
        Ok(Answers {
            body: answer.into_body(),
            buffer: Vec::new(),
        })
    }

    /// Asks once, and waits for the whole answer.
    async fn ask(&self, method: &str, message: Message) -> SimResult<Vec<u8>> {
        let whole = async {
            let mut answers = self.call(method, message).await?;
            let first = answers.next().await?.unwrap_or_default();
            while answers.next().await?.is_some() {}
            Ok(first)
        };
        tokio::time::timeout(ANSWER, whole)
            .await
            .map_err(|_| failed("it did not answer in time"))?
    }
}

// --- One screen ---

/// How far Android turned the screen, from a line of `dumpsys window`.
fn rotation(line: &str) -> Option<SimOrientation> {
    let number = line.trim().rsplit(['=', '_']).next()?;
    // Turned counterclockwise, by quarters or in degrees.
    Some(match number {
        "0" => SimOrientation::Portrait,
        "1" | "90" => SimOrientation::LandscapeRight,
        "2" | "180" => SimOrientation::PortraitUpsideDown,
        "3" | "270" => SimOrientation::LandscapeLeft,
        _ => return None,
    })
}

fn quarters(to: SimOrientation) -> u8 {
    match to {
        SimOrientation::Portrait => 0,
        SimOrientation::LandscapeRight => 1,
        SimOrientation::PortraitUpsideDown => 2,
        SimOrientation::LandscapeLeft => 3,
    }
}

/// Reports turns. It says how the screen is every second, turned or not, so it ends with
/// the daemon however that ends.
async fn watch_turns(
    adb: &Adb,
    serial: &str,
    now: &watch::Sender<SimOrientation>,
    events: &ScreenEvents,
) {
    const SCRIPT: &str = "while :; do dumpsys window displays | \
        grep -m1 -oE 'm(Current|Display)?Rotation=(ROTATION_)?[0-9]+' || echo; sleep 1; done";
    loop {
        if let Ok((_child, mut lines)) = adb.follow(serial, SCRIPT) {
            while let Ok(Some(line)) = lines.next_line().await {
                let Some(turned) = rotation(&line) else {
                    continue;
                };
                if now.send_if_modified(|now| std::mem::replace(now, turned) != turned) {
                    events(ScreenEvent::Turned(turned));
                }
            }
        }
        tokio::time::sleep(RETRY).await;
    }
}

/// Streams pictures no larger than `longest`, the newest whenever one is ready to go.
/// Says whether there was any.
async fn stream(rpc: &Rpc, longest: u32, events: &ScreenEvents) -> bool {
    let Ok(mut answers) = rpc.call("streamScreenshot", image_format(longest)).await else {
        return false;
    };
    let (newest, mut waiting) = watch::channel(Vec::new());
    let read = async move {
        while let Ok(Some(message)) = answers.next().await {
            newest.send_replace(message);
        }
    };
    let show = async {
        let mut any = false;
        while waiting.changed().await.is_ok() {
            let message = waiting.borrow_and_update().clone();
            let made = tokio::task::spawn_blocking(move || picture(&message)).await;
            if let Ok(Some(picture)) = made {
                any = true;
                events(ScreenEvent::Picture(picture));
            }
        }
        any
    };
    // Reading goes on while a picture is made, so none waits behind older ones.
    tokio::join!(read, show).1
}

async fn video(rpc: &Rpc, mut sizes: watch::Receiver<Option<u32>>, events: &ScreenEvents) {
    let mut failures = 0;
    loop {
        let Ok(wanted) = sizes.wait_for(Option::is_some).await.map(|size| *size) else {
            return;
        };
        tokio::select! {
            // Another size, or none: ask again.
            changed = sizes.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            any = stream(rpc, wanted.unwrap_or_default(), events) => {
                failures = if any { 0 } else { failures + 1 };
                if failures >= TRIES {
                    return;
                }
                tokio::time::sleep(RETRY).await;
            }
        }
    }
}

/// Hands input to the emulator, one at a time and in order.
struct Hands {
    rpc: Rpc,
    adb: Adb,
    serial: String,
    /// The upright panel in pixels.
    panel: (f64, f64),
    turned: watch::Receiver<SimOrientation>,
    /// The finger a wheel moves, on the upright screen.
    wheel: Option<(f64, f64)>,
    events: ScreenEvents,
}

impl Hands {
    async fn run(mut self, mut queue: mpsc::UnboundedReceiver<ScreenInput>) {
        let mut lift = Instant::now();
        loop {
            let input = tokio::select! {
                input = queue.recv() => input,
                () = tokio::time::sleep_until(lift), if self.wheel.is_some() => {
                    self.lift_wheel().await;
                    continue;
                }
            };
            let Some(input) = input else { return };
            let mut queued = vec![input];
            while let Ok(next) = queue.try_recv() {
                join(&mut queued, next);
            }
            for input in queued {
                if !matches!(input, ScreenInput::Scroll { .. }) {
                    self.lift_wheel().await;
                }
                let text = match &input {
                    ScreenInput::Text(text) => Some(text.clone()),
                    _ => None,
                };
                let acted = self.act(input).await.map_err(|error| error.message);
                if let Err(error) = &acted {
                    tracing::debug!(error, "an emulator did not take input");
                    if text.is_some() {
                        (self.events)(ScreenEvent::NotTyped(error.clone()));
                    }
                }
                if let Some(text) = text {
                    text.done(acted);
                }
                lift = Instant::now() + WHEEL_REST;
            }
        }
    }

    async fn touch(&self, points: &[(f64, f64)], down: bool) -> SimResult<()> {
        let turned = *self.turned.borrow();
        let (width, height) = self.panel;
        let pixels: Vec<_> = points
            .iter()
            .map(|at| unturned(turned, *at))
            .map(|(x, y)| (x * (width - 1.0), y * (height - 1.0)))
            .collect();
        self.rpc.ask("sendTouch", touches(&pixels, down)).await?;
        Ok(())
    }

    async fn lift_wheel(&mut self) {
        if let Some(at) = self.wheel.take() {
            let _ = self.touch(&[at], false).await;
        }
    }

    async fn scroll(&mut self, at: (f64, f64), by: (f64, f64)) -> SimResult<()> {
        // Off the edges, where a swipe means "back" or "home".
        const EDGE: f64 = 0.1;
        let inside = |v: f64| (EDGE..=1.0 - EDGE).contains(&v);
        let from = match self.wheel {
            Some(from) => from,
            None => {
                let at = (at.0.clamp(EDGE, 1.0 - EDGE), at.1.clamp(EDGE, 1.0 - EDGE));
                self.touch(&[at], true).await?;
                at
            }
        };
        // What is further down comes up.
        let to = (from.0 - by.0, from.1 - by.1);
        let held = (to.0.clamp(EDGE, 1.0 - EDGE), to.1.clamp(EDGE, 1.0 - EDGE));
        self.wheel = Some(held);
        self.touch(&[held], true).await?;
        if !(inside(to.0) && inside(to.1)) {
            // Out of room: the next turn of the wheel puts the finger down again.
            self.lift_wheel().await;
        }
        Ok(())
    }

    async fn key(&self, code: &str, action: SimKeyAction) -> SimResult<()> {
        if let Some(code) = keys::linux_code(code) {
            self.rpc.ask("sendKey", key(code, action)).await?;
        }
        Ok(())
    }

    async fn stroke(&self, code: &str, modifier: Option<&str>) -> SimResult<()> {
        if let Some(modifier) = modifier {
            self.key(modifier, SimKeyAction::Down).await?;
        }
        self.key(code, SimKeyAction::Down).await?;
        self.key(code, SimKeyAction::Up).await?;
        if let Some(modifier) = modifier {
            self.key(modifier, SimKeyAction::Up).await?;
        }
        Ok(())
    }

    /// Past the keyboard too: as keys, a phone that is behind selected what was typed after.
    async fn select_all(&self) -> SimResult<()> {
        const CTRL_A: &str = "input keycombination 113 29 2>&1";
        let said = self.adb.try_shell(&self.serial, CTRL_A).await?;
        if said.ok && said.text().trim().is_empty() {
            return Ok(());
        }
        // An older Android, which does not know that.
        self.stroke("KeyA", Some("ControlLeft")).await
    }

    async fn text(&self, text: &str) -> SimResult<()> {
        let strokes: Option<Vec<_>> = text.chars().map(keys::stroke).collect();
        let Some(strokes) = strokes else {
            let clip = Message::default().bytes(1, text.as_bytes());
            self.rpc.ask("setClipboard", clip).await?;
            tokio::time::sleep(CLIPBOARD).await;
            return self.stroke("KeyV", Some("ControlLeft")).await;
        };
        // Nothing says when the phone has read a key, so only what its queue holds goes as
        // keys: at once, for a person who types.
        if events(&strokes) <= QUEUE {
            for (code, shifted) in strokes {
                self.stroke(code, shifted.then_some("ShiftLeft")).await?;
                tokio::time::sleep(keys::PACE).await;
            }
            return Ok(());
        }
        self.adb.feed(&self.serial, &typing(text)).await
    }

    async fn act(&mut self, input: ScreenInput) -> SimResult<()> {
        match input {
            ScreenInput::Touch { phase, at, second } => {
                let points: Vec<_> = std::iter::once(at).chain(second).collect();
                self.touch(&points, phase != SimTouchPhase::End).await
            }
            ScreenInput::Scroll { at, by } => self.scroll(at, by).await,
            ScreenInput::Key { action, code } => self.key(&code, action).await,
            ScreenInput::SelectAll => self.select_all().await,
            ScreenInput::Text(text) => self.text(&text).await,
            ScreenInput::Mark(_) => Ok(()),
            ScreenInput::Button(which) => {
                let name = match which {
                    SimButton::Home => "GoHome",
                    SimButton::Back => "GoBack",
                    SimButton::AppSwitcher => "AppSwitch",
                    // `Control::lock`.
                    SimButton::Lock => return Ok(()),
                    // `Host::shake`.
                    SimButton::Shake => return Ok(()),
                    SimButton::VolumeUp | SimButton::VolumeDown => {
                        let key = match which {
                            SimButton::VolumeUp => "VOLUME_UP",
                            _ => "VOLUME_DOWN",
                        };
                        let script = format!("input keyevent {key}");
                        return self.adb.shell(&self.serial, &script).await.map(|_| ());
                    }
                };
                self.rpc.ask("sendKey", button(name)).await.map(|_| ())
            }
            ScreenInput::Turn(to) => {
                let script = format!(
                    "settings put system accelerometer_rotation 0; \
                     settings put system user_rotation {}",
                    quarters(to)
                );
                self.adb.shell(&self.serial, &script).await.map(|_| ())
            }
        }
    }
}

/// How many events of the keyboard `strokes` are: a key goes down and up, Shift too, and each
/// of them ends with one more.
fn events(strokes: &[(&str, bool)]) -> usize {
    strokes
        .iter()
        .map(|(_, shifted)| if *shifted { 8 } else { 4 })
        .sum()
}

/// A script that types `text` past the keyboard, waiting until each key has arrived.
fn typing(text: &str) -> String {
    let mut script = String::from("set -e\n");
    for line in text.split_inclusive(['\n', '\t']) {
        let plain = line.trim_end_matches(['\n', '\t']);
        // `input` takes "%s" for a space, so the two go apart.
        for part in plain.replace("%s", "%\0s").split('\0') {
            if !part.is_empty() {
                let quoted = part.replace('\'', r"'\''");
                script.push_str(&format!("input text '{quoted}' </dev/null\n"));
            }
        }
        match &line[plain.len()..] {
            "\n" => script.push_str("input keyevent ENTER </dev/null\n"),
            "\t" => script.push_str("input keyevent TAB </dev/null\n"),
            _ => {}
        }
    }
    script
}

struct EmulatorScreen {
    inputs: mpsc::UnboundedSender<ScreenInput>,
    size: watch::Sender<Option<u32>>,
    adb: Adb,
    serial: String,
    /// Pixels in a point.
    scale: f64,
    _task: super::procs::AbortOnDrop,
}

impl Screen for EmulatorScreen {
    fn send(&self, input: ScreenInput) -> SimResult<()> {
        self.inputs
            .send(input)
            .map_err(|_| SimError::new("SIM_NOT_READY", "it is reconnecting; try again"))
    }

    fn video(&self, longest: Option<u32>) {
        self.size.send_if_modified(|size| {
            let changed = *size != longest;
            *size = longest;
            changed
        });
    }

    fn outline(&self) -> Fut<'_, Vec<Node>> {
        Box::pin(async move {
            for _ in 0..LOOKS {
                let said = self.adb.try_shell(&self.serial, LOOK).await?.text();
                if let Some(nodes) = nodes(&said, self.scale) {
                    return Ok(nodes);
                }
                if said.trim() == "asleep" {
                    return Err(failed(
                        "it is off; the lock button turns it on (`pu sim button lock`)",
                    ));
                }
            }
            Err(failed(
                "its outline could not be read, maybe because something on it keeps moving; \
                 try again, or take a screenshot",
            ))
        })
    }

    fn can_type(&self, _: &str) -> bool {
        // What no key types is pasted, which Android does without asking.
        true
    }

    fn front(&self) -> Fut<'_, Option<String>> {
        Box::pin(self.adb.front(&self.serial))
    }
}

// --- What is on the screen ---

/// Prints the outline, or that the phone is off: then there is none, and finding that out
/// from `uiautomator` takes seconds.
const LOOK: &str = "dumpsys power | grep -q mWakefulness=Awake || { echo asleep; exit; }; \
    f=/data/local/tmp/pu-window.xml; rm -f $f; \
    uiautomator dump $f >/dev/null 2>&1; cat $f";

/// `[0,66][1080,210]` in points.
fn bounds(text: &str, scale: f64) -> Option<Rect> {
    let numbers = text
        .split(|c: char| !c.is_ascii_digit() && c != '-')
        .filter(|part| !part.is_empty());
    let numbers: Vec<f64> = numbers.filter_map(|n| n.parse().ok()).collect();
    let [left, top, right, bottom] = numbers[..] else {
        return None;
    };
    Some(Rect {
        x: left / scale,
        y: top / scale,
        width: (right - left) / scale,
        height: (bottom - top) / scale,
    })
}

fn kind(class: &str, clickable: bool) -> &'static str {
    let name = class.rsplit('.').next().unwrap_or(class);
    match name {
        _ if name.ends_with("EditText") || name.ends_with("AutoCompleteTextView") => "text-field",
        _ if name.ends_with("Button") && name.contains("Radio") => "radio-button",
        "Switch" | "SwitchCompat" | "ToggleButton" | "MaterialSwitch" => "switch",
        _ if name.ends_with("CheckBox") => "check-box",
        "SeekBar" => "slider",
        _ if name.ends_with("Button") || clickable => "button",
        _ if name.ends_with("TextView") => "text",
        _ if name.ends_with("ImageView") || name == "Image" => "image",
        _ => "other",
    }
}

/// The texts in `node`, down to anything that takes taps itself.
fn texts<'a>(node: roxmltree::Node<'a, '_>, into: &mut Vec<&'a str>) {
    for inner in node.children().filter(|n| n.has_tag_name("node")) {
        if inner.attribute("clickable") == Some("true") {
            continue;
        }
        let said = [inner.attribute("text"), inner.attribute("content-desc")];
        into.extend(said.into_iter().flatten().find(|text| !text.is_empty()));
        texts(inner, into);
    }
}

fn add(node: roxmltree::Node<'_, '_>, depth: usize, scale: f64, nodes: &mut Vec<Node>) {
    for element in node.children().filter(|n| n.has_tag_name("node")) {
        let says = |name: &str| element.attribute(name).unwrap_or_default();
        let is = |name: &str| says(name) == "true";
        let kind = kind(says("class"), is("clickable"));
        let (text, described) = (says("text"), says("content-desc"));
        // An empty field has its hint for text. Android 14 does not say `hint`.
        let hint = element.attribute("hint");
        let (mut label, mut value) = match kind {
            "text-field" => {
                let name = if described.is_empty() {
                    says("hint")
                } else {
                    described
                };
                let typed = if hint == Some(text) { "" } else { text };
                (name.to_string(), typed.to_string())
            }
            _ if text.is_empty() => (described.to_string(), String::new()),
            _ => (text.to_string(), String::new()),
        };
        // A row says what it is in the texts it holds: a title, then the rest.
        if kind == "button" && label.is_empty() {
            let mut inside = Vec::new();
            texts(element, &mut inside);
            let mut inside = inside.into_iter();
            label = inside.next().unwrap_or_default().to_string();
            value = inside.collect::<Vec<_>>().join(", ");
        }
        if is("checkable") {
            value = u8::from(is("checked")).to_string();
        }
        // Every layout has an id; only those of things worth a line help.
        let identifier = match kind {
            "other" => "",
            _ => says("resource-id").rsplit('/').next().unwrap_or_default(),
        };
        nodes.push(Node {
            kind: kind.into(),
            label,
            value,
            identifier: identifier.into(),
            depth,
            rect: bounds(says("bounds"), scale).unwrap_or_default(),
            pressable: None,
            enabled: says("enabled") != "false",
            maybe_hint: kind == "text-field" && hint.is_none() && !text.is_empty(),
        });
        add(element, depth + 1, scale, nodes);
    }
}

/// The elements in what `uiautomator` wrote, or `None` when it wrote none.
fn nodes(xml: &str, scale: f64) -> Option<Vec<Node>> {
    let document = roxmltree::Document::parse(xml.trim()).ok()?;
    let mut nodes = Vec::new();
    add(document.root_element(), 0, scale, &mut nodes);
    (!nodes.is_empty()).then_some(nodes)
}

// --- All of them ---

pub struct Emulators {
    adb: Adb,
}

impl Emulators {
    pub fn new(adb: Adb) -> Self {
        Self { adb }
    }

    async fn connect(&self, id: &str, events: ScreenEvents) -> SimResult<Arc<dyn Screen>> {
        let serial = self.adb.serial(id).await?;
        let (panel, scale) = self.adb.panel(&serial).await?;
        let (rpc, connection) = control_port(&serial).await?;
        let (inputs, queue) = mpsc::unbounded_channel();
        let (size, sizes) = watch::channel(None);
        let (turned, turns) = watch::channel(SimOrientation::default());
        let hands = Hands {
            rpc: rpc.clone(),
            adb: self.adb.clone(),
            serial: serial.clone(),
            panel,
            turned: turns,
            wheel: None,
            events: events.clone(),
        };
        let (adb, of) = (self.adb.clone(), serial.clone());
        let task = tokio::spawn(async move {
            // Any ending means the screen is gone.
            tokio::select! {
                _ = connection => {}
                () = video(&rpc, sizes, &events) => {}
                () = hands.run(queue) => {}
                () = watch_turns(&adb, &of, &turned, &events) => {}
            }
            events(ScreenEvent::Lost);
        });
        Ok(Arc::new(EmulatorScreen {
            inputs,
            size,
            adb: self.adb.clone(),
            serial,
            scale,
            _task: super::procs::AbortOnDrop(task),
        }))
    }
}

/// Connects to the control port of the emulator `adb` calls `serial`, and sees that it
/// answers.
async fn control_port(serial: &str) -> SimResult<(Rpc, Connection)> {
    let deadline = Instant::now() + CONNECT;
    let mut why =
        failed("it was started without its control port; turn it off, and open it from here");
    loop {
        for port in ports(&notes(), serial) {
            let answers = async {
                let (rpc, mut connection) = Rpc::connect(port).await?;
                tokio::select! {
                    _ = &mut connection => return Err(failed("it closed at once")),
                    seen = rpc.ask("getScreenshot", image_format(64)) => seen?,
                };
                Ok((rpc, connection))
            };
            match answers.await {
                Ok(connected) => return Ok(connected),
                Err(error) => why = error,
            }
        }
        if Instant::now() >= deadline {
            return Err(why);
        }
        tokio::time::sleep(RETRY).await;
    }
}

impl Screens for Emulators {
    fn ready(&self, _: Progress) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn open<'a>(
        &'a self,
        id: &'a str,
        _boot: Option<&'a str>,
        events: ScreenEvents,
    ) -> Fut<'a, Arc<dyn Screen>> {
        Box::pin(self.connect(id, events))
    }

    fn stop(&self) -> Fut<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_text_should_count_the_events_its_keys_make() {
        let count = |text: &str| {
            let strokes: Vec<_> = text.chars().filter_map(keys::stroke).collect();
            events(&strokes)
        };
        assert_eq!(count("123456"), 24);
        assert_eq!(count("aB"), 12);
        assert!(count("a password") > QUEUE);
    }

    #[test]
    fn given_text_should_type_it_as_it_is_whatever_a_shell_or_input_makes_of_it() {
        let typed = |text: &str| -> Vec<String> {
            let script = typing(text);
            let lines = script.lines().skip(1);
            lines
                .map(|line| line.strip_suffix(" </dev/null").unwrap().into())
                .collect()
        };
        assert_eq!(typed("it's $HOME"), [r"input text 'it'\''s $HOME'"]);
        assert_eq!(
            typed("100%safe"),
            ["input text '100%'", "input text 'safe'"]
        );
        assert_eq!(
            typed("a\n\tb\n"),
            [
                "input text 'a'",
                "input keyevent ENTER",
                "input keyevent TAB",
                "input text 'b'",
                "input keyevent ENTER",
            ]
        );
    }

    #[test]
    fn given_messages_should_write_and_read_protobuf() {
        assert_eq!(Message::default().number(3, 300).0, [0x18, 0xac, 0x02]);
        assert_eq!(key(30, SimKeyAction::Up).0, [8, 1, 16, 1, 24, 30]);
        assert_eq!(button("GoHome").0, *b"\x10\x02\x22\x06GoHome");
        // Two fingers, the first in the corner and lifted.
        assert_eq!(
            touches(&[(0.0, 0.0), (5.0, 6.0)], false).0,
            [
                10, 8, 8, 0, 16, 0, 24, 0, 32, 0, 10, 8, 8, 5, 16, 6, 24, 1, 32, 0
            ]
        );
        assert!(fields(&[0x0a, 0x05, 1]).is_none(), "cut short");
    }

    fn image_of(width: u64, height: u64, pixels: &[u8]) -> Vec<u8> {
        let format = Message::default()
            .number(1, 2)
            .number(3, width)
            .number(4, height);
        Message::default().bytes(1, &format.0).bytes(4, pixels).0
    }

    #[test]
    fn given_pixels_should_make_a_jpeg_and_skip_a_screen_that_is_off() {
        let made = picture(&image_of(2, 3, &[200; 18])).unwrap();
        assert_eq!((made.width, made.height), (2, 3));
        assert!(made.data.starts_with("/9j/"), "{}", made.data);
        assert_eq!(picture(&image_of(0, 0, &[])), None);
        assert_eq!(picture(&image_of(2, 3, &[0; 17])), None);
    }

    #[test]
    fn given_emulators_notes_should_find_this_ones_port_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let note = |name: &str, text: &str| {
            std::fs::write(dir.path().join(name), text).unwrap();
            std::thread::sleep(Duration::from_millis(15));
        };
        note("pid_1.ini", "port.serial=5554\ngrpc.port=8553\n");
        note(
            "pid_2.ini",
            "port.serial=5554\ngrpc.port=8554\ngrpc.token=t k\n",
        );
        note("pid_3.ini", "port.serial=5556\ngrpc.port=8556\n");
        note("other.ini", "port.serial=5554\ngrpc.port=1\n");
        let found = ports(
            &[dir.path().into(), dir.path().join("none")],
            "emulator-5554",
        );
        let numbers: Vec<_> = found.iter().map(|port| port.port).collect();
        assert_eq!(numbers, [8554, 8553]);
        assert_eq!(found[0].token.as_deref(), Some("t k"));
        assert_eq!(found[1].token, None);
    }

    #[test]
    fn given_how_android_turned_should_name_it_and_turn_it_back() {
        assert_eq!(
            rotation("mCurrentRotation=ROTATION_0"),
            Some(SimOrientation::Portrait)
        );
        assert_eq!(rotation(""), None);
        for to in [
            SimOrientation::Portrait,
            SimOrientation::LandscapeLeft,
            SimOrientation::PortraitUpsideDown,
            SimOrientation::LandscapeRight,
        ] {
            assert_eq!(rotation(&format!("mRotation={}", quarters(to))), Some(to));
        }
    }

    #[cfg(unix)]
    #[test]
    fn given_a_phone_that_is_off_should_say_so_without_looking() {
        for (wakefulness, off) in [("Asleep", true), ("Dozing", true), ("Awake", false)] {
            let phone = format!(
                "dumpsys() {{ echo '  mWakefulness={wakefulness}'; }}; \
                 uiautomator() {{ echo looked >&3; }}; exec 3>&1; {LOOK}"
            );
            let output = pu_core::process::command("/bin/sh")
                .args(["-c", &phone])
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&output.stdout);
            assert_eq!(said.trim(), if off { "asleep" } else { "looked" });
        }
    }

    #[test]
    fn given_a_settings_screen_should_name_its_rows_fields_and_switches() {
        let xml = r#"<?xml version='1.0' encoding='UTF-8' standalone='yes' ?>
        <hierarchy rotation="0"><node class="android.widget.FrameLayout" bounds="[0,0][1080,2400]" resource-id="x:id/root" clickable="false" enabled="true">
          <node class="android.widget.LinearLayout" clickable="true" enabled="true" bounds="[0,210][1080,420]">
            <node class="android.widget.TextView" text="Network &amp; internet" resource-id="android:id/title" bounds="[200,230][800,300]"/>
            <node class="android.widget.TextView" text="Wi-Fi, hotspot" bounds="[200,310][800,380]"/></node>
          <node class="android.widget.EditText" text="caf&#233;" hint="Search" clickable="true" enabled="true" bounds="[0,420][1080,630]"/>
          <node class="android.widget.Switch" content-desc="Bluetooth" checkable="true" checked="true" clickable="true" enabled="false" bounds="[0,630][210,840]"/>
        </node></hierarchy>"#;
        let nodes = nodes(xml, 2.625).unwrap();
        let (tree, _) = super::super::outline::render(&nodes, 1);
        assert_eq!(
            tree,
            "- button \"Network & internet\" value=\"Wi-Fi, hotspot\" [ref=e1]\n\
             - text-field \"Search\" value=\"café\" [ref=e2]\n\
             - switch \"Bluetooth\" value=\"1\" (disabled) [ref=e3]\n"
        );
        assert_eq!(nodes[1].rect.centre(), (205.714_285_714_285_72, 120.0));
        assert_eq!(super::nodes("ERROR: could not get idle state.", 1.0), None);
    }

    #[test]
    fn given_an_empty_field_should_not_read_its_hint_as_typed() {
        for (field, read) in [
            (r#"text="Name" hint="Name""#, r#""Name""#),
            (r#"text="Name" hint="Name" content-desc="Who""#, r#""Who""#),
            (r#"text="Zoë" hint="Name""#, r#""Name" value="Zoë""#),
            (r#"text="Zoë" hint="""#, r#"value="Zoë""#),
            // Without the attribute it may be either.
            (r#"text="Name""#, r#"value="Name" (maybe its hint)"#),
        ] {
            let xml = format!(r#"<hierarchy><node class="EditText" {field}/></hierarchy>"#);
            let (tree, _) = super::super::outline::render(&nodes(&xml, 1.0).unwrap(), 1);
            assert_eq!(tree, format!("- text-field {read} [ref=e1]\n"));
        }
    }

    /// An emulator's control port: every answer is a `getScreenshot` one, and what it was
    /// asked comes out of the channel.
    async fn emulator() -> (u16, mpsc::UnboundedReceiver<(String, String, Vec<u8>)>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (asked, asks) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let asked = asked.clone();
                tokio::spawn(async move {
                    let mut connection = h2::server::handshake(socket).await.unwrap();
                    while let Some(Ok((request, mut respond))) = connection.accept().await {
                        let method = request.uri().path().rsplit('/').next().unwrap().to_string();
                        let bearer = request.headers()["authorization"].to_str().unwrap().into();
                        let asked = asked.clone();
                        tokio::spawn(async move {
                            let mut body = request.into_body();
                            let mut said = Vec::new();
                            while let Some(Ok(chunk)) = body.data().await {
                                said.extend_from_slice(&chunk);
                            }
                            let refuse = method == "setClipboard";
                            let _ = asked.send((method, bearer, said.split_off(5)));
                            let answer = http::Response::new(());
                            let mut body = respond.send_response(answer, false).unwrap();
                            let mut trailers = http::HeaderMap::new();
                            if refuse {
                                trailers.insert("grpc-status", "12".parse().unwrap());
                            } else {
                                let image = image_of(1, 1, &[9, 9, 9]);
                                let mut framed = vec![0, 0, 0, 0, image.len() as u8];
                                framed.extend(image);
                                // In two pieces.
                                let rest = framed.split_off(7);
                                body.send_data(framed.into(), false).unwrap();
                                body.send_data(rest.into(), false).unwrap();
                                trailers.insert("grpc-status", "0".parse().unwrap());
                            }
                            body.send_trailers(trailers).unwrap();
                        });
                    }
                });
            }
        });
        (port, asks)
    }

    #[tokio::test]
    async fn given_a_control_port_should_send_the_token_and_read_pictures_and_refusals() {
        let (port, mut asks) = emulator().await;
        let token = Some("secret".to_string());
        let (rpc, connection) = Rpc::connect(Port { port, token }).await.unwrap();
        let _connection = super::super::procs::AbortOnDrop(tokio::spawn(async move {
            let _ = connection.await;
        }));
        let (seen, mut pictures) = mpsc::unbounded_channel();
        let events: ScreenEvents = Arc::new(move |event| {
            let _ = seen.send(event);
        });
        assert!(stream(&rpc, 640, &events).await);
        assert!(matches!(
            pictures.recv().await,
            Some(ScreenEvent::Picture(Picture { width: 1, .. }))
        ));
        let (method, bearer, said) = asks.recv().await.unwrap();
        assert_eq!((&*method, &*bearer), ("streamScreenshot", "Bearer secret"));
        assert_eq!(said, image_format(640).0);
        let refused = rpc.ask("setClipboard", Message::default()).await;
        assert!(refused.unwrap_err().message.contains("(12)"));
    }

    #[tokio::test]
    async fn given_a_wheel_should_drag_one_finger_and_lift_it_when_the_wheel_rests() {
        let (port, mut asks) = emulator().await;
        let token = Some("t".to_string());
        let (rpc, connection) = Rpc::connect(Port { port, token }).await.unwrap();
        let _connection = super::super::procs::AbortOnDrop(tokio::spawn(async move {
            let _ = connection.await;
        }));
        let (_turned, turns) = watch::channel(SimOrientation::Portrait);
        let (seen, mut events) = mpsc::unbounded_channel();
        let hands = Hands {
            rpc,
            adb: Adb::default(),
            serial: String::new(),
            panel: (101.0, 201.0),
            turned: turns,
            wheel: None,
            events: Arc::new(move |event| {
                let _ = seen.send(event);
            }),
        };
        let (inputs, queue) = mpsc::unbounded_channel();
        let _hands = super::super::procs::AbortOnDrop(tokio::spawn(hands.run(queue)));
        let by = (0.0, 0.25);
        inputs
            .send(ScreenInput::Scroll { at: (0.5, 0.5), by })
            .unwrap();
        for (point, down) in [
            ((50.0, 100.0), true),
            ((50.0, 50.0), true),
            ((50.0, 50.0), false),
        ] {
            let (method, _, said) = asks.recv().await.unwrap();
            assert_eq!(method, "sendTouch");
            assert_eq!(said, touches(&[point], down).0);
        }
        // Text no key types goes through the clipboard, which this one refuses.
        let text = Text::from("é");
        inputs.send(ScreenInput::Text(text.clone())).unwrap();
        let told = events.recv().await;
        assert!(matches!(told, Some(ScreenEvent::NotTyped(_))), "{told:?}");
        while text.result().is_none() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert!(text.result().unwrap().is_err());
    }
}
