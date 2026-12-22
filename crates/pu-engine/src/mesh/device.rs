//! A device's `pu-device/2` session (MESH-PHONE; C45, Rev 2.8.5 rulings
//! 20, 21 and 34).
//!
//! - The edge picks the device configuration from the ClientHello when the
//!   client offers exactly `pu-device/2`. Its verifier takes only a device
//!   certificate (ruling 21: a computer certificate fails in the handshake
//!   with `bad_certificate`).
//! - Right after the handshake, and before anything else, a device whose
//!   certificate carries a Secure Enclave key (outcome B2, ruling 34)
//!   proves it with one `device_proof` line over the TLS exporter within
//!   [`PROOF_DEADLINE`] ([`device_proof`]); outcome A's certificate carries
//!   none, its TLS key is the Secure Enclave key, and nothing is read. A bad
//!   or late proof closes with nothing sent. Both are built; which one a
//!   phone uses is the phone's (A by default).
//! - Then the device is admitted as a peer is (C22 step 4: revocation and
//!   the roster), takes a place among this computer's device sessions
//!   ([`DeviceSessions::reserve`], their own pool, apart from the
//!   computers'), and is registered in the session registry (its close on
//!   revocation).
//! - The session carries the MACH-013 mux with the daemon as its server:
//!   each channel is one daemon connection, every request and stream frame
//!   on it the device's ([`crate::ipc_server::device`]). A session that ends
//!   (closed, revoked, certificate expired) tells every open channel why.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use pu_core::mesh::root::MemberCert;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::watch;

use crate::engine::Engine;

/// Live sessions one device may hold (C45).
pub const SESSIONS_PER_DEVICE: usize = 4;
/// Devices that may hold sessions here at once (C45).
pub const DEVICES: usize = 16;
/// Requests one device may have running here at once, over all its
/// sessions (C45, V3.2); past it, `PEER_BUSY`. A stream counts for as long
/// as it is open, and an iPad follows two per project on this machine.
///
/// What a device's channels ([`CHANNELS`]) can make this machine hold of
/// request bytes it hasn't acted on, at worst, with every channel sending
/// lines it never ends:
///
/// - 128 channels × (256 KiB mux window + 64 KiB in-process pipe + 64 KiB
///   [`FREE_LINE`]) = 48 MiB
/// - [`LONG_LINES`]: 16 × 1 MiB (the longest request line) = 16 MiB
///
/// About 64 MiB for a device, over all its sessions. That is its input only:
/// not the parsed copy of a long line, nor what the mux adds per channel
/// (its 64 KiB copy buffer, and up to 256 KiB of answers the device doesn't
/// read, with 64 KiB more in the pipe).
pub const IN_FLIGHT: usize = 128;
/// What a channel may hold of one request line before it needs one of the
/// device's [`LONG_LINES`] places (V3.2).
pub const FREE_LINE: usize = 64 * 1024;
/// Request lines longer than [`FREE_LINE`] one device may have here at
/// once, over all its sessions (V3.2). Past it the next one waits, unread,
/// until one's request has ended: nothing is refused.
pub const LONG_LINES: usize = 16;
/// A live device session, which each of its channels is served for.
#[derive(Clone)]
pub struct Bound {
    /// The session's ID.
    pub id: String,
    pub cert: MemberCert,
    /// The session's close code once it ends (`REVOKED`, `SHUTDOWN`, …).
    pub closed: watch::Receiver<Option<String>>,
    /// The mesh session's registry ID, for the audit.
    pub mesh_session: u64,
    /// The device's requests in flight, shared by all its sessions.
    pub in_flight: Arc<tokio::sync::Semaphore>,
    /// The device's open channels, shared by all its sessions
    /// ([`CHANNELS`]): each channel holds a permit for its whole life.
    pub channels: Arc<tokio::sync::Semaphore>,
    /// The device's places for long request lines ([`LONG_LINES`]), shared
    /// by all its sessions.
    pub long_lines: Arc<tokio::sync::Semaphore>,
    /// Where it is from and since when, for SubscribeMesh (ruling 33).
    pub from: Where,
}

