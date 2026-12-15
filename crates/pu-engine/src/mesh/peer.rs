//! A mesh session over TLS (C22, C24 Rev 2.5): the peer hello, the inbound
//! side (mux server) and the outbound side (mux client).
//!
//! - The dialler is the mux client. Its first channel is the control
//!   channel, carrying the hello each way and then the server's
//!   `session_closing` notice. Every later channel is one request.
//! - A session ends when its registry entry is told to close (revocation,
//!   `pu mesh leave`), when the peer's certificate expires (`CERT_EXPIRED`),
//!   when the mux ends, or when no hello arrives within its deadline.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use pu_core::mesh::root::MemberCert;
use pu_transport::mux::{
    self, ClientConfig, MuxClient, MuxReader, MuxWriter, OpenError, OpenRefusal, ServerConfig,
    frame,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

use crate::engine::Engine;
use crate::engine_state::codes::{
    CERT_EXPIRED, PEER_BUSY, PEER_IDENTITY, PEER_UNREACHABLE, PEER_VERSION,
};
use crate::mesh::sessions::SessionGuard;
use crate::principal::{PeerContext, Principal};

/// The peer protocol versions this build speaks.
pub const VERSIONS: &[u32] = &[1];
/// What this build offers in the hello (C22): operation requests and
/// terminal streams. `policy_push` is P4.
pub const FEATURES: &[&str] = &["ops", "attach"];
/// The longest control line read (a hello or a notice).
const CONTROL_LINE_LIMIT: u64 = 64 * 1024;
/// How long a closing session waits for the peer to take its notice.
const CLOSING_GRACE: Duration = Duration::from_millis(500);

/// The first line each side writes on the control channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename = "peer_hello")]
pub struct Hello {
    pub versions: Vec<u32>,
    pub features: Vec<String>,
    pub member_id: String,
    pub mesh_id: String,
    pub policy_version: u64,
}

impl Hello {
    /// This computer's hello. A debug build reads `PU_MESH_PEER_VERSIONS`
    /// (comma-separated) in place of [`VERSIONS`], so C27 can prove a
    /// version mismatch fails closed; a release build never does.
    pub fn ours(identity: &super::Identity) -> Self {
        Self {
            versions: versions(),
            features: FEATURES.iter().map(|f| f.to_string()).collect(),
            member_id: identity.me.member_id.clone(),
            mesh_id: identity.trust.mesh_id.clone(),
            policy_version: identity.policy_version,
        }
    }
}

fn versions() -> Vec<u32> {
    #[cfg(debug_assertions)]
    if let Ok(text) = std::env::var("PU_MESH_PEER_VERSIONS") {
        let parsed: Vec<u32> = text
            .split(',')
            .filter_map(|v| v.trim().parse().ok())
            .collect();
        if !parsed.is_empty() {
            return parsed;
        }
    }
    VERSIONS.to_vec()
}

/// A control-channel notice from the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename = "session_closing")]
pub struct Closing {
    pub code: String,
}

/// What the two hellos agreed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agreed {
    pub version: u32,
    pub features: Vec<String>,
}

/// A session failure, as the `Error` code and message a caller sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerError {
    pub code: String,
    pub message: String,
}

impl PeerError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
        }
    }

    pub fn into_response(self) -> pu_core::protocol::Response {
        pu_core::protocol::Response::Error {
            code: self.code,
            message: self.message,
            detail: None,
        }
    }
}

impl std::fmt::Display for PeerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

