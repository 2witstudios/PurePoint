//! This machine joining a mesh with a code (V8): the other side of
//! [`super::enroll`].
//!
//! - `MeshJoin` reads the code, dials the machine that made it (its own
//!   addresses and the hub's, whichever connects first), checks its
//!   certificate against the root the code pins, and hands over a request
//!   signed by this machine's key. It answers once the join is held, or may
//!   be: an answer lost on the way is asked for again.
//! - The join then waits here, not in the client that asked: it is recorded
//!   (`MeshStore::joining`) before the token is sent, redialled when its
//!   session ends, and taken up again when the daemon starts.
//! - A machine that was removed has a key its mesh bars for good, so it gets
//!   a new one: before it asks when it knows, or on the same session when
//!   the other machine says so.
//! - Every failure is said in words a person can act on (C2.2), under a
//!   `JOIN_…` code.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::StreamExt as _;
use futures_util::stream::FuturesUnordered;
use pu_core::identity::MachineIdentity;
use pu_core::mesh::invite::REDIAL_ALPN_PREFIX;
use pu_core::mesh::join::{JoinBundle, MeshJoinRequest, SignedJoinRequest};
use pu_core::mesh::join_code::{CodeRefusal, JoinCode};
use pu_core::mesh::root::{MemberKind, hex, mesh_id_of_root};
use pu_core::mesh::store::{ByAgent, JoinEnded, Joining};
use pu_core::protocol::{JoiningState, MeshJoining, Response};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, Error, SignatureScheme};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;

use super::enroll::{ALPN_ENROL, KEEPALIVE, MAX_LINE, ToDevice, sha256};
use super::verify::Trust;
use crate::engine::Engine;

/// How long one address may take to connect.
const CONNECT_DEADLINE: Duration = Duration::from_secs(5);
/// How long TLS, and then the first answer, may take.
const ANSWER_DEADLINE: Duration = Duration::from_secs(15);
/// Between redials while a join waits: under C48's five a minute.
const REDIAL_EVERY: Duration = Duration::from_secs(15);
/// Redials in a row told that the join isn't known before it counts as
/// gone: the other machine may just be starting.
const UNKNOWN_LIMIT: u32 = 4;

/// Why a join didn't happen: an `Error` code and what to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Failure {
    pub code: &'static str,
    pub message: String,
}

impl Failure {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn internal(error: impl std::fmt::Display) -> Self {
        Self::new("MESH", error.to_string())
    }
}

impl From<Failure> for Response {
    fn from(failure: Failure) -> Self {
        Response::error(failure.code, failure.message)
    }
}

impl From<CodeRefusal> for Failure {
    fn from(refusal: CodeRefusal) -> Self {
        let code = match refusal {
            CodeRefusal::NotACode => "JOIN_NOT_A_CODE",
            CodeRefusal::Incomplete => "JOIN_INCOMPLETE",
            CodeRefusal::Version => "JOIN_VERSION",
            CodeRefusal::Expired => "JOIN_EXPIRED",
            CodeRefusal::Clock => "JOIN_CLOCK",
        };
        Self::new(code, refusal.to_string())
    }
}

/// What a `join_refused` reason means to the person at this machine.
fn refused(reason: &str) -> Failure {
    let (code, message) = match reason {
        "token" => (
            "JOIN_UNKNOWN_CODE",
            "that machine doesn't know this code: make a new one with `pu mesh invite`",
        ),
        "used" => (
            "JOIN_USED",
            "this code was used already: make a new one with `pu mesh invite`. If it wasn't you who used it, refuse the other join on an admin",
        ),
        "replaced" => (
            "JOIN_REPLACED",
            "a newer code replaced this one: use the newest, or make another with `pu mesh invite`",
        ),
        "expired" => (
            "JOIN_EXPIRED",
            "the code has expired: make a new one with `pu mesh invite`",
        ),
        "time" => (
            "JOIN_CLOCK",
            "this machine's clock and the other machine's are more than 10 minutes apart: set them, then use a new code",
        ),
        "name" => (
            "JOIN_NAME",
            "this machine's name can't be used in a mesh (one word, no `:`, not `local`): set PU_COMPUTER_NAME for the daemon, then use a new code",
        ),
        "name_taken" => (
            "JOIN_NAME_TAKEN",
            "another machine in the mesh has this machine's name: rename that one on an admin, or set PU_COMPUTER_NAME for this daemon, then use a new code",
        ),
        "full" => (
            "JOIN_FULL",
            "too many joins are waiting there: approve or refuse some on an admin, then use a new code",
        ),
        "revoked" => (
            "JOIN_REVOKED",
            "this machine was removed from the mesh and could not get a new key: use a new code",
        ),
        "refused" => ("JOIN_REFUSED", "an admin refused this machine"),
        _ => (
            "JOIN_FAILED",
            "the other machine could not read the request: update PurePoint on both, then use a new code",
        ),
    };
    Failure::new(code, message)
}