/// Where a device session is from (ruling 33).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Where {
    /// Unix seconds it opened.
    pub since: i64,
    /// The device's `ip:port` as this computer saw it.
    pub address: String,
    /// The hub it came through.
    pub via_hub: Option<String>,
}

/// The device sessions open on this computer, by session ID, and the
/// places held for sessions being admitted. Their caps ([`DEVICES`],
/// [`SESSIONS_PER_DEVICE`]) are a pool of their own: devices never take a
/// computer's place in the inbound sessions (C48).
#[derive(Default)]
pub struct DeviceSessions {
    live: Mutex<Live>,
    /// Told the whole list on every open and close (ruling 33).
    monitor: Option<Arc<super::monitor::Monitor>>,
}

#[derive(Default)]
struct Live {
    open: HashMap<String, Bound>,
    /// Places held, by member: admitted, not yet open.
    held: HashMap<String, usize>,
}

impl Live {
    fn sessions_of(&self, member_id: &str) -> usize {
        self.open
            .values()
            .filter(|bound| bound.cert.member_id == member_id)
            .count()
            + self.held.get(member_id).copied().unwrap_or(0)
    }

    fn devices(&self) -> usize {
        let mut devices: Vec<&str> = self
            .open
            .values()
            .map(|bound| bound.cert.member_id.as_str())
            .chain(self.held.keys().map(String::as_str))
            .collect();
        devices.sort_unstable();
        devices.dedup();
        devices.len()
    }
}

/// Why a device can't have another session here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoRoom {
    /// It holds [`SESSIONS_PER_DEVICE`] already.
    Sessions,
    /// [`DEVICES`] other devices hold sessions.
    Devices,
}

impl NoRoom {
    /// The audit's name for it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sessions => "sessions",
            Self::Devices => "devices",
        }
    }
}

impl DeviceSessions {
    /// A registry that tells `monitor` (SubscribeMesh) its sessions.
    pub fn telling(monitor: Arc<super::monitor::Monitor>) -> Self {
        Self {
            live: Mutex::default(),
            monitor: Some(monitor),
        }
    }