/// Check `theirs` against the TLS peer and agree a version and features
/// (C22): the hello must echo the certificate's member and mesh; the
/// highest common version wins; unknown features are ignored.
pub fn negotiate(ours: &Hello, theirs: &Hello, peer: &MemberCert) -> Result<Agreed, PeerError> {
    if theirs.member_id != peer.member_id || theirs.mesh_id != peer.mesh_id {
        return Err(PeerError::new(
            PEER_IDENTITY,
            format!(
                "the hello names {} in {}, but the session's certificate is {}'s",
                theirs.member_id, theirs.mesh_id, peer.member_id
            ),
        ));
    }
    let version = ours
        .versions
        .iter()
        .filter(|v| theirs.versions.contains(v))
        .max()
        .copied()
        .ok_or_else(|| {
            PeerError::new(
                PEER_VERSION,
                format!(
                    "no common peer protocol version (ours {:?}, theirs {:?})",
                    ours.versions, theirs.versions
                ),
            )
        })?;
    if theirs.policy_version > ours.policy_version {
        tracing::info!(
            member_id = %theirs.member_id,
            theirs = theirs.policy_version,
            ours = ours.policy_version,
            "a peer holds a newer mesh policy: pull the newest policy"
        );
    }
    Ok(Agreed {
        version,
        features: ours
            .features
            .iter()
            .filter(|f| theirs.features.contains(f))
            .cloned()
            .collect(),
    })
}

pub(crate) async fn read_control_line<R: AsyncRead + Unpin>(
    read: &mut BufReader<R>,
) -> io::Result<String> {
    let mut line = Vec::new();
    (&mut *read)
        .take(CONTROL_LINE_LIMIT)
        .read_until(b'\n', &mut line)
        .await?;
    if !line.ends_with(b"\n") {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "the control channel ended or sent an overlong line",
        ));
    }
    String::from_utf8(line).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

pub(crate) async fn write_json<W: AsyncWrite + Unpin, T: Serialize>(
    write: &mut W,
    value: &T,
) -> io::Result<()> {
    let mut line = serde_json::to_vec(value).map_err(io::Error::other)?;
    line.push(b'\n');
    write.write_all(&line).await?;
    write.flush().await
}

/// How an inbound session is bounded (C24, C25).
#[derive(Debug, Clone, Copy)]
pub struct InboundLimits {
    pub hello: Duration,
    pub in_flight: usize,
    pub idle: Duration,
}

impl Default for InboundLimits {
    fn default() -> Self {
        Self {
            hello: Duration::from_secs(5),
            in_flight: 32,
            idle: Duration::from_secs(60),
        }
    }
}

/// What an inbound session knows of its peer.
pub struct InboundPeer {
    pub cert: MemberCert,
    pub address: String,
}

