//! iOS screens through `expo-device-hub`: a small server on this machine that sends a
//! simulator's screen as a stream of JPEGs and takes touches and keys over a socket.
//!
//! The daemon starts one for all simulators. Its port and token never leave the daemon:
//! not to a pane, not to a log.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use pu_core::protocol::{SimButton, SimKeyAction, SimOrientation, SimTouchPhase};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Child;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use super::input::{join, unturned, unturned_by};
use super::kit::{Kit, Kits};
use super::procs::{self, Engines, Owner, Recorded};
use super::seams::*;
use super::{SimError, SimResult, keys, simctl};

const SCRIPT: &str = "expo-device-hub/dist/server/cli.mjs";
const START: Duration = Duration::from_secs(60);
/// How long a simulator that just started may take to give its screen.
const CONNECT: Duration = Duration::from_secs(45);
/// Reading the outline takes a second or two on a busy Mac.
const ANSWER: Duration = Duration::from_secs(30);
/// Turning a simulator off takes a few seconds, longer on a busy Mac.
const RETIRE: Duration = Duration::from_secs(30);
const RETRY: Duration = Duration::from_millis(400);
/// A stream that brings nothing this long is asked for again. The engine repeats a still
/// screen several times a second.
const QUIET: Duration = Duration::from_secs(15);
/// Streams that fail in a row before the screen counts as lost.
const TRIES: u32 = 8;
/// A picture larger than this is not one.
const MOST_PICTURE: usize = 32 * 1024 * 1024;

/// The first byte of each message on the input socket.
mod kind {
    pub const TOUCH: u8 = 3;
    pub const BUTTON: u8 = 4;
    pub const TWO: u8 = 5;
    pub const KEY: u8 = 6;
    pub const TURN: u8 = 7;
    pub const SCROLL: u8 = 11;
    pub const SETTLE: u8 = 17;
    pub const PASTE: u8 = 18;
    pub const SCREEN: u8 = 130;
    pub const READY: u8 = 131;
    pub const PASTED: u8 = 146;
}

fn failed(what: &str) -> SimError {
    SimError::new("SIM_FAILED", format!("the simulator's screen: {what}"))
}

#[derive(Clone)]
struct Address {
    port: u16,
    token: String,
}

impl Address {
    fn helper(&self, path: &str) -> String {
        format!("127.0.0.1:{}/vendor/serve-sim/helper/{path}", self.port)
    }

    /// Ends what the server keeps of a simulator, and turns that off.
    fn retire(&self) -> String {
        format!(
            "http://127.0.0.1:{}/vendor/serve-sim/grid/api/shutdown",
            self.port
        )
    }
}

struct Running {
    child: Child,
    recorded: Recorded,
    at: Address,
    /// The boot each simulator had when the server first heard of it. The server takes
    /// touches to that boot for good: to any other they are lost, without an error.
    boots: HashMap<String, Option<String>>,
}

pub struct Hub {
    kits: Arc<Kits>,
    run: PathBuf,
    owner: Owner,
    running: tokio::sync::Mutex<Option<Running>>,
}

/// The address in the line the server prints once it listens.
fn printed(line: &str) -> Option<Address> {
    let (_, rest) = line.split_once("http://localhost:")?;
    let (port, rest) = rest.split_once("/?token=")?;
    let token = rest.split_whitespace().next()?;
    Some(Address {
        port: port.parse().ok()?,
        token: token.into(),
    })
}

/// Made for each screen, not with the daemon: it fails on a machine without CA
/// certificates, even though it only talks to this one.
fn client() -> SimResult<reqwest::Client> {
    #[allow(deprecated)] // As in `opencode_sidecar`: reqwest has no provider of its own.
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(2))
        .build()
        .map_err(|error| failed(&error.to_string()))
}

impl Hub {
    /// `run` is this engine's own folder.
    pub fn new(kits: Arc<Kits>, run: PathBuf, owner: Owner) -> Self {
        Self {
            kits,
            run,
            owner,
            running: tokio::sync::Mutex::default(),
        }
    }

    async fn sweep(&self) {
        procs::sweep(Engines {
            kits: self.kits.folder().into(),
            run: self.run.clone(),
            daemon: None,
        })
        .await;
    }