    /// Tell the monitor the list, under the registry's lock so two changes
    /// are told in the order they happened.
    fn tell(&self, live: &Live) {
        let Some(monitor) = &self.monitor else {
            return;
        };
        let mut sessions: Vec<pu_core::protocol::MeshDeviceSession> = live
            .open
            .iter()
            .map(|(id, bound)| pu_core::protocol::MeshDeviceSession {
                session: id.clone(),
                member_id: bound.cert.member_id.clone(),
                since: bound.from.since,
                address: bound.from.address.clone(),
                via_hub: bound.from.via_hub.is_some(),
            })
            .collect();
        sessions.sort_by(|a, b| (a.since, &a.session).cmp(&(b.since, &b.session)));
        monitor.set_device_sessions(sessions);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Live> {
        self.live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Hold a place for a session of `member_id`, checked and taken under
    /// one lock, so devices admitted at once can't pass the caps together.
    /// The place is given back when the reservation drops unopened.
    pub fn reserve(self: &Arc<Self>, member_id: &str) -> Result<Reservation, NoRoom> {
        let mut live = self.lock();
        if live.sessions_of(member_id) >= SESSIONS_PER_DEVICE {
            return Err(NoRoom::Sessions);
        }
        if live.sessions_of(member_id) == 0 && live.devices() >= DEVICES {
            return Err(NoRoom::Devices);
        }
        *live.held.entry(member_id.to_string()).or_default() += 1;
        Ok(Reservation {
            sessions: self.clone(),
            member_id: Some(member_id.to_string()),
        })
    }

    /// Open the session `reservation` held for the device `cert` names: its
    /// ID (128 random bits), unregistered when the returned guard drops. It
    /// shares the device's in-flight budget with the device's other open
    /// sessions.
    pub fn open(
        self: &Arc<Self>,
        mut reservation: Reservation,
        cert: MemberCert,
        closed: watch::Receiver<Option<String>>,
        mesh_session: u64,
        from: Where,
    ) -> Open {
        let id = new_id();
        let mut live = self.lock();
        if let Some(member) = reservation.member_id.take() {
            release(&mut live, &member);
        }
        let (in_flight, channels, long_lines) = live
            .open
            .values()
            .find(|bound| bound.cert.member_id == cert.member_id)
            .map_or_else(
                || {
                    (
                        Arc::new(tokio::sync::Semaphore::new(IN_FLIGHT)),
                        Arc::new(tokio::sync::Semaphore::new(CHANNELS)),
                        Arc::new(tokio::sync::Semaphore::new(LONG_LINES)),
                    )
                },
                |bound| {
                    (
                        bound.in_flight.clone(),
                        bound.channels.clone(),
                        bound.long_lines.clone(),
                    )
                },
            );
        live.open.insert(
            id.clone(),
            Bound {
                id: id.clone(),
                cert,
                closed,
                mesh_session,
                in_flight,
                channels,
                long_lines,
                from,
            },
        );
        self.tell(&live);
        Open {
            sessions: self.clone(),
            id,
        }
    }

    /// [`Self::reserve`] then [`Self::open`] (tests).
    #[cfg(test)]
    pub fn open_now(
        self: &Arc<Self>,
        cert: MemberCert,
        closed: watch::Receiver<Option<String>>,
        mesh_session: u64,
        from: Where,
    ) -> Open {
        let reservation = self.reserve(&cert.member_id).expect("room");
        self.open(reservation, cert, closed, mesh_session, from)
    }

    /// The session `id` names, while it is open and not told to close.
    pub fn get(&self, id: &str) -> Option<Bound> {
        self.lock()
            .open
            .get(id)
            .filter(|bound| bound.closed.borrow().is_none())
            .cloned()
    }

    /// Open sessions.
    pub fn count(&self) -> usize {
        self.lock().open.len()
    }
}

fn release(live: &mut Live, member_id: &str) {
    if let Some(held) = live.held.get_mut(member_id) {
        *held -= 1;
        if *held == 0 {
            live.held.remove(member_id);
        }
    }
}

/// A place held for a device session; dropped unopened, it is given back.
pub struct Reservation {
    sessions: Arc<DeviceSessions>,
    member_id: Option<String>,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if let Some(member) = self.member_id.take() {
            release(&mut self.sessions.lock(), &member);
        }
    }
}

/// A registered device session; dropping it unregisters it.
pub struct Open {
    sessions: Arc<DeviceSessions>,
    pub id: String,
}

impl Drop for Open {
    fn drop(&mut self) {
        let mut live = self.sessions.lock();
        live.open.remove(&self.id);
        self.sessions.tell(&live);
    }
}

fn new_id() -> String {
    use rand::RngExt as _;
    let mut bytes = [0u8; 16];
    rand::rng().fill(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Ruling 34: the TLS exporter label a B2 device's proof signs (32 bytes,
/// empty context).
pub const PROOF_LABEL: &[u8] = b"EXPORTER-pu-device-se";
/// How long a B2 device has, from the handshake, to send its proof.
#[cfg(not(test))]
pub const PROOF_DEADLINE: Duration = Duration::from_secs(5);
#[cfg(test)]
pub const PROOF_DEADLINE: Duration = Duration::from_millis(300);
/// The longest proof line read (a signature is ~100 base64 characters).
const PROOF_LINE: usize = 1024;

/// The proof a session's `exporter` (ruling 34): the Secure Enclave key's
/// signature over it, standard base64 of ASN.1 DER ECDSA P-256 SHA-256.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Proof {
    r#type: String,
    sig: String,
}

/// Ruling 34 (outcome B2): when `cert` carries a Secure Enclave key, read
/// the device's one `device_proof` line within [`PROOF_DEADLINE`] and check
/// its signature over this session's `exporter` against that key. Reads
/// byte by byte, so nothing past the line (the device's mux preface) is
/// taken. Outcome A (no key in the certificate) reads nothing: the TLS key
/// is the Secure Enclave key and the handshake was the proof.
pub async fn device_proof<S>(
    tls: &mut S,
    cert: &MemberCert,
    exporter: &[u8],
) -> Result<(), &'static str>
where
    S: AsyncRead + Unpin,
{
    use tokio::io::AsyncReadExt as _;
    #[cfg(test)]
    if FAILING_PROOF
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(&cert.member_id)
    {
        return Err("test");
    }
    let Some(se_spki) = &cert.se_spki else {
        return Ok(());
    };
    let read = async {
        let mut line = Vec::new();
        loop {
            let byte = tls.read_u8().await.map_err(|_| "closed")?;
            if byte == b'\n' {
                return Ok(line);
            }
            if line.len() == PROOF_LINE {
                return Err("too_long");
            }
            line.push(byte);
        }
    };
    let line = tokio::time::timeout(PROOF_DEADLINE, read)
        .await
        .map_err(|_| "late")??;
    check_proof(&line, se_spki, exporter)
}

/// Ruling 34: whether `line` (without its newline) is a `device_proof` by
/// the Secure Enclave key `se_spki` over `exporter`: `malformed` unless it
/// is exactly `{"type":"device_proof","sig":"<standard base64>"}`,
/// `signature` unless that key signed those bytes. The shared vector is
/// `docs/reference/fixtures/mesh-device/device-proof.json`.
pub fn check_proof(line: &[u8], se_spki: &[u8], exporter: &[u8]) -> Result<(), &'static str> {
    use base64::Engine as _;
    let proof: Proof = serde_json::from_slice(line).map_err(|_| "malformed")?;
    if proof.r#type != "device_proof" {
        return Err("malformed");
    }
    let sig = base64::engine::general_purpose::STANDARD
        .decode(proof.sig)
        .map_err(|_| "malformed")?;
    let point = pu_core::identity::p256_point(se_spki).ok_or("key")?;
    ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_ASN1, point)
        .verify(exporter, &sig)
        .map_err(|_| "signature")
}