/// Serve one inbound session on `tls` until it ends. `guard` is its
/// registry entry; dropping it at the end unregisters the session.
pub async fn serve_inbound<S>(
    engine: Arc<Engine>,
    tls: S,
    peer: InboundPeer,
    ours: Hello,
    mut guard: Option<SessionGuard>,
    limits: InboundLimits,
    refusal: Option<String>,
) where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (read, write) = tokio::io::split(tls);
    let (hello_tx, hello_rx) = oneshot::channel();
    let (notice_tx, notice_rx) = mpsc::channel::<String>(1);
    let hello_done = Arc::new(AtomicBool::new(false));
    let mut control = Some((hello_tx, notice_rx));
    let ingress = super::ingress::Ingress::new(
        engine.clone(),
        Principal::Peer(PeerContext::new(peer.cert.clone())),
        guard.as_ref().map_or(0, |guard| guard.id),
    );
    let connect = {
        let hello_done = hello_done.clone();
        let cert = peer.cert.clone();
        let sessions = engine.mesh_sessions().clone();
        let refused = refusal.clone();
        move || {
            let result = if let Some((hello_tx, notice_rx)) = control.take() {
                let (ours_end, theirs_end) = tokio::io::duplex(CONTROL_LINE_LIMIT as usize);
                tokio::spawn(server_control(
                    ours_end,
                    ours.clone(),
                    cert.clone(),
                    hello_tx,
                    notice_rx,
                    // A session admitted only to be told why not never
                    // opens for requests.
                    refused.is_none().then(|| hello_done.clone()),
                ));
                Ok(theirs_end)
            } else if let Some(code) = &refused {
                // Over a cap (C25): every request channel is refused as
                // busy, even one opened before the notice arrives.
                Err(io::Error::other(OpenRefusal {
                    reason: frame::REASON_TOO_MANY_CHANNELS,
                    message: format!("{code}: this session is over its member's cap"),
                }))
            } else if !hello_done.load(Ordering::Acquire) {
                Err(io::Error::other(OpenRefusal {
                    reason: frame::REASON_OTHER,
                    message: "the peer hello comes first".into(),
                }))
            } else {
                match sessions.begin_request(&cert.member_id, limits.in_flight) {
                    Some(in_flight) => Ok(ingress.open_channel(in_flight)),
                    None => Err(io::Error::other(OpenRefusal {
                        reason: frame::REASON_TOO_MANY_CHANNELS,
                        message: format!(
                            "{PEER_BUSY}: {} requests already in flight",
                            limits.in_flight
                        ),
                    })),
                }
            };
            std::future::ready(result)
        }
    };
    let serve = mux::serve(
        read,
        write,
        connect,
        ServerConfig {
            idle_timeout: limits.idle,
            ..ServerConfig::default()
        },
    );
    tokio::pin!(serve);
    let hello_deadline = tokio::time::sleep(limits.hello);
    tokio::pin!(hello_deadline);
    let expiry = tokio::time::sleep(until(peer.cert.expires_at));
    tokio::pin!(expiry);
    let mut hello_rx = hello_rx;
    let mut hello_pending = true;
    let ended = loop {
        tokio::select! {
            served = &mut serve => break match served {
                Ok(()) => "closed".to_string(),
                Err(error) => format!("error:{error}"),
            },
            agreed = &mut hello_rx, if hello_pending => {
                hello_pending = false;
                match agreed {
                    Ok(Ok(agreed)) => {
                        if let Some(code) = &refusal {
                            // Admitted to say why not (C25 overflow after TLS).
                            let _ = notice_tx.try_send(code.clone());
                            let _ = tokio::time::timeout(CLOSING_GRACE, &mut serve).await;
                            break format!("error:{code}");
                        }
                        tracing::debug!(member_id = %peer.cert.member_id, ?agreed, "mesh session open");
                        hello_done.store(true, Ordering::Release);
                    }
                    Ok(Err(error)) => {
                        // The control task already sent its notice.
                        let _ = tokio::time::timeout(CLOSING_GRACE, &mut serve).await;
                        break format!("error:{}", error.code);
                    }
                    Err(_) => break "error:no hello".to_string(),
                }
            }
            () = &mut hello_deadline, if hello_pending => {
                break "error:no hello within the deadline".to_string();
            }
            code = closed(&mut guard) => {
                let _ = notice_tx.try_send(code.clone());
                let _ = tokio::time::timeout(CLOSING_GRACE, &mut serve).await;
                break code;
            }
            () = &mut expiry => {
                let _ = notice_tx.try_send(CERT_EXPIRED.to_string());
                let _ = tokio::time::timeout(CLOSING_GRACE, &mut serve).await;
                break CERT_EXPIRED.to_string();
            }
        }
    };
    if let Some(guard) = &guard {
        super::ingress::audit_session(
            &engine,
            "close",
            &peer.cert.member_id,
            guard.id,
            &peer.address,
            std::str::from_utf8(super::ALPN_PEER).unwrap_or("-"),
            &ended,
        );
    }
}

/// The code `guard`'s session is told to close with; never, without one.
async fn closed(guard: &mut Option<SessionGuard>) -> String {
    match guard {
        Some(guard) => guard.closed().await,
        None => std::future::pending().await,
    }
}

/// How long until `expires_at` (unix seconds), from now.
fn until(expires_at: i64) -> Duration {
    let left = expires_at.saturating_sub(super::unix_now());
    Duration::from_secs(u64::try_from(left).unwrap_or(0))
}