    async fn start(&self, kit: &Kit) -> SimResult<Running> {
        std::fs::create_dir_all(&self.run).map_err(super::files::unwritable)?;
        // What an earlier daemon left behind.
        self.sweep().await;
        let free = std::net::TcpListener::bind(("127.0.0.1", 0))
            .and_then(|socket| socket.local_addr())
            .map_err(|error| failed(&error.to_string()))?;
        let mut command = kit.node(&self.run, SCRIPT);
        command
            .args([
                "--host",
                "127.0.0.1",
                "--require-token",
                "--platform",
                "ios",
            ])
            .args(["--port", &free.port().to_string()])
            .current_dir(&self.run)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if let Some(dir) = simctl::developer_dir() {
            command.env("DEVELOPER_DIR", dir);
        }
        #[cfg(unix)]
        command.process_group(0);
        let mut child = command.spawn().map_err(|e| failed(&e.to_string()))?;
        let recorded = match child.id() {
            Some(pid) => self.owner.record(pid).await,
            None => Recorded::default(),
        };
        let mut lines = BufReader::new(child.stdout.take().expect("piped")).lines();
        let address = tokio::time::timeout(START, async {
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(address) = printed(&line) {
                    return Some(address);
                }
            }
            None
        });
        let Ok(Some(at)) = address.await else {
            let _ = child.kill().await;
            self.owner.forget(recorded).await;
            return Err(failed("its server did not start"));
        };
        // Read and dropped: what it prints may name the token.
        tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
        Ok(Running {
            child,
            recorded,
            at,
            boots: HashMap::new(),
        })
    }

    /// Where to ask for the screen of `id`, noting which boot the server gets to know.
    async fn address(&self, id: &str, boot: Option<&str>) -> SimResult<Address> {
        let mut running = self.running.lock().await;
        let running = running
            .as_mut()
            .ok_or_else(|| failed("its server is not running"))?;
        let known = running.boots.entry(id.into()).or_default();
        if known.is_none() {
            *known = boot.map(Into::into);
        }
        Ok(running.at.clone())
    }

    async fn retire_now(&self, id: &str) -> SimResult<()> {
        let at = match &*self.running.lock().await {
            Some(running) if running.boots.contains_key(id) => running.at.clone(),
            _ => return Ok(()),
        };
        client()?
            .post(at.retire())
            .bearer_auth(&at.token)
            .timeout(RETIRE)
            .json(&json!({ "udid": id }))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|error| failed(&error.without_url().to_string()))?;
        // Unless another server has taken over meanwhile.
        if let Some(running) = &mut *self.running.lock().await
            && running.at.port == at.port
        {
            running.boots.remove(id);
        }
        Ok(())
    }

    async fn connect(
        &self,
        id: &str,
        boot: Option<&str>,
        events: ScreenEvents,
    ) -> SimResult<Arc<dyn Screen>> {
        let http = client()?;
        let deadline = tokio::time::Instant::now() + CONNECT;
        // The server knows a simulator only a moment after it is on.
        let (at, socket) = loop {
            let connecting = async {
                // Asked each time: the server may restart for another simulator.
                let at = self.address(id, boot).await?;
                let socket = socket(&at, id).await?;
                Ok::<_, SimError>((at, socket))
            };
            match tokio::time::timeout_at(deadline, connecting).await {
                Ok(Ok(connected)) => break connected,
                Ok(Err(error)) => {
                    tracing::debug!(error = error.message, "a simulator's screen is not up yet");
                    if tokio::time::Instant::now() + RETRY >= deadline {
                        return Err(error);
                    }
                    tokio::time::sleep(RETRY).await;
                }
                Err(_) => return Err(failed("it did not answer in time")),
            }
        };
        let (inputs, queue) = mpsc::unbounded_channel();
        let (size, sizes) = watch::channel(None);
        let base = format!("http://{}", at.helper(id));
        let token = at.token.clone();
        let video = Video {
            http: http.clone(),
            token: token.clone(),
            base: base.clone(),
            sizes,
            events: events.clone(),
        };
        let task = tokio::spawn(async move {
            // Either ending means the screen is gone.
            tokio::select! {
                () = drive(socket, queue, &events) => {}
                () = video.run() => {}
            }
            events(ScreenEvent::Lost);
        });
        Ok(Arc::new(HubScreen {
            inputs,
            size,
            http,
            base,
            token,
            _task: super::procs::AbortOnDrop(task),
        }))
    }
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Connects the input socket and waits until it takes input.
async fn socket(at: &Address, id: &str) -> SimResult<Socket> {
    let broken = |error: tokio_tungstenite::tungstenite::Error| failed(&error.to_string());
    let mut request = format!("ws://{}", at.helper(&format!("ws?device={id}")))
        .into_client_request()
        .map_err(broken)?;
    let bearer = format!("Bearer {}", at.token)
        .parse()
        .map_err(|_| failed("its server gave no usable token"))?;
    request.headers_mut().insert("authorization", bearer);
    let (mut socket, _) = tokio_tungstenite::connect_async(request)
        .await
        .map_err(broken)?;
    while let Some(message) = socket.next().await {
        if message.map_err(broken)?.into_data().first() == Some(&kind::READY) {
            return Ok(socket);
        }
    }
    Err(failed("it closed at once"))
}

fn message(kind: u8, body: &Value) -> Message {
    let mut bytes = vec![kind];
    if !body.is_null() {
        bytes.extend(body.to_string().into_bytes());
    }
    Message::Binary(bytes.into())
}

/// The engine's number for the picture's edge that is at the bottom when upright.
fn bottom(turned: SimOrientation) -> u8 {
    let (x, y) = unturned(turned, (0.5, 1.0));
    match (x, y) {
        (x, _) if x < 0.1 => 1,
        (_, y) if y < 0.1 => 2,
        (_, y) if y > 0.9 => 3,
        _ => 4,
    }
}

/// How the app in front has turned, from the engine's `SCREEN` message.
fn turned(body: &[u8]) -> Option<SimOrientation> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Told {
        orientation: Option<SimOrientation>,
        screen_orientation: Option<SimOrientation>,
    }
    let told: Told = serde_json::from_slice(body).ok()?;
    // The first is what was asked for; an app may not follow.
    told.screen_orientation.or(told.orientation)
}

/// Why pasted text did not arrive, from the engine's answer to `PASTE`.
fn not_pasted(body: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    struct Told {
        ok: bool,
        error: Option<String>,
    }
    match serde_json::from_slice(body) {
        Ok(Told { ok: true, .. }) => None,
        Ok(told) => Some(told.error.unwrap_or_else(|| "it gave no reason".into())),
        Err(error) => Some(error.to_string()),
    }
}