/// The join this daemon is waiting on.
#[derive(Default)]
pub struct JoinWait {
    /// One `MeshJoin` at a time.
    starting: tokio::sync::Mutex<()>,
    task: Mutex<Option<tokio::task::AbortHandle>>,
}

impl JoinWait {
    /// Stop waiting (cancelled, or another join takes its place).
    pub fn stop(&self) {
        if let Some(task) = self.lock().take() {
            task.abort();
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<tokio::task::AbortHandle>> {
        self.task.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait(&self, engine: &Arc<Engine>, hint: String, session: Option<(Session, ToDevice)>) {
        let task = tokio::spawn(run(Arc::downgrade(engine), hint, session));
        if let Some(older) = self.lock().replace(task.abort_handle()) {
            older.abort();
        }
    }
}

// ---- The session ----

/// Checks that the server is the machine the code names, in the mesh the
/// code pins: it presents its certificate and the root (ruling 27).
#[derive(Debug)]
struct CodeVerifier {
    root_sha256: String,
    computer: String,
}

impl CodeVerifier {
    /// The root in `chain`, when it is the pinned one.
    fn root<'a>(&self, chain: &'a [CertificateDer<'_>]) -> Result<&'a [u8], Error> {
        match chain {
            [root] if hex(&sha256(root)) == self.root_sha256 => Ok(root.as_ref()),
            _ => Err(Error::General(
                "it is in another mesh than the code's".into(),
            )),
        }
    }
}

impl ServerCertVerifier for CodeVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let root = self.root(intermediates)?;
        let trust = Trust {
            root_der: root.to_vec(),
            mesh_id: mesh_id_of_root(root).map_err(|e| Error::General(e.to_string()))?,
        };
        let now = i64::try_from(now.as_secs()).unwrap_or(i64::MAX);
        let member = trust.verify(end_entity.as_ref(), now)?;
        if member.member_id != self.computer || member.kind != MemberKind::Computer {
            return Err(Error::General(
                "it is another machine than the code's".into(),
            ));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(Error::PeerIncompatible(
            rustls::PeerIncompatible::Tls12NotOffered,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        super::verify::verify_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![super::verify::SCHEME]
    }
}

struct Session {
    stream: BufReader<TlsStream<TcpStream>>,
}

impl Session {
    async fn send(&mut self, message: &serde_json::Value) -> std::io::Result<()> {
        let mut line = message.to_string().into_bytes();
        line.push(b'\n');
        self.stream.get_mut().write_all(&line).await?;
        self.stream.get_mut().flush().await
    }

    async fn ask(
        &mut self,
        token: Option<&str>,
        request: &SignedJoinRequest,
    ) -> Result<ToDevice, Unanswered> {
        let mut enroll = serde_json::json!({"type": "enroll", "request": request});
        // A redial has no `token` key at all (ruling 27).
        if let Some(token) = token {
            enroll["token"] = token.into();
        }
        self.send(&enroll)
            .await
            .map_err(|e| Unanswered::Unreachable(e.to_string()))?;
        self.next(ANSWER_DEADLINE).await
    }

    async fn next(&mut self, deadline: Duration) -> Result<ToDevice, Unanswered> {
        let mut line = Vec::new();
        let mut limited = (&mut self.stream).take(MAX_BUNDLE);
        let read = tokio::time::timeout(deadline, limited.read_until(b'\n', &mut line)).await;
        match read {
            Ok(Ok(n)) if n > 0 => serde_json::from_slice(&line)
                .map_err(|_| Unanswered::Unreachable("it sent no answer PurePoint knows".into())),
            Ok(Ok(_)) => Err(Unanswered::Unreachable("it closed the connection".into())),
            Ok(Err(error)) => Err(Unanswered::Unreachable(error.to_string())),
            Err(_) => Err(Unanswered::Unreachable("it didn't answer in time".into())),
        }
    }

    /// Tell the other machine its outcome arrived, so it forgets the join.
    async fn received(&mut self) {
        let _ = self
            .send(&serde_json::json!({"type": "join_received"}))
            .await;
        let _ = self.stream.get_mut().shutdown().await;
    }
}

/// The longest answer: an approval carries the whole policy.
const MAX_BUNDLE: u64 = 64 * MAX_LINE;

/// Why no session gave an answer.
#[derive(Debug, PartialEq, Eq)]
enum Unanswered {
    /// It doesn't know the code (`no_application_protocol`).
    Unknown,
    /// It closed before TLS: over C48's caps, or, through the hub, not
    /// linked.
    Busy,
    /// Nothing usable answered; each address and why.
    Unreachable(String),
}

impl Unanswered {
    fn of(address: &str, error: &std::io::Error) -> Self {
        let tls = error
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<Error>());
        match tls {
            Some(Error::AlertReceived(rustls::AlertDescription::NoApplicationProtocol)) => {
                Self::Unknown
            }
            Some(Error::AlertReceived(rustls::AlertDescription::AccessDenied)) => {
                Self::Unreachable(format!("{address} is another machine"))
            }
            Some(Error::General(why)) => Self::Unreachable(format!("{address}: {why}")),
            _ if matches!(
                error.kind(),
                std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset
            ) =>
            {
                Self::Busy
            }
            _ => Self::Unreachable(format!("{address}: {error}")),
        }
    }

    fn failure(self, via: &str) -> Failure {
        match self {
            Self::Unknown => refused("token"),
            Self::Busy => Failure::new(
                "JOIN_BUSY",
                format!(
                    "{via} closed the connection: too many tries in the last minute, or it isn't linked to its hub. Wait a minute, then try again"
                ),
            ),
            Self::Unreachable(tried) => Failure::new(
                "JOIN_UNREACHABLE",
                format!(
                    "can't reach {via}. Tried {tried}. Both machines need to be on one network, or the mesh needs a hub both can reach"
                ),
            ),
        }
    }
}

fn client_config(joining: &Joining) -> Result<rustls::ClientConfig, Error> {
    let mut config = rustls::ClientConfig::builder_with_details(
        super::edge::provider(),
        super::edge::system_clock(),
    )
    .with_protocol_versions(&[&rustls::version::TLS13])?
    .dangerous()
    .with_custom_certificate_verifier(Arc::new(CodeVerifier {
        root_sha256: joining.root_sha256.clone(),
        computer: joining.via.clone(),
    }))
    .with_no_client_auth();
    config.alpn_protocols = vec![
        ALPN_ENROL.to_vec(),
        format!("{REDIAL_ALPN_PREFIX}{}", joining.hint).into_bytes(),
    ];
    config.resumption = rustls::client::Resumption::disabled();
    config.enable_early_data = false;
    config.enable_secret_extraction = false;
    Ok(config)
}

/// A session with the machine that made the code: every address is
/// connected to at once, and the first where that machine answers is used.
async fn dial(joining: &Joining) -> Result<Session, Unanswered> {
    let internal = |e: &dyn std::fmt::Display| Unanswered::Unreachable(e.to_string());
    let connector = tokio_rustls::TlsConnector::from(Arc::new(
        client_config(joining).map_err(|e| internal(&e))?,
    ));
    let name = ServerName::try_from(super::server_name(&joining.via)).map_err(|e| internal(&e))?;
    let mut addresses: Vec<&String> = joining.endpoints.iter().chain(&joining.hub).collect();
    addresses.sort();
    addresses.dedup();
    let mut connecting: FuturesUnordered<_> = addresses
        .into_iter()
        .map(|address| async move {
            let connected =
                tokio::time::timeout(CONNECT_DEADLINE, TcpStream::connect(address.as_str())).await;
            (address, connected)
        })
        .collect();
    let mut tried = Vec::new();
    let mut telling = None;
    while let Some((address, connected)) = connecting.next().await {
        let tcp = match connected {
            Ok(Ok(tcp)) => tcp,
            Ok(Err(error)) => {
                tried.push(format!("{address}: {error}"));
                continue;
            }
            Err(_) => {
                tried.push(format!("{address}: no answer"));
                continue;
            }
        };
        let _ = tcp.set_nodelay(true);
        let handshake = connector.connect(name.clone(), tcp);
        match tokio::time::timeout(ANSWER_DEADLINE, handshake).await {
            Ok(Ok(tls)) => {
                return Ok(Session {
                    stream: BufReader::new(tls),
                });
            }
            Ok(Err(error)) => match Unanswered::of(address, &error) {
                Unanswered::Unreachable(why) => tried.push(why),
                // It doesn't know the code: more telling than being busy.
                Unanswered::Unknown => telling = Some(Unanswered::Unknown),
                Unanswered::Busy => {
                    telling.get_or_insert(Unanswered::Busy);
                }
            },
            Err(_) => tried.push(format!("{address}: no answer")),
        }
    }
    tried.sort();
    Err(telling.unwrap_or_else(|| Unanswered::Unreachable(tried.join("; "))))
}

// ---- Starting ----

fn signed_request(key: &dyn MachineIdentity) -> Result<SignedJoinRequest, Failure> {
    MeshJoinRequest::new(
        MemberKind::Computer,
        &crate::engine::computer_name(),
        key.public_key_spki(),
        super::unix_now(),
    )
    .map_err(|_| refused("name"))?
    .sign(|bytes| key.sign(bytes))
    .map_err(Failure::internal)
}

/// `MeshJoin`: from a pasted code to a join that is held, or why not. It
/// runs to its end even when the client that asked goes away.
pub(crate) async fn start(
    engine: Arc<Engine>,
    code: String,
    by_agent: Option<ByAgent>,
) -> Result<MeshJoining, Failure> {
    tokio::spawn(async move {
        let joined = begin(&engine, &code, by_agent).await;
        engine.mesh_joining_changed();
        joined
    })
    .await
    .map_err(Failure::internal)?
}

async fn begin(
    engine: &Arc<Engine>,
    code: &str,
    by_agent: Option<ByAgent>,
) -> Result<MeshJoining, Failure> {
    let wait = engine.mesh_join_wait();
    let _starting = wait.starting.lock().await;
    let code = JoinCode::parse(code, super::unix_now())?;
    let store = engine
        .mesh_store_if_any()
        .ok_or_else(|| Failure::new("MESH", "this daemon has no mesh state home"))?;
    let key = engine.identity_to_join().await?;
    let mut joining = Joining::new(&code, signed_request(key.as_ref())?, super::unix_now())
        .ok_or(CodeRefusal::NotACode)?;
    joining.by_agent = by_agent;
    // The code again while its join waits: that join.
    if let Some(waiting) = store
        .joining()
        .map_err(Failure::internal)?
        .filter(|waiting| waiting.is_waiting() && waiting.hint == joining.hint)
    {
        return Ok(waiting.report());
    }
    wait.stop();
    store.joining_start(&joining).map_err(Failure::internal)?;
    match first_answer(engine, &mut joining).await {
        Ok(session) => {
            wait.wait(engine, joining.hint.clone(), Some(session));
            Ok(joining.report())
        }
        // The other machine may hold it: this one goes on asking, or an
        // approval could list a machine that never got its certificate.
        Err(NotHeld::Unheard) => {
            wait.wait(engine, joining.hint.clone(), None);
            Ok(joining.report())
        }
        Err(NotHeld::No(failure)) => {
            audit_end(engine, &joining.via, failure.code);
            store.joining_clear().map_err(Failure::internal)?;
            Err(failure)
        }
    }
}

/// Why a first session ended without the join held.
enum NotHeld {
    /// It isn't: nothing was sent, or the answer was no.
    No(Failure),
    /// The token was sent, and no answer came back.
    Unheard,
}

impl From<Failure> for NotHeld {
    fn from(failure: Failure) -> Self {
        Self::No(failure)
    }
}

/// The joining side's audit line for a join that ended without a membership.
fn audit_end(engine: &Engine, via: &str, code: &str) {
    engine.mesh_audit(format!(
        "session=- event=join peer={} address=- alpn=- outcome=error:{code}",
        pu_core::audit::field(via)
    ));
}

/// Hand over the token and the request; the session and its first answer
/// once the join is held. `joining` gets the request that was accepted.
async fn first_answer(
    engine: &Arc<Engine>,
    joining: &mut Joining,
) -> Result<(Session, ToDevice), NotHeld> {
    let via = joining.via.clone();
    let mut session = dial(joining).await.map_err(|e| e.failure(&via))?;
    let token = joining.token.clone();
    let mut answer = session
        .ask(token.as_deref(), &joining.request)
        .await
        .map_err(|_| NotHeld::Unheard)?;
    if matches!(&answer, ToDevice::JoinRefused { reason } if reason == "revoked") {
        tracing::info!("this machine was removed from the mesh it is joining: making a new key");
        let key = engine.renew_machine_identity(Some(&joining.hint)).await?;
        joining.request = signed_request(key.as_ref())?;
        let request = joining.request.clone();
        if let Some(store) = engine.mesh_store_if_any() {
            store
                .joining_update(&joining.hint, |record| record.request = request)
                .map_err(Failure::internal)?;
        }
        answer = session
            .ask(token.as_deref(), &joining.request)
            .await
            .map_err(|_| NotHeld::Unheard)?;
    }
    match answer {
        ToDevice::JoinRefused { reason } => Err(refused(&reason).into()),
        answer => Ok((session, answer)),
    }
}

// ---- Waiting ----

/// Take up a join that waited when the daemon stopped.
pub(crate) fn resume(engine: &Arc<Engine>) {
    let Some(store) = engine.mesh_store_if_any() else {
        return;
    };
    if let Ok(Some(joining)) = store.joining()
        && joining.is_waiting()
    {
        engine.mesh_join_wait().wait(engine, joining.hint, None);
    }
}

/// What one session came to.
enum Followed {
    /// The join ended here: joined, refused or expired.
    Done,
    /// The session ended with the join still held.
    Held,
}

/// Wait for the join `hint` names until it ends, redialling as needed.
async fn run(
    engine: std::sync::Weak<Engine>,
    hint: String,
    mut session: Option<(Session, ToDevice)>,
) {
    let mut unknown = 0;
    loop {
        let Some(engine) = engine.upgrade() else {
            return;
        };
        let Some(joining) = engine
            .mesh_store_if_any()
            .and_then(|store| store.joining().ok().flatten())
            .filter(|joining| joining.hint == hint && joining.is_waiting())
        else {
            return;
        };
        if super::unix_now() >= joining.expires_at {
            return end(&engine, &hint, JoiningState::Expired, expired());
        }
        let opened = match session.take() {
            Some(opened) => Ok(opened),
            None => redial(&joining).await,
        };
        match opened {
            Ok((open, first)) => match follow(&engine, &joining, open, first).await {
                Followed::Done => return,
                Followed::Held => unknown = 0,
            },
            Err(Unanswered::Unknown) => {
                unknown += 1;
                if unknown >= UNKNOWN_LIMIT {
                    let gone = Failure::new(
                        "JOIN_UNKNOWN_CODE",
                        format!(
                            "{} no longer knows this join: use a new code from `pu mesh invite`",
                            joining.via
                        ),
                    );
                    return end(&engine, &hint, JoiningState::Refused, gone);
                }
            }
            Err(error) => tracing::debug!(?error, "the waiting join could not redial"),
        }
        drop(engine);
        tokio::time::sleep(REDIAL_EVERY).await;
    }
}

async fn redial(joining: &Joining) -> Result<(Session, ToDevice), Unanswered> {
    let mut session = dial(joining).await?;
    match session
        .ask(joining.token.as_deref(), &joining.request)
        .await?
    {
        ToDevice::JoinRefused { reason } if reason == "token" => Err(Unanswered::Unknown),
        answer => Ok((session, answer)),
    }
}

/// Follow one session until it says what became of the join, or ends.
async fn follow(
    engine: &Arc<Engine>,
    joining: &Joining,
    mut session: Session,
    first: ToDevice,
) -> Followed {
    let hint = &joining.hint;
    let mut answer = first;
    let mut told = false;
    loop {
        match answer {
            ToDevice::JoinPending { expires_at, .. } => {
                // Held: a redial needs only the hint from now on.
                if !told {
                    told = true;
                    if let Some(store) = engine.mesh_store_if_any() {
                        let _ = store.joining_update(hint, |record| {
                            record.token = None;
                            record.expires_at = expires_at;
                        });
                    }
                    engine.mesh_joining_changed();
                }
            }
            ToDevice::JoinApproved {
                member_cert_pem,
                root_cert_pem,
                policy_envelope,
            } => {
                let bundle = JoinBundle {
                    member_cert_pem,
                    root_cert_pem,
                    policy_envelope: *policy_envelope,
                };
                match engine.join_approved(joining, &bundle).await {
                    Ok(true) => session.received().await,
                    // Cancelled meanwhile: the approval waits there until it
                    // expires.
                    Ok(false) => {}
                    Err(error) => {
                        let failure = Failure::new(
                            "JOIN_FAILED",
                            format!("the approval doesn't check out: {error}"),
                        );
                        end(engine, hint, JoiningState::Refused, failure);
                    }
                }
                return Followed::Done;
            }
            ToDevice::JoinRefused { reason } => {
                end(engine, hint, JoiningState::Refused, refused(&reason));
                session.received().await;
                return Followed::Done;
            }
            ToDevice::JoinExpired => {
                end(engine, hint, JoiningState::Expired, expired());
                return Followed::Done;
            }
        }
        answer = match session.next(3 * KEEPALIVE).await {
            Ok(answer) => answer,
            Err(_) => return Followed::Held,
        };
    }
}

fn expired() -> Failure {
    Failure::new(
        "JOIN_NOT_APPROVED",
        "no admin approved this machine within a day: use a new code from `pu mesh invite`",
    )
}

/// The join ended without a membership: keep why, for the person to see.
fn end(engine: &Arc<Engine>, hint: &str, state: JoiningState, failure: Failure) {
    tracing::info!(code = failure.code, "this machine did not join the mesh");
    let code = failure.code;
    let mut via = None;
    if let Some(store) = engine.mesh_store_if_any()
        && let Err(error) = store.joining_update(hint, |joining| {
            via = Some(joining.via.clone());
            joining.token = None;
            joining.ended = Some(JoinEnded {
                state,
                reason: failure.code.into(),
                message: failure.message,
            });
        })
    {
        tracing::warn!(%error, "could not record how the join ended");
    }
    if let Some(via) = via {
        audit_end(engine, &via, code);
    }
    engine.mesh_joining_changed();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::MeshComputer;

    /// A15: a certificate from the root key can't stand in for the machine
    /// that made the code.
    #[test]
    fn given_another_machine_with_a_valid_certificate_a_join_should_refuse_it() {
        let a = MeshComputer::create();
        let b = MeshComputer::join(&a, "b");
        let root = a.store.pinned_root().unwrap().unwrap();
        let verifier = CodeVerifier {
            root_sha256: hex(&sha256(&root)),
            computer: a.member_id.clone(),
        };
        let verify = |of: &MeshComputer| {
            let cert = CertificateDer::from(of.store.member_cert().unwrap().unwrap());
            let name = ServerName::try_from("any.mesh.pu").unwrap();
            let chain = [CertificateDer::from(root.clone())];
            verifier.verify_server_cert(&cert, &chain, &name, &[], UnixTime::now())
        };
        assert!(verify(&a).is_ok());
        let error = verify(&b).unwrap_err();
        assert!(error.to_string().contains("another machine"), "{error}");
    }
}