/// The server's control channel: take the client's hello, answer with
/// ours, report what was agreed, then carry one `session_closing` notice.
async fn server_control(
    stream: tokio::io::DuplexStream,
    ours: Hello,
    peer: MemberCert,
    agreed_tx: oneshot::Sender<Result<Agreed, PeerError>>,
    mut notices: mpsc::Receiver<String>,
    open: Option<Arc<AtomicBool>>,
) {
    let (read, mut write) = tokio::io::split(stream);
    let mut read = BufReader::new(read);
    let theirs = match read_control_line(&mut read).await {
        Ok(line) => serde_json::from_str::<Hello>(line.trim())
            .map_err(|e| PeerError::new(PEER_VERSION, format!("not a peer hello: {e}"))),
        Err(e) => Err(PeerError::new(PEER_VERSION, e.to_string())),
    };
    let agreed = theirs.and_then(|theirs| negotiate(&ours, &theirs, &peer));
    // Open for requests before the peer can see our hello, so a request
    // channel it opens right after never meets "hello comes first".
    if agreed.is_ok()
        && let Some(open) = &open
    {
        open.store(true, Ordering::Release);
    }
    if write_json(&mut write, &ours).await.is_err() {
        let _ = agreed_tx.send(Err(PeerError::new(
            PEER_UNREACHABLE,
            "the hello could not be sent",
        )));
        return;
    }
    if let Err(error) = &agreed {
        let _ = write_json(
            &mut write,
            &Closing {
                code: error.code.clone(),
            },
        )
        .await;
        let _ = write.shutdown().await;
        let _ = agreed_tx.send(agreed);
        return;
    }
    let _ = agreed_tx.send(agreed);
    let mut sink = [0u8; 256];
    loop {
        tokio::select! {
            code = notices.recv() => {
                if let Some(code) = code {
                    let _ = write_json(&mut write, &Closing { code }).await;
                }
                let _ = write.shutdown().await;
                return;
            }
            // The client sends nothing more on control; its end closes it.
            read = read.read(&mut sink) => {
                if matches!(read, Ok(0) | Err(_)) {
                    return;
                }
            }
        }
    }
}

/// An outbound session: this computer dialled `member_id`.
pub struct Outbound {
    mux: MuxClient,
    pub member_id: String,
    /// The server's verified certificate, checked again on route reuse.
    pub peer: MemberCert,
    pub agreed: Agreed,
    /// The policy version the peer held when the session opened (its
    /// hello), for Devices (C44).
    pub peer_policy_version: u64,
    /// The code the session closed with, once it did (by either side), and
    /// whether the server named it (its `session_closing` notice).
    closing: Arc<std::sync::Mutex<Option<(String, bool)>>>,
    /// Set once the session task has recorded how the session ended.
    ended: tokio::sync::watch::Receiver<bool>,
    _task: tokio::task::JoinHandle<()>,
}