/// Devices whose proof fails (tests: the seam's place, before B2 fills it).
#[cfg(test)]
pub(crate) static FAILING_PROOF: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Channels one device may hold open at once over all its sessions (C2.1:
/// concurrency is channels, within the device's budget). Each holds a permit
/// until both the mux and its server task are done with it ([`Permitted`]),
/// so idle or abandoned channels can't pile up buffers; past it, `open_fail`
/// (too many channels).
pub const CHANNELS: usize = IN_FLIGHT;

/// The mux's end of a channel, holding the channel's permit. The mux can keep
/// a channel, and up to a window of its input, long after its server task
/// ended: until the device takes the answers it was sent.
struct Permitted {
    stream: tokio::io::DuplexStream,
    _permit: Arc<tokio::sync::OwnedSemaphorePermit>,
}

impl AsyncRead for Permitted {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for Permitted {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

/// How long a closing session lets its channels write their
/// last line (`REVOKED`, `CERT_EXPIRED`, …) and then the mux flush it.
const CLOSING_GRACE: Duration = if cfg!(test) {
    Duration::from_millis(500)
} else {
    Duration::from_secs(2)
};

/// Serve one admitted (and, under B2, proven) device session in the place
/// `reservation` holds until either side ends, the session is told to
/// close, or the device's certificate expires ([`serve_protocol`]).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn serve<S>(
    engine: Arc<Engine>,
    mut tls: S,
    cert: MemberCert,
    address: SocketAddr,
    via_hub: Option<String>,
    mut guard: super::sessions::SessionGuard,
    reservation: Reservation,
    audit: impl Fn(&str),
) where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let from = Where {
        since: super::unix_now(),
        address: address.to_string(),
        via_hub,
    };
    let open = engine.mesh_device_sessions().open(
        reservation,
        cert.clone(),
        guard.watch(),
        guard.id,
        from,
    );
    let ended = serve_protocol(&engine, &mut tls, &cert, &mut guard, &open).await;
    drop(open);
    audit(&format!("closed:{ended}"));
}

/// C1: serve the daemon's protocol on the session. The daemon is the
/// MACH-013 mux server; each channel the device opens is one daemon
/// connection bound to this session ([`crate::ipc_server::device`]), so
/// every request and stream frame is authorized as the device. When the session ends (revoked, certificate expired,
/// told to close) every open channel gets one last `Error` line with the
/// code, then the mux closes.
async fn serve_protocol<S>(
    engine: &Arc<Engine>,
    tls: &mut S,
    cert: &MemberCert,
    guard: &mut super::sessions::SessionGuard,
    open: &Open,
) -> String
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    use pu_transport::mux::{self, OpenRefusal, ServerConfig, frame};
    let Some(bound) = engine.mesh_device_sessions().get(&open.id) else {
        return "ended".into();
    };
    // The channels' own close signal: the session's code, or the
    // certificate's expiry, which the registry doesn't see. Told exactly.
    let (close, closed) = watch::channel(None::<String>);
    let bound = Bound { closed, ..bound };
    // Every channel's task, so none outlives the session.
    let tasks: Arc<Mutex<Vec<tokio::task::AbortHandle>>> = Arc::default();
    let connect = {
        let engine = engine.clone();
        let tasks = tasks.clone();
        move || {
            let result = if bound.closed.borrow().is_some() {
                Err(std::io::Error::other(OpenRefusal {
                    reason: frame::REASON_OTHER,
                    message: "the device session is closing".into(),
                }))
            } else {
                match bound.channels.clone().try_acquire_owned() {
                    Err(_) => Err(std::io::Error::other(OpenRefusal {
                        reason: frame::REASON_TOO_MANY_CHANNELS,
                        message: format!(
                            "{}: this device has {CHANNELS} channels open already",
                            crate::engine_state::codes::PEER_BUSY
                        ),
                    })),
                    Ok(permit) => {
                        let (ours, theirs) = tokio::io::duplex(64 * 1024);
                        let permit = Arc::new(permit);
                        let theirs = Permitted {
                            stream: theirs,
                            _permit: permit.clone(),
                        };
                        let engine = engine.clone();
                        let bound = bound.clone();
                        let task = tokio::spawn(async move {
                            let _permit = permit;
                            crate::ipc_server::device::serve_channel(bound, ours, engine).await;
                        });
                        let mut tasks = tasks
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        tasks.retain(|task| !task.is_finished());
                        tasks.push(task.abort_handle());
                        Ok(theirs)
                    }
                }
            };
            std::future::ready(result)
        }
    };
    let expires_in = until(cert.expires_at, &cert.member_id);
    // Ends the session from this side: each channel writes its last line
    // with the code, the mux carries them out (within the grace), then
    // `serve_until` returns.
    let shutdown = async {
        let code = tokio::select! {
            code = guard.closed() => code,
            () = tokio::time::sleep(expires_in) => {
                crate::engine_state::codes::CERT_EXPIRED.into()
            }
        };
        let _ = close.send(Some(code));
    };
    let (read, write) = tokio::io::split(&mut *tls);
    let served = mux::serve_until(
        read,
        write,
        connect,
        ServerConfig {
            max_channels: CHANNELS,
            ..ServerConfig::default()
        },
        shutdown,
        CLOSING_GRACE,
    )
    .await;
    // Every last line is out (`serve_until` flushed it): tell the device
    // the stream ends, within the grace.
    let _ = tokio::time::timeout(CLOSING_GRACE, tls.shutdown()).await;
    // Ended by the device, or the mux: any channel still running stops.
    let code = close.borrow().clone();
    if code.is_none() {
        let _ = close.send(Some("ended".into()));
    }
    for task in tasks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .drain(..)
    {
        task.abort();
    }
    match (code, served) {
        (Some(code), _) => code,
        (None, Ok(())) => "ended".into(),
        (None, Err(error)) => format!("error:{error}"),
    }
}