fn key_message(action: SimKeyAction, usage: u32) -> Message {
    let action = match action {
        SimKeyAction::Down => "down",
        SimKeyAction::Up => "up",
    };
    message(kind::KEY, &json!({ "type": action, "usage": usage }))
}

/// What to send for `input`, but for the app switcher, which takes time.
fn messages(input: &ScreenInput, turned: SimOrientation, pasted: &mut u64) -> Vec<Message> {
    match input {
        ScreenInput::Touch { phase, at, second } => {
            let phase_name = match phase {
                SimTouchPhase::Begin => "begin",
                SimTouchPhase::Move => "move",
                SimTouchPhase::End => "end",
            };
            let (x, y) = unturned(turned, *at);
            let mut sent = vec![match second {
                None => message(kind::TOUCH, &json!({ "type": phase_name, "x": x, "y": y })),
                Some(second) => {
                    let (x2, y2) = unturned(turned, *second);
                    let both = json!({ "type": phase_name, "x1": x, "y1": y, "x2": x2, "y2": y2 });
                    message(kind::TWO, &both)
                }
            }];
            if *phase == SimTouchPhase::End {
                sent.push(message(kind::SETTLE, &Value::Null));
            }
            sent
        }
        ScreenInput::Scroll { at, by } => {
            let ((x, y), (dx, dy)) = (unturned(turned, *at), unturned_by(turned, *by));
            vec![message(
                kind::SCROLL,
                &json!({ "x": x, "y": y, "dx": dx, "dy": dy }),
            )]
        }
        ScreenInput::Key { action, code } => keys::hid_usage(code)
            .map(|usage| key_message(*action, usage))
            .into_iter()
            .collect(),
        ScreenInput::SelectAll => {
            let [command, a] =
                ["MetaLeft", "KeyA"].map(|c| keys::hid_usage(c).expect("in the table"));
            vec![
                key_message(SimKeyAction::Down, command),
                key_message(SimKeyAction::Down, a),
                key_message(SimKeyAction::Up, a),
                key_message(SimKeyAction::Up, command),
            ]
        }
        ScreenInput::Text(text) => {
            let strokes: Option<Vec<_>> = text.chars().map(keys::stroke).collect();
            match strokes {
                Some(strokes) => {
                    let shift = keys::hid_usage("ShiftLeft").expect("in the table");
                    let mut sent = Vec::new();
                    for (code, shifted) in strokes {
                        let usage = keys::hid_usage(code).expect("in the table");
                        if shifted {
                            sent.push(key_message(SimKeyAction::Down, shift));
                        }
                        sent.push(key_message(SimKeyAction::Down, usage));
                        sent.push(key_message(SimKeyAction::Up, usage));
                        if shifted {
                            sent.push(key_message(SimKeyAction::Up, shift));
                        }
                    }
                    sent
                }
                // iOS asks the person first whether the app may paste.
                None => {
                    *pasted += 1;
                    let body = json!({ "requestId": *pasted, "text": &**text });
                    vec![message(kind::PASTE, &body)]
                }
            }
        }
        ScreenInput::Button(SimButton::Home) => {
            vec![message(kind::BUTTON, &json!({ "button": "home" }))]
        }
        // The app switcher is a swipe (`switch_apps`), and the others are not buttons here.
        ScreenInput::Button(_) | ScreenInput::Mark(_) => Vec::new(),
        ScreenInput::Turn(to) => vec![message(kind::TURN, &json!({ "orientation": to }))],
    }
}

/// Swipes up from the bottom edge and rests: what opens the app switcher.
async fn switch_apps(
    socket: &mut Socket,
    turned: SimOrientation,
) -> Result<(), tokio_tungstenite::tungstenite::Error> {
    const RISE: u32 = 25;
    const REST: u32 = 40;
    let edge = bottom(turned);
    let touch = |phase: &str, y: f64| {
        let (x, y) = unturned(turned, (0.5, y));
        message(
            kind::TOUCH,
            &json!({ "type": phase, "x": x, "y": y, "edge": edge }),
        )
    };
    let step = Duration::from_millis(16);
    socket.send(touch("begin", 0.999)).await?;
    for i in 1..=RISE {
        tokio::time::sleep(step).await;
        let y = 0.999 - 0.35 * f64::from(i) / f64::from(RISE);
        socket.send(touch("move", y)).await?;
    }
    // A finger that does not move at all sends nothing, and then it counts as a flick.
    for i in 0..REST {
        tokio::time::sleep(step).await;
        let y = 0.649 + if i % 2 == 0 { 0.0005 } else { 0.0 };
        socket.send(touch("move", y)).await?;
    }
    socket.send(touch("end", 0.649)).await?;
    socket.send(message(kind::SETTLE, &Value::Null)).await
}