impl Outbound {
    /// Run the hello over an established TLS stream to `peer` and start
    /// the session. The caller has checked `peer` against the policy.
    pub async fn start<S>(
        tls: S,
        peer: MemberCert,
        ours: Hello,
        mut guard: SessionGuard,
        hello_deadline: Duration,
    ) -> Result<Self, PeerError>
    where
        S: AsyncRead + AsyncWrite + Send + 'static,
    {
        let unreachable =
            |e: &dyn std::fmt::Display| PeerError::new(PEER_UNREACHABLE, e.to_string());
        let (read, write) = tokio::io::split(tls);
        let mux = MuxClient::handshake(read, write, ClientConfig::default())
            .await
            .map_err(|e| unreachable(&e))?;
        let hello = async {
            let (control_read, mut control_write) =
                mux.open().await.map_err(|e| unreachable(&e))?;
            write_json(&mut control_write, &ours)
                .await
                .map_err(|e| unreachable(&e))?;
            let mut control_read = BufReader::new(control_read);
            let line = read_control_line(&mut control_read)
                .await
                .map_err(|e| unreachable(&e))?;
            let theirs: Hello = serde_json::from_str(line.trim())
                .map_err(|e| PeerError::new(PEER_VERSION, format!("not a peer hello: {e}")))?;
            let agreed = negotiate(&ours, &theirs, &peer)?;
            Ok::<_, PeerError>((agreed, theirs.policy_version, control_read, control_write))
        };
        let (agreed, peer_policy_version, mut control_read, control_write) =
            match tokio::time::timeout(hello_deadline, hello).await {
                Ok(Ok(done)) => done,
                Ok(Err(error)) => {
                    mux.close();
                    return Err(error);
                }
                Err(_) => {
                    mux.close();
                    return Err(PeerError::new(
                        PEER_UNREACHABLE,
                        "the peer sent no hello within the deadline",
                    ));
                }
            };
        let closing = Arc::new(std::sync::Mutex::new(None));
        let (ended_tx, ended) = tokio::sync::watch::channel(false);
        let task = {
            let mux = mux.clone();
            let closing = closing.clone();
            let expiry = until(peer.expires_at);
            tokio::spawn(async move {
                let _control_write = control_write;
                let notice = |line: std::io::Result<String>| {
                    line.ok()
                        .and_then(|line| serde_json::from_str::<Closing>(line.trim()).ok())
                        .map(|closing| closing.code)
                };
                let code = tokio::select! {
                    line = read_control_line(&mut control_read) => notice(line).map(|code| (code, true)),
                    code = guard.closed() => Some((code, false)),
                    () = tokio::time::sleep(expiry) => Some((CERT_EXPIRED.to_string(), false)),
                    _ = mux.closed() => None,
                };
                // The server's notice may have arrived just before its
                // close: read what the control channel still holds.
                let code = match code {
                    Some(code) => Some(code),
                    None => tokio::time::timeout(
                        Duration::from_millis(100),
                        read_control_line(&mut control_read),
                    )
                    .await
                    .ok()
                    .and_then(notice)
                    .map(|code| (code, true)),
                };
                if let Some(code) = code {
                    *closing.lock().unwrap_or_else(|e| e.into_inner()) = Some(code);
                }
                mux.close();
                ended_tx.send_replace(true);
                drop(guard);
            })
        };
        Ok(Self {
            mux,
            member_id: peer.member_id.clone(),
            peer,
            agreed,
            peer_policy_version,
            closing,
            ended,
            _task: task,
        })
    }

    /// Whether the session has ended.
    pub fn is_closed(&self) -> bool {
        self.mux.is_closed()
    }

    /// The code the session ended with, if the server named one.
    pub fn closing_code(&self) -> Option<String> {
        self.closing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|(code, _)| code.clone())
    }

    /// For a session that ended with `CERT_EXPIRED`, whose certificate
    /// expired as this computer's client reads it (C43 ruling 8): `self`
    /// when the server's notice named it (the server ends a session when
    /// the dialler's certificate expires), `peer` when this side's timer on
    /// the server's certificate did.
    pub fn expired_whose(&self) -> Option<&'static str> {
        match &*self.closing.lock().unwrap_or_else(|e| e.into_inner()) {
            Some((code, from_server)) if code == CERT_EXPIRED => {
                Some(if *from_server { "self" } else { "peer" })
            }
            _ => None,
        }
    }

    /// The code the session ended with, waiting up to `wait` for it to end
    /// and record one (a channel's end can arrive before the session's
    /// close, MESH-ISSUE.30). `None` when it is still open after `wait`, or
    /// ended without a code.
    pub async fn ended_within(&self, wait: Duration) -> Option<String> {
        let mut ended = self.ended.clone();
        let _ = tokio::time::timeout(wait, ended.wait_for(|ended| *ended)).await;
        self.closing_code()
    }

    /// Open one request channel (C24). A peer over its in-flight limit
    /// answers `PEER_BUSY`; a closed session answers its closing code.
    pub async fn open(&self) -> Result<(MuxReader, MuxWriter), PeerError> {
        self.mux.open().await.map_err(|error| match error {
            OpenError::TooManyChannels(message) => PeerError::new(PEER_BUSY, message),
            OpenError::SessionClosed(reason) => match self.closing_code() {
                Some(code) => PeerError::new(&code, format!("the session closed: {reason}")),
                None => PeerError::new(PEER_UNREACHABLE, format!("the session closed: {reason}")),
            },
            other => PeerError::new(PEER_UNREACHABLE, other.to_string()),
        })
    }

    /// End the session.
    pub fn close(&self) {
        self.mux.close();
    }
}

impl Drop for Outbound {
    fn drop(&mut self) {
        self.mux.close();
    }
}