/// How long a refused `pu-device/2` device has to open its first channel,
/// ask, and take the answer ([`refuse`]).
pub(crate) const REFUSAL_DEADLINE: Duration = if cfg!(test) {
    Duration::from_secs(2)
} else {
    Duration::from_secs(3)
};

/// The most a refused device may send. The mux queues what it answers with
/// no limit of its own (an `open` or a `ping` is at least 9 bytes and queues
/// one small frame), so this is what bounds the memory a refused device that
/// floods and never reads can take: at most ~900 small frames. A `DeviceHello`
/// needs well under 200 bytes.
pub(crate) const REFUSAL_INPUT: u64 = 8 * 1024;

/// Whether `cert` has expired. The handshake checked it; the proof may have
/// taken it past its end.
pub(crate) fn expired(cert: &MemberCert) -> bool {
    until(cert.expires_at, &cert.member_id).is_zero()
}

/// C2.2: tell a device this machine won't serve why. On `pu-device/2` the
/// mux runs just long enough for the first channel: its first line is read
/// and dropped unparsed, whatever it asks, and answered with one
/// `Error{code}`; any other channel is refused; then the session closes. All
/// of it within [`REFUSAL_DEADLINE`] and [`REFUSAL_INPUT`] (past which it
/// ends at once), and with no place in [`DeviceSessions`],
/// no channel permit and no task of its own: the caller's handshake permit is
/// what bounds it.
pub(crate) async fn refuse<S>(tls: &mut S, code: &str)
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    use pu_transport::mux::{self, OpenRefusal, ServerConfig, frame};
    use tokio::io::AsyncReadExt as _;
    let message = format!("this machine refused the device session ({code})");
    // The first channel's far end, taken by the channel that opens first.
    let (mut ours, theirs) = tokio::io::duplex(4 * 1024);
    let mut first = Some(theirs);
    let connect = || {
        std::future::ready(first.take().ok_or_else(|| {
            std::io::Error::other(OpenRefusal {
                reason: frame::REASON_OTHER,
                message: code.into(),
            })
        }))
    };
    // Resolves, closing the mux, once the first channel has its answer.
    let answered = async {
        if skip_line(&mut ours).await {
            let answer = pu_core::protocol::Response::error(code, message.as_str());
            if let Ok(mut line) = serde_json::to_vec(&answer) {
                line.push(b'\n');
                let _ = ours.write_all(&line).await;
            }
        }
        drop(ours);
    };
    let told = async {
        let (read, write) = tokio::io::split(&mut *tls);
        let _ = mux::serve_until(
            read.take(REFUSAL_INPUT),
            write,
            connect,
            ServerConfig::default(),
            answered,
            CLOSING_GRACE,
        )
        .await;
        let _ = tls.shutdown().await;
    };
    let _ = tokio::time::timeout(REFUSAL_DEADLINE, told).await;
}