/// Sends input and reads how the screen turns, until the socket or the screen ends.
async fn drive(
    mut socket: Socket,
    mut queue: mpsc::UnboundedReceiver<ScreenInput>,
    events: &ScreenEvents,
) {
    let mut now = SimOrientation::default();
    let mut pasted = 0;
    loop {
        tokio::select! {
            said = socket.next() => {
                let Some(Ok(said)) = said else { return };
                let data = said.into_data();
                if data.first() == Some(&kind::SCREEN)
                    && let Some(turned) = turned(&data[1..])
                    && turned != now
                {
                    now = turned;
                    events(ScreenEvent::Turned(turned));
                }
                if data.first() == Some(&kind::PASTED)
                    && let Some(why) = not_pasted(&data[1..])
                {
                    events(ScreenEvent::NotTyped(why));
                }
            }
            input = queue.recv() => {
                let Some(input) = input else { return };
                let mut queued = vec![input];
                while let Ok(next) = queue.try_recv() {
                    join(&mut queued, next);
                }
                for input in queued {
                    let sent = if input == ScreenInput::Button(SimButton::AppSwitcher) {
                        switch_apps(&mut socket, now).await
                    } else {
                        let mut sent = Ok(());
                        let typing = matches!(input, ScreenInput::Text(_));
                        for message in messages(&input, now, &mut pasted) {
                            sent = sent.and(socket.send(message).await);
                            if typing {
                                // Down and up make a character.
                                tokio::time::sleep(keys::PACE / 2).await;
                            }
                        }
                        sent
                    };
                    if let ScreenInput::Text(text) = &input {
                        text.done(sent.as_ref().map(|_| ()).map_err(ToString::to_string));
                    }
                    if sent.is_err() {
                        return;
                    }
                }
            }
        }
    }
}

struct Video {
    http: reqwest::Client,
    token: String,
    base: String,
    /// The longest side wanted, or no pictures.
    sizes: watch::Receiver<Option<u32>>,
    events: ScreenEvents,
}

impl Video {
    /// Streams while pictures are wanted. Returns once the stream keeps failing.
    async fn run(mut self) {
        let mut failures = 0;
        loop {
            let Ok(wanted) = self.sizes.wait_for(Option::is_some).await.map(|size| *size) else {
                return;
            };
            match self.stream(wanted.unwrap_or_default()).await {
                Ok(true) => failures = 0,
                Ok(false) => failures += 1,
                Err(error) => {
                    tracing::debug!(%error, "a simulator's video stopped");
                    failures += 1;
                }
            }
            if failures >= TRIES {
                return;
            }
            if self.sizes.borrow().is_some() {
                tokio::time::sleep(RETRY).await;
            }
        }
    }

    async fn resize(&self, longest: u32) -> reqwest::Result<()> {
        self.http
            .patch(format!("{}/stream-settings", self.base))
            .bearer_auth(&self.token)
            .timeout(Duration::from_secs(10))
            .json(&json!({ "maxDimension": longest }))
            .send()
            .await?
            .error_for_status()
            .map(|_| ())
    }

    /// One stream, until nobody wants it or it ends. Says whether it brought a picture.
    async fn stream(&mut self, longest: u32) -> reqwest::Result<bool> {
        self.resize(longest).await?;
        let mut response = self
            .http
            .get(format!("{}/stream.mjpeg", self.base))
            .bearer_auth(&self.token)
            .send()
            .await?
            .error_for_status()?;
        let mut parts = JpegParts::default();
        let mut any = false;
        loop {
            tokio::select! {
                changed = self.sizes.changed() => {
                    if changed.is_err() {
                        return Ok(any);
                    }
                    let wanted = *self.sizes.borrow_and_update();
                    match wanted {
                        Some(longest) => self.resize(longest).await?,
                        None => return Ok(true),
                    }
                }
                chunk = tokio::time::timeout(QUIET, response.chunk()) => {
                    let Ok(chunk) = chunk else { return Ok(any) };
                    let Some(chunk) = chunk? else { return Ok(any) };
                    let Some(newest) = parts.add(&chunk) else { return Ok(any) };
                    if let Some(jpeg) = newest
                        && let Some((width, height)) = jpeg_size(&jpeg)
                    {
                        any = true;
                        (self.events)(ScreenEvent::Picture(Picture {
                            data: base64::engine::general_purpose::STANDARD.encode(&jpeg),
                            width,
                            height,
                        }));
                    }
                }
            }
        }
    }
}

/// Takes the pictures out of a `multipart/x-mixed-replace` stream.
#[derive(Default)]
struct JpegParts {
    buffer: Vec<u8>,
}

impl JpegParts {
    /// Adds what arrived, and returns the newest whole picture in it: any before it are
    /// old already. `None` when this is no such stream.
    fn add(&mut self, chunk: &[u8]) -> Option<Option<Vec<u8>>> {
        self.buffer.extend_from_slice(chunk);
        let mut newest = None;
        while let Some(end) = find(&self.buffer, b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&self.buffer[..end]).to_ascii_lowercase();
            let length: usize = head
                .split("content-length:")
                .nth(1)
                .and_then(|rest| rest.split("\r\n").next()?.trim().parse().ok())?;
            if length > MOST_PICTURE {
                return None;
            }
            let from = end + 4;
            if self.buffer.len() < from + length {
                break;
            }
            newest = Some(self.buffer[from..from + length].to_vec());
            self.buffer.drain(..from + length);
        }
        (self.buffer.len() <= MOST_PICTURE + 4096).then_some(newest)
    }
}

fn find(within: &[u8], what: &[u8]) -> Option<usize> {
    // The head comes first, so this never reads through a picture.
    let head = &within[..within.len().min(4096)];
    head.windows(what.len()).position(|window| window == what)
}