/// Read past the first newline, keeping nothing; `false` when the stream
/// ended before one.
async fn skip_line(stream: &mut (impl AsyncRead + Unpin)) -> bool {
    use tokio::io::AsyncReadExt as _;
    let mut buffer = [0u8; 1024];
    loop {
        match stream.read(&mut buffer).await {
            Ok(0) | Err(_) => return false,
            Ok(read) if buffer[..read].contains(&b'\n') => return true,
            Ok(_) => {}
        }
    }
}

/// How long until `expires_at` (unix seconds), from now; at once in tests
/// for a member in [`EXPIRING`].
fn until(expires_at: i64, member_id: &str) -> Duration {
    #[cfg(test)]
    if EXPIRING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .any(|(member, _)| member == member_id)
    {
        let after = EXPIRING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|(member, _)| member == member_id)
            .map_or(Duration::ZERO, |(_, after)| *after);
        return after;
    }
    #[cfg(not(test))]
    let _ = member_id;
    until_unix(expires_at)
}

/// Devices whose certificate "expires" this long after their session opens
/// (tests: the expiry's place without a short-lived certificate).
#[cfg(test)]
pub(crate) static EXPIRING: Mutex<Vec<(String, Duration)>> = Mutex::new(Vec::new());

fn until_unix(expires_at: i64) -> Duration {
    let left = expires_at.saturating_sub(super::unix_now());
    Duration::from_secs(u64::try_from(left).unwrap_or(0))
}

#[cfg(test)]
#[path = "device_tests.rs"]
mod tests;