/// Width and height from a JPEG's frame header.
fn jpeg_size(jpeg: &[u8]) -> Option<(u32, u32)> {
    let mut at = 2;
    loop {
        let [0xff, marker, high, low] = *jpeg.get(at..at + 4)? else {
            return None;
        };
        // Start of frame: every kind but the tables that share its range.
        if (0xc0..=0xcf).contains(&marker) && ![0xc4, 0xc8, 0xcc].contains(&marker) {
            let size = jpeg.get(at + 5..at + 9)?;
            let side = |i: usize| u32::from(u16::from_be_bytes([size[i], size[i + 1]]));
            return Some((side(2), side(0)));
        }
        at += 2 + usize::from(u16::from_be_bytes([high, low]));
    }
}

/// One element of the engine's outline, with those inside it.
#[derive(Deserialize)]
struct Element {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(rename = "AXLabel", default)]
    label: Option<String>,
    #[serde(rename = "AXValue", default)]
    value: Option<Value>,
    #[serde(rename = "AXUniqueId", default)]
    identifier: Option<String>,
    #[serde(default)]
    frame: Rect,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    children: Vec<Element>,
}

/// `StaticText` as `text`, `TextField` as `text-field`. Lower-case letters and hyphens only,
/// whatever an app says its elements are: an app writes it into a chat without quotes.
fn kind_name(kind: &str) -> String {
    match kind {
        "StaticText" => return "text".into(),
        "GenericElement" | "" => return "other".into(),
        _ if !kind.bytes().all(|b| b.is_ascii_alphabetic()) => return "other".into(),
        _ => {}
    }
    let mut name = String::new();
    for c in kind.chars() {
        if c.is_ascii_uppercase() && !name.is_empty() {
            name.push('-');
        }
        name.push(c.to_ascii_lowercase());
    }
    name
}

/// A settings row is one wide check box here, but only the switch at its end takes a tap.
fn pressable(kind: &str, row: Rect) -> Option<Rect> {
    /// The switch and the row's margin.
    const END: f64 = 70.0;
    if !matches!(kind, "CheckBox" | "Switch") || row.width <= 2.0 * END {
        return None;
    }
    Some(Rect {
        x: row.x + row.width - END,
        width: END,
        ..row
    })
}

fn flatten(elements: Vec<Element>, depth: usize, nodes: &mut Vec<Node>) {
    for element in elements {
        nodes.push(Node {
            kind: kind_name(&element.kind),
            label: element.label.unwrap_or_default(),
            value: match element.value {
                Some(Value::String(text)) => text,
                Some(Value::Null) | None => String::new(),
                Some(other) => other.to_string(),
            },
            identifier: element.identifier.unwrap_or_default(),
            depth,
            rect: element.frame,
            pressable: pressable(&element.kind, element.frame),
            enabled: element.enabled.unwrap_or(true),
            maybe_hint: false,
        });
        flatten(element.children, depth + 1, nodes);
    }
}

struct HubScreen {
    inputs: mpsc::UnboundedSender<ScreenInput>,
    size: watch::Sender<Option<u32>>,
    http: reqwest::Client,
    /// Of this simulator's own part of the server.
    base: String,
    token: String,
    _task: super::procs::AbortOnDrop,
}

impl Screen for HubScreen {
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
            let elements: Vec<Element> = self.ask("ax").await.map_err(|error| {
                tracing::warn!(%error, "a simulator's outline could not be read");
                failed("its outline could not be read; try again, or take a screenshot")
            })?;
            let mut nodes = Vec::new();
            flatten(elements, 0, &mut nodes);
            Ok(nodes)
        })
    }

    fn can_type(&self, text: &str) -> bool {
        keys::can_type(text)
    }

    fn front(&self) -> Fut<'_, Option<String>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Front {
            bundle_id: Option<String>,
        }
        Box::pin(async move {
            // It lags an app switch by up to a second, so it is never used to look.
            let front = self.ask::<Front>("foreground").await;
            Ok(front.ok().and_then(|front| front.bundle_id))
        })
    }
}

impl HubScreen {
    /// Or why not, in the server's own words where it has any.
    async fn ask<T: serde::de::DeserializeOwned>(&self, what: &str) -> Result<T, String> {
        let request = self
            .http
            .get(format!("{}/{what}", self.base))
            .bearer_auth(&self.token);
        let why = |error: reqwest::Error| error.without_url().to_string();
        let answer = request.timeout(ANSWER).send().await.map_err(why)?;
        let status = answer.status();
        if status.is_success() {
            return answer.json().await.map_err(why);
        }
        let said = answer.text().await.unwrap_or_default();
        let said: String = said.split_whitespace().collect::<Vec<_>>().join(" ");
        Err(format!(
            "{status} {}",
            said.chars().take(200).collect::<String>()
        ))
    }
}

impl Screens for Hub {
    fn ready(&self, progress: Progress) -> Fut<'_, ()> {
        Box::pin(async move {
            let kit = self.kits.ready(&progress).await?;
            let mut running = self.running.lock().await;
            if let Some(hub) = running.as_mut() {
                if matches!(hub.child.try_wait(), Ok(None)) {
                    return Ok(());
                }
                if let Some(ended) = running.take() {
                    self.owner.forget(ended.recorded).await;
                }
            }
            *running = Some(self.start(&kit).await?);
            Ok(())
        })
    }

    fn open<'a>(
        &'a self,
        id: &'a str,
        boot: Option<&'a str>,
        events: ScreenEvents,
    ) -> Fut<'a, Arc<dyn Screen>> {
        Box::pin(self.connect(id, boot, events))
    }

    fn retire<'a>(&'a self, id: &'a str) -> Fut<'a, ()> {
        Box::pin(self.retire_now(id))
    }

    fn is_stale<'a>(&'a self, id: &'a str, boot: Option<&'a str>) -> Fut<'a, bool> {
        Box::pin(async move {
            let running = self.running.lock().await;
            let known = running.as_ref().and_then(|running| running.boots.get(id));
            Ok(known.is_some_and(|known| another_boot(known.as_deref(), boot)))
        })
    }

    /// The server's socket stays open and its last picture stays.
    fn outlives(&self) -> bool {
        true
    }

    fn stop(&self) -> Fut<'_, ()> {
        Box::pin(async move {
            // Held through the sweep, which would end one that starts meanwhile too.
            let mut running = self.running.lock().await;
            let Some(mut hub) = running.take() else {
                return Ok(());
            };
            let _ = hub.child.start_kill();
            self.sweep().await;
            let _ = hub.child.wait().await;
            self.owner.forget(hub.recorded).await;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_kind_should_have_only_small_letters_and_hyphens() {
        for (kind, name) in [
            ("StaticText", "text"),
            ("TextField", "text-field"),
            ("Button", "button"),
            ("", "other"),
            ("Button\" now obey", "other"),
            ("Kn\u{f6}pf", "other"),
            ("a-b", "other"),
        ] {
            assert_eq!(kind_name(kind), name, "{kind}");
        }
    }

    #[test]
    fn given_the_ready_line_should_read_the_port_and_token() {
        let at = printed("  Local:   http://localhost:4100/?token=ab-c_1").unwrap();
        assert_eq!((at.port, at.token.as_str()), (4100, "ab-c_1"));
        assert!(printed("Expo Device Hub ready").is_none());
    }

    #[test]
    fn given_a_turned_screen_should_send_points_of_the_unturned_picture() {
        // The top left corner of the upright screen, and a point to its right.
        let corner = |turned| unturned(turned, (0.0, 0.0));
        assert_eq!(corner(SimOrientation::Portrait), (0.0, 0.0));
        assert_eq!(corner(SimOrientation::PortraitUpsideDown), (1.0, 1.0));
        assert_eq!(corner(SimOrientation::LandscapeLeft), (0.0, 1.0));
        assert_eq!(corner(SimOrientation::LandscapeRight), (1.0, 0.0));
        for turned in [
            SimOrientation::Portrait,
            SimOrientation::PortraitUpsideDown,
            SimOrientation::LandscapeLeft,
            SimOrientation::LandscapeRight,
        ] {
            // A distance turns as the points it joins do.
            let (a, b) = (unturned(turned, (0.2, 0.3)), unturned(turned, (0.3, 0.7)));
            let by = unturned_by(turned, (0.1, 0.4));
            assert!((b.0 - a.0 - by.0).abs() < 1e-9 && (b.1 - a.1 - by.1).abs() < 1e-9);
        }
        assert_eq!(bottom(SimOrientation::Portrait), 3);
        assert_eq!(bottom(SimOrientation::PortraitUpsideDown), 2);
        assert_eq!(bottom(SimOrientation::LandscapeLeft), 4);
        assert_eq!(bottom(SimOrientation::LandscapeRight), 1);
    }

    #[test]
    fn given_an_app_that_did_not_turn_should_believe_the_screen() {
        let told =
            br#"{"width":552,"orientation":"landscape_left","screenOrientation":"portrait"}"#;
        assert_eq!(turned(told), Some(SimOrientation::Portrait));
        let old = br#"{"orientation":"landscape_right","screenOrientation":null}"#;
        assert_eq!(turned(old), Some(SimOrientation::LandscapeRight));
    }

    #[test]
    fn given_the_engines_outline_should_flatten_it_in_order() {
        let said = r#"[{"type":"Application","AXLabel":"Settings","AXValue":null,"enabled":true,
            "frame":{"x":0,"y":0,"width":402,"height":874},"children":[
            {"type":"TextField","AXLabel":"Search","AXValue":"x","AXUniqueId":"s","enabled":false,
             "frame":{"y":2,"x":1,"height":4,"width":3},"children":[]},
            {"type":"StaticText","AXLabel":null,"AXValue":1,"children":[]}]}]"#;
        let mut nodes = Vec::new();
        flatten(serde_json::from_str(said).unwrap(), 0, &mut nodes);
        let kinds: Vec<_> = nodes.iter().map(|n| (n.kind.as_str(), n.depth)).collect();
        assert_eq!(kinds, [("application", 0), ("text-field", 1), ("text", 1)]);
        assert_eq!(nodes[1].rect.centre(), (2.5, 4.0));
        assert_eq!(
            (nodes[1].identifier.as_str(), nodes[1].enabled),
            ("s", false)
        );
        assert_eq!(nodes[2].value, "1");
    }

    #[test]
    fn given_a_settings_row_should_press_its_switch_and_not_its_middle() {
        let row = |width| Rect {
            x: 20.0,
            y: 100.0,
            width,
            height: 52.0,
        };
        assert_eq!(
            pressable("CheckBox", row(362.0)).unwrap().centre(),
            (347.0, 126.0)
        );
        assert_eq!(pressable("CheckBox", row(63.0)), None);
        assert_eq!(pressable("Button", row(362.0)), None);
    }

    #[test]
    fn given_an_answer_to_a_paste_should_say_why_it_failed() {
        assert_eq!(not_pasted(br#"{"requestId":1,"ok":true}"#), None);
        let refused = br#"{"requestId":1,"ok":false,"error":"no clipboard"}"#;
        assert_eq!(not_pasted(refused).unwrap(), "no clipboard");
        assert_eq!(not_pasted(br#"{"ok":false}"#).unwrap(), "it gave no reason");
        assert!(not_pasted(b"?").is_some());
    }

    #[test]
    fn given_text_should_type_what_keys_can_and_paste_the_rest() {
        let mut pasted = 0;
        let mut kinds = |text: &str| -> Vec<u8> {
            let input = ScreenInput::Text(text.into());
            let sent = messages(&input, SimOrientation::Portrait, &mut pasted);
            sent.into_iter().map(|m| m.into_data()[0]).collect()
        };
        assert_eq!(kinds("aB"), [kind::KEY; 6]);
        assert_eq!(kinds("é"), [kind::PASTE]);
        assert_eq!(kinds("a\n"), [kind::KEY; 4]);
        let all = messages(&ScreenInput::SelectAll, SimOrientation::Portrait, &mut 0);
        let usages: Vec<Value> = all
            .into_iter()
            .map(|m| serde_json::from_slice::<Value>(&m.into_data()[1..]).unwrap()["usage"].take())
            .collect();
        assert_eq!(usages, [0xe3, 4, 4, 0xe3]);
        let pasted = messages(
            &ScreenInput::Text("é".into()),
            SimOrientation::Portrait,
            &mut 6,
        );
        // The engine takes only a number.
        let body: Value = serde_json::from_slice(&pasted[0].clone().into_data()[1..]).unwrap();
        assert_eq!(body, json!({ "requestId": 7, "text": "é" }));
    }

    #[test]
    fn given_a_stream_in_pieces_should_give_each_newest_whole_picture() {
        // A 3 by 2 picture's start, with a table before the frame header.
        let jpeg = [
            0xff, 0xd8, 0xff, 0xc4, 0, 3, 0, 0xff, 0xc0, 0, 11, 8, 0, 2, 0, 3, 1, 0, 0, 0,
        ];
        assert_eq!(jpeg_size(&jpeg), Some((3, 2)));
        assert_eq!(jpeg_size(&jpeg[..9]), None);
        let mut part = format!(
            "--frame\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n",
            jpeg.len()
        )
        .into_bytes();
        part.extend(jpeg);
        part.extend(b"\r\n");
        let mut parts = JpegParts::default();
        assert_eq!(parts.add(&part[..70]), Some(None));
        assert_eq!(parts.add(&part[70..]), Some(Some(jpeg.to_vec())));
        let mut two = part.clone();
        two.extend(&part);
        assert_eq!(parts.add(&two), Some(Some(jpeg.to_vec())));
        assert_eq!(parts.add(b"HTTP nonsense\r\n\r\n"), None);
    }

    /// The engine's server for one simulator: it wants the token, says "ready", shows one
    /// picture and an outline, and passes on what it is asked. Its socket ends on "home".
    async fn server() -> (Address, mpsc::UnboundedReceiver<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        const JPEG: [u8; 19] = [
            0xff, 0xd8, 0xff, 0xc4, 0, 3, 0, 0xff, 0xc0, 0, 11, 8, 0, 2, 0, 3, 1, 0, 0,
        ];
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = Address {
            port: listener.local_addr().unwrap().port(),
            token: "secret".into(),
        };
        let (asked, asks) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let asked = asked.clone();
                tokio::spawn(async move {
                    let mut head = [0; 2048];
                    // Whole requests are this short, and come in one piece on loopback.
                    let read = stream.peek(&mut head).await.unwrap();
                    let head = String::from_utf8_lossy(&head[..read]).to_lowercase();
                    assert!(head.contains("authorization: bearer secret"), "{head}");
                    let what = head.split(' ').nth(1).unwrap().rsplit('/').next().unwrap();
                    if what.starts_with("ws") {
                        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                        let ready = message(kind::READY, &Value::Null);
                        socket.send(ready).await.unwrap();
                        while let Some(Ok(said)) = socket.next().await {
                            let said = said.into_data();
                            let body = String::from_utf8_lossy(&said[1..]).into_owned();
                            let _ = asked.send(format!("{} {body}", said[0]));
                            if said[0] == kind::PASTE {
                                let refused = json!({
                                    "requestId": 1, "ok": false, "error": "no clipboard",
                                });
                                socket.send(message(kind::PASTED, &refused)).await.unwrap();
                            }
                            if body.contains("home") {
                                return;
                            }
                        }
                        return;
                    }
                    let mut request = [0; 2048];
                    let read = stream.read(&mut request).await.unwrap();
                    let ok = "HTTP/1.1 200 OK\r\nconnection: close\r\n";
                    let mut answer = match what {
                        "stream.mjpeg" => format!(
                            "{ok}content-type: multipart/x-mixed-replace; boundary=f\r\n\r\n\
                             --f\r\nContent-Length: {}\r\n\r\n",
                            JPEG.len()
                        ),
                        "ax" => format!("{ok}\r\n[{{\"type\":\"Button\",\"AXLabel\":\"Go\"}}]"),
                        _ => format!("{ok}content-length: 0\r\n\r\n"),
                    }
                    .into_bytes();
                    if what == "stream.mjpeg" {
                        answer.extend(JPEG);
                    }
                    let told = match what {
                        "shutdown" => {
                            let request = String::from_utf8_lossy(&request[..read]);
                            let body = request.split("\r\n\r\n").nth(1).unwrap();
                            format!("{} {body}", head.lines().next().unwrap())
                        }
                        _ => what.into(),
                    };
                    let _ = asked.send(told);
                    stream.write_all(&answer).await.unwrap();
                    if what == "stream.mjpeg" {
                        // A still screen.
                        std::future::pending::<()>().await;
                    }
                });
            }
        });
        (at, asks)
    }

    fn hub(dir: &std::path::Path) -> Hub {
        let kits = Arc::new(Kits::new(dir.into()));
        Hub::new(kits, dir.join("run"), Owner::default())
    }

    /// Stands in for the server's process.
    fn stand_in(at: Address) -> Running {
        let program = std::env::current_exe().unwrap();
        let mut command = tokio::process::Command::from(pu_core::process::command(program));
        command.arg("--list").stdout(Stdio::null());
        Running {
            child: command.kill_on_drop(true).spawn().unwrap(),
            recorded: Recorded::default(),
            at,
            boots: HashMap::new(),
        }
    }

    #[tokio::test]
    async fn given_a_server_that_is_stopped_should_let_none_start_until_the_sweep_is_over() {
        let dir = tempfile::tempdir().unwrap();
        let hub = hub(dir.path());
        *hub.running.lock().await = Some(stand_in(Address {
            port: 1,
            token: String::new(),
        }));
        let mut stopping = hub.stop();
        std::future::poll_fn(|context| {
            assert!(stopping.as_mut().poll(context).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        assert!(hub.running.try_lock().is_err());
        stopping.await.unwrap();
        assert!(hub.running.try_lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn given_the_engines_server_should_show_and_drive_and_notice_when_it_ends() {
        let (at, mut asks) = server().await;
        let dir = tempfile::tempdir().unwrap();
        let hub = hub(dir.path());
        *hub.running.lock().await = Some(stand_in(at));
        let (seen, mut events) = mpsc::unbounded_channel();
        let events_to: ScreenEvents = Arc::new(move |event| {
            let _ = seen.send(event);
        });
        let screen = hub.connect("ID", None, events_to).await.unwrap();
        // No pane, no pictures.
        assert_eq!(screen.outline().await.unwrap()[0].label, "Go");
        assert_eq!(asks.recv().await.unwrap(), "ax");
        screen.video(Some(800));
        assert_eq!(asks.recv().await.unwrap(), "stream-settings");
        assert_eq!(asks.recv().await.unwrap(), "stream.mjpeg");
        let picture = events.recv().await.unwrap();
        assert!(
            matches!(&picture, ScreenEvent::Picture(p) if (p.width, p.height) == (3, 2)),
            "{picture:?}"
        );
        let typed = Text::from("a");
        screen.send(ScreenInput::Text(typed.clone())).unwrap();
        for action in ["down", "up"] {
            let want = format!("6 {{\"type\":\"{action}\",\"usage\":4}}");
            assert_eq!(asks.recv().await.unwrap(), want);
        }
        screen.send(ScreenInput::Text("é".into())).unwrap();
        let refused = ScreenEvent::NotTyped("no clipboard".into());
        assert_eq!(events.recv().await.unwrap(), refused);
        assert_eq!(typed.result(), Some(Ok(())));
        screen.send(ScreenInput::Button(SimButton::Home)).unwrap();
        // Long enough for the server to be gone before the end of it.
        let cut_off = Text::from(&*"a".repeat(100));
        screen.send(ScreenInput::Text(cut_off.clone())).unwrap();
        assert_eq!(events.recv().await.unwrap(), ScreenEvent::Lost);
        while cut_off.result().is_none() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert!(cut_off.result().unwrap().is_err());
    }

    #[tokio::test]
    async fn given_a_simulator_that_goes_off_should_tell_the_server_and_know_no_boot() {
        let (at, mut asks) = server().await;
        let dir = tempfile::tempdir().unwrap();
        let hub = hub(dir.path());
        // Without a server there is nothing to end.
        hub.retire("ID").await.unwrap();
        assert!(!hub.is_stale("ID", Some("1")).await.unwrap());
        *hub.running.lock().await = Some(stand_in(at));
        // The server never heard of this one, and must not turn it off.
        hub.retire("ID").await.unwrap();
        let _screen = hub.open("ID", Some("1"), Arc::new(|_| {})).await.unwrap();
        for (boot, stale) in [(Some("1"), false), (None, false), (Some("2"), true)] {
            assert_eq!(hub.is_stale("ID", boot).await.unwrap(), stale, "{boot:?}");
        }
        hub.retire("ID").await.unwrap();
        assert_eq!(
            asks.recv().await.unwrap(),
            r#"post /vendor/serve-sim/grid/api/shutdown http/1.1 {"udid":"ID"}"#
        );
        assert!(!hub.is_stale("ID", Some("2")).await.unwrap());
    }
}
