//! The mesh edge (C21, Rev 2.5): the TLS profile and the listener.
//!
//! - TLS 1.3 only, ECDSA P-256 SHA-256 only (certificates and handshake
//!   signatures), key exchange X25519 or secp256r1.
//! - Both sides present a member certificate checked against the pinned
//!   root by [`super::verify`].
//! - A client dials an expected member ID: it sends SNI
//!   `<member-id>.mesh.pu` and accepts only that member, so no route can
//!   swap who answers. A server answers only its own name.
//! - No resumption and no 0-RTT: every session is a full mutual handshake,
//!   so a revocation always meets a fresh certificate check.
//! - The machine key signs through [`MachineKey`]: it never leaves its
//!   backend (Secure Enclave, TPM or file).

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use pu_core::mesh::address::{HostClass, bindable, ip_class};

use pu_core::identity::MachineIdentity;
use rustls::client::{ResolvesClientCert, Resumption};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::CertificateDer;
use rustls::server::{ClientHello, NoServerSessionStorage, ResolvesServerCert};
use rustls::sign::{CertifiedKey, Signer, SigningKey};
use rustls::time_provider::{DefaultTimeProvider, TimeProvider};
use rustls::{Error, SignatureAlgorithm, SignatureScheme};

use super::verify::{ClientVerifier, SCHEME, ServerVerifier, Trust};

/// This computer's member certificate and its machine key.
#[derive(Clone)]
pub struct Credentials {
    pub cert_der: Vec<u8>,
    pub member_id: String,
    pub key: Arc<dyn MachineIdentity>,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("member_id", &self.member_id)
            .finish_non_exhaustive()
    }
}

impl Credentials {
    pub(crate) fn certified_key(&self) -> Arc<CertifiedKey> {
        Arc::new(CertifiedKey::new(
            vec![CertificateDer::from(self.cert_der.clone())],
            Arc::new(MachineKey(self.key.clone())),
        ))
    }
}

/// The machine key as a rustls signing key: every signature is made by the
/// key's backend (C21). A failure aborts the handshake and names the
/// backend's error, never the key.
#[derive(Clone)]
pub struct MachineKey(pub Arc<dyn MachineIdentity>);

impl fmt::Debug for MachineKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MachineKey")
    }
}

impl SigningKey for MachineKey {
    fn choose_scheme(&self, offered: &[SignatureScheme]) -> Option<Box<dyn Signer>> {
        offered
            .contains(&SCHEME)
            .then(|| Box::new(self.clone()) as Box<dyn Signer>)
    }

    fn public_key(&self) -> Option<rustls::pki_types::SubjectPublicKeyInfoDer<'_>> {
        Some(self.0.public_key_spki().into())
    }

    fn algorithm(&self) -> SignatureAlgorithm {
        SignatureAlgorithm::ECDSA
    }
}

impl Signer for MachineKey {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, Error> {
        // A Secure Enclave or TPM signature can take tens of milliseconds:
        // on a multi-threaded runtime it runs off the worker (review #3).
        let sign = || self.0.sign(message);
        let signed = match tokio::runtime::Handle::try_current() {
            Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
                tokio::task::block_in_place(sign)
            }
            _ => sign(),
        };
        signed.map_err(|error| {
            tracing::warn!(%error, "the machine key could not sign a mesh handshake");
            Error::General(format!("machine key: {error}"))
        })
    }

    fn scheme(&self) -> SignatureScheme {
        SCHEME
    }
}

/// Answers only this member's own name.
#[derive(Debug)]
struct OwnName {
    name: String,
    key: Arc<CertifiedKey>,
}

impl ResolvesServerCert for OwnName {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        (hello.server_name() == Some(self.name.as_str())).then(|| self.key.clone())
    }
}

#[derive(Debug)]
struct OwnCert(Arc<CertifiedKey>);

impl ResolvesClientCert for OwnCert {
    fn resolve(&self, _hints: &[&[u8]], schemes: &[SignatureScheme]) -> Option<Arc<CertifiedKey>> {
        schemes.contains(&SCHEME).then(|| self.0.clone())
    }

    fn has_certs(&self) -> bool {
        true
    }
}

/// The ring provider narrowed to the mesh profile: TLS 1.3 suites and the
/// X25519 and secp256r1 key exchanges. (ring has no post-quantum hybrid,
/// which is what its provider's deprecation notes; the key exchanges are
/// named here anyway.)
#[allow(deprecated)]
pub(crate) fn provider() -> Arc<CryptoProvider> {
    use rustls::crypto::ring as r;
    Arc::new(CryptoProvider {
        cipher_suites: vec![
            r::cipher_suite::TLS13_AES_128_GCM_SHA256,
            r::cipher_suite::TLS13_AES_256_GCM_SHA384,
            r::cipher_suite::TLS13_CHACHA20_POLY1305_SHA256,
        ],
        kx_groups: vec![r::kx_group::X25519, r::kx_group::SECP256R1],
        ..r::default_provider()
    })
}

/// Key logging (`PU_MESH_KEYLOG=1`) exists only in debug builds (Rev 2.5
/// A7); a release build ignores the variable and says so once.
fn key_log() -> Option<Arc<dyn rustls::KeyLog>> {
    let asked = std::env::var_os("PU_MESH_KEYLOG").is_some_and(|v| v == "1");
    #[cfg(debug_assertions)]
    if asked {
        return Some(Arc::new(rustls::KeyLogFile::new()));
    }
    #[cfg(not(debug_assertions))]
    if asked {
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| tracing::warn!("PU_MESH_KEYLOG is ignored in a release build"));
    }
    None
}

/// The system clock, which every session's certificate checks read.
pub fn system_clock() -> Arc<dyn TimeProvider> {
    Arc::new(DefaultTimeProvider)
}

/// The listener's TLS configuration (C21), checking certificates at
/// `clock`'s time.
pub fn server_config(
    trust: &Trust,
    me: &Credentials,
    clock: Arc<dyn TimeProvider>,
) -> Result<rustls::ServerConfig, Error> {
    let mut config = rustls::ServerConfig::builder_with_details(provider(), clock)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(Arc::new(ClientVerifier {
            trust: trust.clone(),
            kind: pu_core::mesh::root::MemberKind::Computer,
        }))
        .with_cert_resolver(Arc::new(OwnName {
            name: super::server_name(&me.member_id),
            key: me.certified_key(),
        }));
    // `pu-hub/2` is accepted here and refused after the handshake by a
    // computer that isn't the hub (C35): the refusal is audited as
    // NOT_THE_HUB and the connection closed; the linking member sees the
    // link fail and keeps retrying.
    // v0.17's are accepted only to say this one is newer.
    config.alpn_protocols = [
        super::ALPN_PEER,
        super::ALPN_HUB,
        super::outdated::PEER,
        super::outdated::HUB,
    ]
    .map(<[u8]>::to_vec)
    .to_vec();
    config.send_tls13_tickets = 0;
    config.session_storage = Arc::new(NoServerSessionStorage {});
    config.max_early_data_size = 0;
    config.enable_secret_extraction = false;
    if let Some(log) = key_log() {
        config.key_log = log;
    }
    Ok(config)
}

/// A device's TLS configuration (C45, C1): as the listener's, for a device
/// certificate only (ruling 21), offering `pu-device/3`, and v0.17's
/// `pu-device/1` only to refuse it.
pub fn device_config(
    trust: &Trust,
    me: &Credentials,
    clock: Arc<dyn TimeProvider>,
) -> Result<rustls::ServerConfig, Error> {
    let mut config = rustls::ServerConfig::builder_with_details(provider(), clock)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(Arc::new(ClientVerifier {
            trust: trust.clone(),
            kind: pu_core::mesh::root::MemberKind::Device,
        }))
        .with_cert_resolver(Arc::new(OwnName {
            name: super::server_name(&me.member_id),
            key: me.certified_key(),
        }));
    config.alpn_protocols = vec![
        super::ALPN_DEVICE.to_vec(),
        super::outdated::DEVICE.to_vec(),
    ];
    config.send_tls13_tickets = 0;
    config.session_storage = Arc::new(NoServerSessionStorage {});
    config.max_early_data_size = 0;
    // B2 (ruling 20) signs the TLS exporter: the device config alone may
    // export keying material, never a secret.
    config.enable_secret_extraction = false;
    if let Some(log) = key_log() {
        config.key_log = log;
    }
    Ok(config)
}

/// `pu-enroll/1`'s TLS configuration (C46, Rev 2.8 ruling 4): TLS 1.3,
/// server-authenticated only (a device has no certificate yet), answering
/// only this member's name with its certificate *and the root*, so the
/// device can check the root against its invite's `root_sha256` and the
/// member against the invite's `computer`.
pub fn enrol_config(
    trust: &Trust,
    me: &Credentials,
    clock: Arc<dyn TimeProvider>,
) -> Result<rustls::ServerConfig, Error> {
    let chain = Arc::new(CertifiedKey::new(
        vec![
            CertificateDer::from(me.cert_der.clone()),
            CertificateDer::from(trust.root_der.clone()),
        ],
        Arc::new(MachineKey(me.key.clone())),
    ));
    let mut config = rustls::ServerConfig::builder_with_details(provider(), clock)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(OwnName {
            name: super::server_name(&me.member_id),
            key: chain,
        }));
    config.alpn_protocols = vec![super::enroll::ALPN_ENROL.to_vec()];
    config.send_tls13_tickets = 0;
    config.session_storage = Arc::new(NoServerSessionStorage {});
    config.max_early_data_size = 0;
    config.enable_secret_extraction = false;
    if let Some(log) = key_log() {
        config.key_log = log;
    }
    Ok(config)
}

/// A dialler's TLS configuration for `expected` (C21).
pub fn client_config(
    trust: &Trust,
    me: &Credentials,
    expected: &str,
    clock: Arc<dyn TimeProvider>,
) -> Result<rustls::ClientConfig, Error> {
    client_config_for(trust, me, expected, clock, super::ALPN_PEER)
}

/// [`client_config`] offering `alpn` only (`pu-hub/2` for a link, C35).
pub fn client_config_for(
    trust: &Trust,
    me: &Credentials,
    expected: &str,
    clock: Arc<dyn TimeProvider>,
    alpn: &[u8],
) -> Result<rustls::ClientConfig, Error> {
    let mut config = rustls::ClientConfig::builder_with_details(provider(), clock)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(ServerVerifier {
            trust: trust.clone(),
            expected: expected.to_string(),
        }))
        .with_client_cert_resolver(Arc::new(OwnCert(me.certified_key())));
    config.alpn_protocols = vec![alpn.to_vec()];
    config.resumption = Resumption::disabled();
    config.enable_early_data = false;
    config.enable_secret_extraction = false;
    if let Some(log) = key_log() {
        config.key_log = log;
    }
    Ok(config)
}

// ---- The listener (C21, C22 accept order, C25 limits) ----

/// The mesh port when nothing is configured (C21 Rev 2.5 ruling 1).
pub const DEFAULT_PORT: u16 = 47950;

/// The ingress limits (C25 Rev 2.5; starting values MESH-ACCEPT confirms).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// From accept to the TLS `Finished` (5 s).
    pub handshake: Duration,
    /// For the peer hello after TLS (5 s).
    pub hello: Duration,
    /// Inbound sessions in all (64).
    pub sessions: usize,
    /// Inbound sessions per member (4).
    pub member_sessions: usize,
    /// New sessions per minute per source address, then per member (20).
    pub new_per_minute: usize,
    /// An inbound session with nothing received for this long ends (60 s).
    pub idle: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            handshake: Duration::from_secs(5),
            hello: Duration::from_secs(5),
            sessions: 64,
            member_sessions: 4,
            new_per_minute: 20,
            idle: Duration::from_secs(60),
        }
    }
}

impl Limits {
    /// `settings` over the defaults; an unset or zero value keeps the default.
    pub fn from_settings(settings: &pu_core::config::MeshLimits) -> Self {
        let defaults = Self::default();
        let count = |value: Option<u32>, default: usize| {
            value.filter(|&n| n > 0).map_or(default, |n| n as usize)
        };
        Self {
            sessions: count(settings.sessions, defaults.sessions),
            member_sessions: count(settings.member_sessions, defaults.member_sessions),
            new_per_minute: count(settings.new_sessions_per_minute, defaults.new_per_minute),
            ..defaults
        }
    }
}

/// How the listener runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListenConfig {
    /// `meshPort`, [`DEFAULT_PORT`] unless set; 0 is an ephemeral port.
    pub port: u16,
    /// `PU_MESH_HOSTS`: exactly these addresses. Unset: every private IPv4
    /// and tailnet address of this computer's interfaces.
    pub hosts: Option<Vec<IpAddr>>,
    pub limits: Limits,
    /// How often interfaces are read again and rebound (10 s).
    pub rescan: Duration,
}

impl ListenConfig {
    /// From the daemon config and the environment. `Ok(None)` when
    /// `PU_MESH_LISTEN=off`; an error names a `PU_MESH_HOSTS` entry the
    /// address rule refuses (A1).
    pub fn configured() -> Result<Option<Self>, String> {
        if std::env::var("PU_MESH_LISTEN").is_ok_and(|v| v.trim() == "off") {
            return Ok(None);
        }
        let settings = pu_core::config::load_global_agent_settings().unwrap_or_else(|error| {
            tracing::warn!(%error, "could not read the mesh settings; using the defaults");
            Default::default()
        });
        let hosts = match std::env::var("PU_MESH_HOSTS") {
            Ok(text) if !text.trim().is_empty() => Some(parse_hosts(&text)?),
            _ => None,
        };
        Ok(Some(Self {
            port: settings.mesh_port.unwrap_or(DEFAULT_PORT),
            hosts,
            limits: Limits::from_settings(&settings.mesh_limits),
            rescan: Duration::from_secs(10),
        }))
    }
}

/// `PU_MESH_HOSTS` (comma-separated IP addresses). It narrows the
/// listener to these addresses and never widens the LANP address rule: a
/// public, link-local, wildcard or named host is refused (A1).
pub fn parse_hosts(text: &str) -> Result<Vec<IpAddr>, String> {
    let mut hosts = Vec::new();
    for entry in text.split(',').map(str::trim).filter(|e| !e.is_empty()) {
        let ip: IpAddr = entry.parse().map_err(|_| {
            format!("PU_MESH_HOSTS: {entry:?} is not an IP address (the mesh listener binds addresses, never names)")
        })?;
        if !bindable(ip) {
            return Err(format!(
                "PU_MESH_HOSTS: {ip} is outside the LANP address rule (loopback, RFC 1918, fc00::/7 or the tailnet); public, link-local and wildcard addresses are refused"
            ));
        }
        if !hosts.contains(&ip) {
            hosts.push(ip);
        }
    }
    Ok(hosts)
}

/// The local sockets a hub binds for `hubAddresses` (`host:port`): each
/// address's IPs that are on this computer's interfaces, of any class (a
/// hub may be public, ruling 2), never a wildcard. A name or an IP that
/// isn't local (a router forwarding to this computer) binds nothing here.
pub async fn hub_sockets(
    addresses: &[String],
    remembered: &mut HashMap<String, Vec<SocketAddr>>,
) -> Vec<SocketAddr> {
    let local: Vec<IpAddr> = if_addrs::get_if_addrs()
        .map(|interfaces| interfaces.into_iter().map(|i| i.ip()).collect())
        .unwrap_or_default();
    remembered.retain(|address, _| addresses.contains(address));
    let mut sockets = Vec::new();
    for address in addresses {
        // A slow or failed lookup keeps what this name resolved to last, so
        // a DNS hiccup never unbinds a working hub socket (P4 gate).
        let found = match tokio::time::timeout(
            super::link::LOOKUP_DEADLINE,
            tokio::net::lookup_host(address.as_str()),
        )
        .await
        {
            Ok(Ok(found)) => {
                let found: Vec<SocketAddr> = found.collect();
                remembered.insert(address.clone(), found.clone());
                found
            }
            _ => remembered.get(address).cloned().unwrap_or_default(),
        };
        for socket in found {
            if !socket.ip().is_unspecified()
                && local.contains(&socket.ip())
                && !sockets.contains(&socket)
            {
                sockets.push(socket);
            }
        }
    }
    sockets
}

/// This computer's addresses the listener binds by default: private IPv4
/// and the tailnet (C21 P2).
pub fn interface_addresses() -> Vec<IpAddr> {
    let Ok(interfaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut addresses: Vec<IpAddr> = interfaces
        .into_iter()
        .map(|interface| interface.ip())
        .filter(|&ip| default_bindable(ip))
        .collect();
    addresses.sort();
    addresses.dedup();
    addresses
}

fn default_bindable(ip: IpAddr) -> bool {
    match ip_class(ip) {
        Some(HostClass::Tailnet) => true,
        Some(HostClass::Private) => ip.is_ipv4(),
        _ => false,
    }
}

/// At most `per_minute` events per key in any sliding minute.
pub(crate) struct RateLimit {
    per_minute: usize,
    seen: std::sync::Mutex<HashMap<String, VecDeque<Instant>>>,
}

impl RateLimit {
    pub(crate) fn new(per_minute: usize) -> Self {
        Self {
            per_minute,
            seen: Default::default(),
        }
    }

    pub(crate) fn allow(&self, key: &str) -> bool {
        let now = Instant::now();
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        // Forget keys whose minute has passed, so a scan can't grow this.
        if seen.len() > 4096 {
            seen.retain(|_, times| times.back().is_some_and(|t| now - *t < MINUTE));
        }
        let times = seen.entry(key.to_string()).or_default();
        while times.front().is_some_and(|t| now - *t >= MINUTE) {
            times.pop_front();
        }
        if times.len() >= self.per_minute {
            return false;
        }
        times.push_back(now);
        true
    }
}

const MINUTE: Duration = Duration::from_secs(60);

/// The running listener: one accept loop per bound address, rebound as
/// interfaces change. Dropping it stops listening.
pub struct Listener {
    listening: Arc<std::sync::Mutex<Vec<SocketAddr>>>,
    task: tokio::task::JoinHandle<()>,
    advertising: Option<Advertising>,
    shared: Arc<Accepting>,
}

/// What the listener advertises over DNS-SD (C23): its member ID and mesh
/// hash, on the private-network addresses it is bound to.
#[derive(Clone)]
pub struct Advertising {
    pub discovery: Arc<super::discovery::Discovery>,
    pub member_id: String,
    pub mesh_hash: String,
}

impl Advertising {
    fn update(&self, bound: &[SocketAddr]) {
        self.discovery
            .advertise(advert_for(&self.member_id, &self.mesh_hash, bound));
    }
}

/// The advertisement for the listeners `bound`: their private-network
/// addresses, each with its own listener's port (with `meshPort: 0` each
/// has its own).
pub(crate) fn advert_for(
    member_id: &str,
    mesh_hash: &str,
    bound: &[SocketAddr],
) -> Option<super::discovery::Advert> {
    let addresses: Vec<SocketAddr> = bound
        .iter()
        .copied()
        .filter(|address| ip_class(address.ip()) == Some(HostClass::Private))
        .collect();
    (!addresses.is_empty()).then(|| super::discovery::Advert {
        member_id: member_id.to_string(),
        mesh_hash: mesh_hash.to_string(),
        addresses,
    })
}

impl Listener {
    /// Start listening for `engine`'s mesh, advertising over DNS-SD when
    /// `advertising` is given. The caller checks membership.
    pub fn start(
        engine: Arc<crate::engine::Engine>,
        config: ListenConfig,
        advertising: Option<Advertising>,
    ) -> Self {
        let listening = Arc::new(std::sync::Mutex::new(Vec::new()));
        let shared = Arc::new(Accepting {
            engine,
            limits: config.limits,
            per_ip: RateLimit::new(config.limits.new_per_minute),
            per_member: RateLimit::new(config.limits.new_per_minute),
            refusal_lines: RateLimit::new(1),
            handshakes: Arc::new(tokio::sync::Semaphore::new(config.limits.sessions.max(1))),
        });
        let task = tokio::spawn(rebind_loop(
            shared.clone(),
            config,
            listening.clone(),
            advertising.clone(),
        ));
        Self {
            listening,
            task,
            advertising,
            shared,
        }
    }

    /// This listener's admission state, for a session that arrives by
    /// dial-back (C34): it counts under the same C25 caps (ruling 7).
    pub(crate) fn accepting(&self) -> Arc<Accepting> {
        self.shared.clone()
    }

    /// The addresses being listened on now.
    pub fn listening(&self) -> Vec<SocketAddr> {
        self.listening
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Wait until at least one address is bound (tests).
    pub async fn bound(&self) -> Vec<SocketAddr> {
        loop {
            let listening = self.listening();
            if !listening.is_empty() {
                return listening;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.task.abort();
        if let Some(advertising) = &self.advertising {
            advertising.discovery.advertise(None);
        }
    }
}

/// Aborts its accept loop when dropped.
struct Bound {
    address: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Bound {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn rebind_loop(
    shared: Arc<Accepting>,
    config: ListenConfig,
    listening: Arc<std::sync::Mutex<Vec<SocketAddr>>>,
    advertising: Option<Advertising>,
) {
    let mut bound: HashMap<SocketAddr, Bound> = HashMap::new();
    let mut failures = BindFailures::default();
    let mut ignored_hub_addresses = false;
    let mut remembered = HashMap::new();
    let mut changes = shared.engine.mesh_changes();
    let mut first = true;
    loop {
        if !first {
            // The next rescan, or at once on a mesh change: a hub turned off
            // stops serving its public face without waiting (P4 gate).
            tokio::select! {
                () = tokio::time::sleep(config.rescan) => {}
                _ = changes.changed() => {}
            }
        }
        first = false;
        let ips = config.hosts.clone().unwrap_or_else(interface_addresses);
        let mut wanted: Vec<SocketAddr> = ips
            .iter()
            .map(|&ip| SocketAddr::new(ip, config.port))
            .collect();
        let lan = wanted.clone();
        // The hub's own front door (C33 Rev 2.7 ruling 2): only the computer
        // the policy names binds `hubAddresses` and the signed hub
        // addresses, which may be public. Its front-door limits are the same
        // accept loop's, before TLS.
        let configured = crate::engine::configured_hub_addresses();
        if shared.engine.is_mesh_hub() {
            let mut names = configured.clone();
            if let Some(policy) = shared.engine.mesh_policy() {
                for address in &policy.hub_addresses {
                    if !names.contains(address) {
                        names.push(address.clone());
                    }
                }
            }
            for address in hub_sockets(&names, &mut remembered).await {
                if !wanted.contains(&address) {
                    wanted.push(address);
                }
            }
            ignored_hub_addresses = false;
        } else if !configured.is_empty() && !ignored_hub_addresses {
            tracing::info!(
                "hubAddresses is set, but the mesh policy doesn't name this machine the hub: ignored"
            );
            ignored_hub_addresses = true;
        }
        bound.retain(|address, _| wanted.contains(address));
        failures.keep(&wanted.iter().map(SocketAddr::ip).collect::<Vec<_>>());
        for wanted_address in wanted {
            if bound.contains_key(&wanted_address) {
                continue;
            }
            let ip = wanted_address.ip();
            match tokio::net::TcpListener::bind(wanted_address).await {
                Ok(listener) => {
                    let address = listener.local_addr().unwrap_or(wanted_address);
                    tracing::info!(%address, "mesh listener bound");
                    failures.bound(ip);
                    let hub_face = !lan.contains(&wanted_address);
                    let task = tokio::spawn(accept_loop(listener, shared.clone(), hub_face));
                    bound.insert(wanted_address, Bound { address, task });
                }
                // Loud once per address and kind of failure, then quiet
                // until it changes (every rescan retries).
                Err(error) if !failures.failed(ip, error.kind()) => {
                    tracing::debug!(%ip, %error, "the mesh listener still cannot bind")
                }
                Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => tracing::error!(
                    %ip,
                    port = wanted_address.port(),
                    "the mesh port is in use; set meshPort in the daemon config to another port"
                ),
                Err(error) => {
                    tracing::warn!(%ip, %error, "could not bind the mesh listener; retrying")
                }
            }
        }
        let mut addresses: Vec<SocketAddr> = bound.values().map(|b| b.address).collect();
        addresses.sort();
        let changed = {
            let mut current = listening.lock().unwrap_or_else(|e| e.into_inner());
            let changed = *current != addresses;
            *current = addresses.clone();
            changed
        };
        if changed && let Some(advertising) = &advertising {
            advertising.update(&addresses);
        }
    }
}

/// The last bind failure per address, so each is logged loudly once.
#[derive(Default)]
pub(crate) struct BindFailures(HashMap<IpAddr, std::io::ErrorKind>);

impl BindFailures {
    /// Record a failure: `true` when it is new for `ip` (or of another
    /// kind than the last), so it is worth logging loudly.
    pub(crate) fn failed(&mut self, ip: IpAddr, kind: std::io::ErrorKind) -> bool {
        self.0.insert(ip, kind) != Some(kind)
    }

    /// `ip` is bound: its next failure is new again.
    pub(crate) fn bound(&mut self, ip: IpAddr) {
        self.0.remove(&ip);
    }

    /// Forget addresses no longer wanted.
    pub(crate) fn keep(&mut self, wanted: &[IpAddr]) {
        self.0.retain(|ip, _| wanted.contains(ip));
    }
}

pub(crate) struct Accepting {
    engine: Arc<crate::engine::Engine>,
    limits: Limits,
    per_ip: RateLimit,
    pub(super) per_member: RateLimit,
    /// Refusals before a session are audited at most once a minute per
    /// source and reason (A3).
    refusal_lines: RateLimit,
    /// Connections between accept and admission, at most the global
    /// session cap: unauthenticated handshakes are bounded too (review #3).
    pub(super) handshakes: Arc<tokio::sync::Semaphore>,
}

impl Accepting {
    /// Audit a refusal of `address` as `reason`, at most once a minute for
    /// the two together: one kind of refusal never hides another from the
    /// same source, such as a failed handshake hiding a flood shed as
    /// `PEER_BUSY`.
    fn refused_before_tls(&self, address: SocketAddr, reason: &'static str) {
        self.audit_refusal(address, reason, None);
    }

    /// [`Self::refused_before_tls`] with what went wrong. `detail` is on the
    /// line but doesn't count toward the limit: a peer can influence it, so
    /// it must not buy the peer more lines.
    fn refused_with_detail(
        &self,
        address: SocketAddr,
        reason: &'static str,
        detail: impl std::fmt::Display,
    ) {
        self.audit_refusal(address, reason, Some(&detail));
    }

    fn audit_refusal(
        &self,
        address: SocketAddr,
        reason: &'static str,
        detail: Option<&dyn std::fmt::Display>,
    ) {
        if !self
            .refusal_lines
            .allow(&format!("{} {reason}", address.ip()))
        {
            return;
        }
        let outcome = match detail {
            Some(detail) => format!("{reason}:{detail}"),
            None => reason.to_string(),
        };
        self.engine.mesh_audit(format!(
            "session=- event=refuse peer=- address={address} alpn=- outcome={}",
            pu_core::audit::field(&outcome)
        ));
    }
}

/// The key a source is rate-limited by: its address, or on the hub's
/// public face its IPv6 /64, which one host can fill (P4 gate, ruling c).
pub(crate) fn rate_key(ip: IpAddr, hub_face: bool) -> String {
    match ip {
        IpAddr::V6(v6) if hub_face => {
            let s = v6.segments();
            format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
        }
        ip => ip.to_string(),
    }
}

async fn accept_loop(listener: tokio::net::TcpListener, shared: Arc<Accepting>, hub_face: bool) {
    loop {
        let (tcp, address) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                tracing::warn!(%error, "mesh accept failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        // C22 step 1, and the source rate (C25): closed with nothing sent.
        if shared.engine.mesh_sessions().inbound() >= shared.limits.sessions {
            shared.refused_before_tls(address, "error:PEER_BUSY:sessions");
            continue;
        }
        if !shared.per_ip.allow(&rate_key(address.ip(), hub_face)) {
            shared.refused_before_tls(address, "error:PEER_BUSY:rate");
            continue;
        }
        let Ok(handshake) = shared.handshakes.clone().try_acquire_owned() else {
            shared.refused_before_tls(address, "error:PEER_BUSY:handshakes");
            continue;
        };
        tokio::spawn(front_door(
            tcp,
            address,
            shared.clone(),
            handshake,
            hub_face,
        ));
    }
}

/// Where an inbound session's bytes came from.
#[derive(Debug, Clone)]
pub(crate) enum Origin {
    /// A TCP connection from the peer.
    Direct,
    /// Spliced by the hub `hub` for a client at `source` (C34). C25 counts
    /// it by `source`, never the hub's address (ruling 7).
    Hub { hub: String },
}

/// How long the front door waits for a connection's first message (C34).
pub(crate) const FRONT_DOOR_DEADLINE: Duration = Duration::from_secs(5);

/// The front door (C33, C34): read the first message, then hand the
/// connection to this computer's edge (its own name), to the hub's
/// splice (another member's name, on the hub), or to the hub's dial-back
/// matching (`PUSPLICE`). Anything else closes with nothing sent.
async fn front_door(
    mut tcp: tokio::net::TcpStream,
    address: SocketAddr,
    shared: Arc<Accepting>,
    handshake: tokio::sync::OwnedSemaphorePermit,
    hub_face: bool,
) {
    let _ = tcp.set_nodelay(true);
    let mut first = [0u8; 1];
    match tokio::time::timeout(FRONT_DOOR_DEADLINE, tcp.peek(&mut first)).await {
        Ok(Ok(1)) => {}
        _ => return,
    }
    if first[0] == super::hub::splice::PREAMBLE[0] {
        // The front-door slot is held until the preamble is matched (ruling
        // c), so unfinished preambles count against the pending reads.
        if shared.engine.is_mesh_hub() {
            super::hub::splice::accept_dial_back(shared.engine.clone(), tcp, address, handshake)
                .await;
        }
        return;
    }
    let (hello, read) = match super::hub::hello::read(&mut tcp, FRONT_DOOR_DEADLINE).await {
        Ok(read) => read,
        Err(refused) => {
            shared.refused_with_detail(address, "error:hello", format_args!("{refused:?}"));
            return;
        }
    };
    let Ok(identity) = shared.engine.mesh_identity() else {
        return;
    };
    let own = super::server_name(&identity.me.member_id);
    match hello.server_name {
        // Another member's name, at the hub: a session to splice (C34).
        Some(name) if name != own && shared.engine.is_mesh_hub() => {
            // C48's enrolment rate runs on the hub's public face too, by
            // the ALPN in the ClientHello, before any splice (ruling 4):
            // every ClientHello offering `pu-enroll/1`, a redial naming its
            // hint included (ruling 32).
            if hello
                .alpn
                .iter()
                .any(|alpn| alpn == super::enroll::ALPN_ENROL)
                && !shared
                    .engine
                    .mesh_enrolment()
                    .allow_source(&rate_key(address.ip(), hub_face))
            {
                shared.refused_before_tls(address, "error:PEER_BUSY:enrol");
                return;
            }
            drop(handshake);
            super::hub::splice::splice_client(
                shared.engine.clone(),
                tcp,
                read,
                address,
                &rate_key(address.ip(), hub_face),
                &name,
            )
            .await;
        }
        // This computer's own edge. A name that isn't its own, at a
        // computer that isn't the hub, still meets TLS, which answers
        // `access_denied` as P2 does (C21 Rev 2.5.2: PEER_IDENTITY).
        Some(_) => {
            serve_tls(
                super::prefixed::Prefixed::new(read, tcp),
                address,
                Origin::Direct,
                shared,
                handshake,
            )
            .await
        }
        None => shared.refused_before_tls(address, "error:server_name"),
    }
}

/// A session the hub spliced: this computer connected back to the hub
/// over `tcp` and now answers the client's handshake as a server (C34),
/// admitted under the same C25 caps as a direct one (ruling 7).
pub(crate) async fn serve_spliced(
    tcp: tokio::net::TcpStream,
    source: SocketAddr,
    hub: String,
    shared: Arc<Accepting>,
    handshake: tokio::sync::OwnedSemaphorePermit,
) {
    let _ = tcp.set_nodelay(true);
    serve_tls(tcp, source, Origin::Hub { hub }, shared, handshake).await;
}

impl Accepting {
    /// Admission state with `limits` and no listener: a member with its
    /// listener off still answers dial-backs (C34; it is reached only
    /// through the hub).
    pub(crate) fn new(engine: Arc<crate::engine::Engine>, limits: Limits) -> Arc<Self> {
        Arc::new(Self {
            engine,
            limits,
            per_ip: RateLimit::new(limits.new_per_minute),
            per_member: RateLimit::new(limits.new_per_minute),
            refusal_lines: RateLimit::new(1),
            handshakes: Arc::new(tokio::sync::Semaphore::new(limits.sessions.max(1))),
        })
    }

    /// C22 step 1 and C25's source rate for a dial-back from `source`
    /// (ruling 7): a handshake slot, or `PEER_BUSY` with nothing dialled.
    pub(crate) fn admit_dial_back(
        &self,
        source: SocketAddr,
    ) -> Result<tokio::sync::OwnedSemaphorePermit, &'static str> {
        if self.engine.mesh_sessions().inbound() >= self.limits.sessions {
            return Err("sessions");
        }
        if !self.per_ip.allow(&source.ip().to_string()) {
            return Err("rate");
        }
        self.handshakes
            .clone()
            .try_acquire_owned()
            .map_err(|_| "handshakes")
    }
}

/// C22 steps 2–6 for one connection.
async fn serve_tls<S>(
    tcp: S,
    address: SocketAddr,
    origin: Origin,
    shared: Arc<Accepting>,
    handshake: tokio::sync::OwnedSemaphorePermit,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let engine = &shared.engine;
    // Snapshot the global close generation before reading the mesh identity,
    // so a leave + rejoin during the TLS handshake cannot register under the
    // new mesh.
    let pre_handshake = engine.mesh_sessions().ticket("");
    // Read once and kept until the mesh state changes (review #3).
    let Ok(crate::mesh::EdgeState {
        identity,
        server: config,
        enrol,
        device,
        ..
    }) = engine.mesh_edge_state()
    else {
        return;
    };
    // The client's first message picks the configuration: `pu-enroll/1`
    // alone while an invite is live, or followed by `pu-redial/<hint>`
    // naming a join held here (its redial, rulings 22 and 32), is
    // enrolment (C46); anything else is a member session, whose
    // configuration refuses an ALPN it doesn't offer with
    // `no_application_protocol` (C21, ruling 21).
    let deadline = tokio::time::Instant::now() + shared.limits.handshake;
    let start = tokio_rustls::LazyConfigAcceptor::new(rustls::server::Acceptor::default(), tcp);
    let start = match tokio::time::timeout_at(deadline, start).await {
        Ok(Ok(start)) => start,
        Ok(Err(error)) => {
            shared.refused_with_detail(address, "error:handshake", error);
            return;
        }
        Err(_) => {
            shared.refused_before_tls(address, "error:handshake_deadline");
            return;
        }
    };
    let enrolling = {
        let hello = start.client_hello();
        let offered: Vec<&[u8]> = hello.alpn().map(Iterator::collect).unwrap_or_default();
        match offered.as_slice() {
            [enrol] if *enrol == super::enroll::ALPN_ENROL => Some(None),
            [enrol, redial] if *enrol == super::enroll::ALPN_ENROL => {
                pu_core::mesh::invite::redial_hint_of_alpn(redial)
                    .map(|hint| Some(hint.to_string()))
            }
            _ => None,
        }
        .filter(|hint| {
            engine
                .mesh_enrolment()
                .offered(super::unix_now(), hint.as_deref())
        })
    };
    if let Some(hint) = enrolling {
        // C48 before the handshake: the sessions in flight and the
        // source's rate.
        let Some(slot) = engine.mesh_enrolment().admit(&rate_key(
            address.ip(),
            matches!(origin, Origin::Hub { .. }),
        )) else {
            shared.refused_before_tls(address, "error:PEER_BUSY:enrol");
            return;
        };
        let tls = match tokio::time::timeout_at(deadline, start.into_stream(enrol)).await {
            Ok(Ok(tls)) => tls,
            _ => {
                shared.refused_before_tls(address, "error:handshake:enrol");
                return;
            }
        };
        drop(handshake);
        let via_hub = match origin {
            Origin::Hub { hub } => Some(hub),
            Origin::Direct => None,
        };
        super::enroll::serve(engine.clone(), tls, address, via_hub, Some(slot), hint).await;
        return;
    }
    // `pu-device/3` alone (C1) takes the device configuration, whose
    // verifier takes only a device certificate (ruling 21). Anything else gets the member
    // configuration, which answers `no_application_protocol` for an ALPN it
    // doesn't offer.
    let config = {
        let hello = start.client_hello();
        let offered: Vec<&[u8]> = hello.alpn().map(Iterator::collect).unwrap_or_default();
        if offered == [super::ALPN_DEVICE] || offered == [super::outdated::DEVICE] {
            device
        } else {
            config
        }
    };
    // Steps 2 and 3: the handshake, with the chain and binding checked by
    // the verifier, within the deadline.
    let mut tls = match tokio::time::timeout_at(deadline, start.into_stream(config)).await {
        Ok(Ok(tls)) => tls,
        Ok(Err(error)) => {
            shared.refused_with_detail(address, "error:handshake", error);
            return;
        }
        Err(_) => {
            shared.refused_before_tls(address, "error:handshake_deadline");
            return;
        }
    };
    let cert = match super::verify::peer_member(
        &identity.trust,
        tls.get_ref().1.peer_certificates(),
        super::unix_now(),
    ) {
        Ok(cert) => cert,
        Err(error) => {
            shared.refused_with_detail(address, "error:certificate", error);
            return;
        }
    };
    let member = cert.member_id.clone();
    let alpn = tls.get_ref().1.alpn_protocol().map_or_else(
        || "-".to_string(),
        |alpn| String::from_utf8_lossy(alpn).into_owned(),
    );
    let via = match &origin {
        Origin::Direct => String::new(),
        Origin::Hub { hub } => format!(" via_hub={}", pu_core::audit::field(hub)),
    };
    let audit = |session: &str, outcome: &str| {
        engine.mesh_audit(format!(
            "session={} event=open peer={} address={} alpn={} outcome={}{via}",
            pu_core::audit::field(session),
            pu_core::audit::field(&member),
            pu_core::audit::field(&address.to_string()),
            pu_core::audit::field(&alpn),
            pu_core::audit::field(outcome)
        ));
    };
    if tls.get_ref().1.alpn_protocol() == Some(super::outdated::DEVICE) {
        audit("-", "error:PEER_VERSION");
        super::outdated::refuse_device(&mut tls).await;
        return;
    }
    if tls.get_ref().1.alpn_protocol() == Some(super::ALPN_DEVICE) {
        // Ruling 34: what a B2 device's proof signs, this session's alone.
        let Ok(exporter) = tls.get_ref().1.export_keying_material(
            [0u8; 32],
            super::device::PROOF_LABEL,
            Some(&[]),
        ) else {
            audit("-", "error:exporter");
            return;
        };
        serve_device(
            &shared,
            tls,
            exporter,
            cert,
            address,
            origin,
            handshake,
            pre_handshake,
            audit,
        )
        .await;
        return;
    }
    // C21: nothing falls back to a default protocol, and `pu-peer/2` is
    // between computers (a device speaks `pu-device/3`, above).
    let (link, outdated) = match tls.get_ref().1.alpn_protocol() {
        Some(alpn) if alpn == super::ALPN_PEER => (false, false),
        Some(alpn) if alpn == super::ALPN_HUB => (true, false),
        Some(alpn) if alpn == super::outdated::PEER => (false, true),
        Some(alpn) if alpn == super::outdated::HUB => (true, true),
        _ => {
            audit("-", "error:alpn");
            return;
        }
    };
    if cert.kind != pu_core::mesh::root::MemberKind::Computer {
        audit("-", "error:not_a_computer");
        return;
    }
    // Step 4: the policy in force. A revocation or leave landing after this
    // check still wins at the registration (review #4); use the pre-handshake
    // global close generation so a leave+rejoin mid-handshake also loses.
    let ticket = engine
        .mesh_sessions()
        .ticket(&member)
        .with_all(pre_handshake);
    match engine.admit_peer(&cert) {
        Ok(()) => {}
        Err(refusal) => {
            let code = match *refusal {
                pu_core::protocol::Response::Error { code, .. } => code,
                _ => "refused".into(),
            };
            audit("-", &format!("error:{code}"));
            use crate::engine_state::codes;
            // A machine of this mesh still gets no session and no policy, but
            // it is told why: the policy that added it may not be here yet,
            // or the one that removed it not there.
            let closing = match code.as_str() {
                codes::PEER_IDENTITY => {
                    let name = engine
                        .mesh_policy()
                        .and_then(|policy| {
                            policy
                                .member(&identity.me.member_id)
                                .map(|m| m.name.clone())
                        })
                        .unwrap_or_else(|| "The other machine".into());
                    Some(super::peer::Closing {
                        code: codes::NOT_IN_ROSTER.into(),
                        message: Some(format!(
                            "{name} doesn't know this machine yet. It will once it gets the mesh policy that added this machine."
                        )),
                    })
                }
                codes::REVOKED => Some(super::peer::Closing::new(codes::REVOKED)),
                _ => None,
            };
            if let Some(closing) = closing
                && !link
                && cert.mesh_id == identity.trust.mesh_id
            {
                let budget = engine.mesh_budget().member(&member);
                super::peer::turn_away(tls, budget, closing, shared.limits.hello).await;
            }
            return;
        }
    };
    if outdated {
        audit("-", "error:PEER_VERSION");
        if link {
            let hello = super::link::Control::hello(&identity);
            super::outdated::refuse_computer(&mut tls, &hello).await;
        } else {
            let hello = super::peer::Hello::ours(&identity);
            super::outdated::refuse_computer(&mut tls, &hello).await;
        }
        return;
    }
    // A link to the hub (C35): only the computer the policy names, and
    // it holds no session-registry entry (C37 bounds links on their own).
    if link {
        if matches!(origin, Origin::Hub { .. }) {
            audit(
                "-",
                &format!("error:{}", crate::engine_state::codes::NOT_THE_HUB),
            );
            return;
        }
        if !engine.is_mesh_hub() {
            // Ruling 13 (MESH-ISSUE.48): one policy exchange with a member
            // (in this computer's roster: admitted) before refusing, never a
            // link (Q1). The handshake permit stays held: the exchange is
            // bounded by its deadline.
            let exchange = super::link::refuse_with_policy(engine.clone(), tls, cert.clone()).await;
            audit(
                "-",
                &format!(
                    "error:{};policy:{exchange}",
                    crate::engine_state::codes::NOT_THE_HUB
                ),
            );
            drop(handshake);
            return;
        }
        let Ok(key) =
            super::link::exported::<rustls::server::ServerConnectionData>(tls.get_ref().1)
        else {
            return;
        };
        drop(handshake);
        super::link::serve_hub(engine.clone(), tls, key, cert, address).await;
        return;
    }
    let ours = super::peer::Hello::ours(&identity);
    let peer = super::peer::InboundPeer {
        cert,
        address: address.to_string(),
    };
    let inbound = super::peer::InboundLimits {
        hello: shared.limits.hello,
        idle: shared.limits.idle,
    };
    // Step 5: the per-member caps; over them, the peer is told PEER_BUSY.
    let caps = super::sessions::Caps {
        global: Some(shared.limits.sessions),
        per_member: Some(shared.limits.member_sessions),
        pool: super::sessions::Pool::Computers,
    };
    let registered = if shared.per_member.allow(&member) {
        engine.mesh_sessions().register(
            &member,
            super::sessions::Direction::Inbound,
            &address.to_string(),
            super::unix_now(),
            caps,
            ticket,
        )
    } else {
        Err(super::sessions::Full::Member {
            limit: shared.limits.member_sessions,
        })
    };
    // Admitted or refused: the handshake slot is free again.
    drop(handshake);
    match registered {
        Ok(guard) => {
            audit(&guard.id.to_string(), "ok");
            match origin {
                Origin::Hub { .. } => engine
                    .mesh_sessions()
                    .set_route(guard.id, super::sessions::RouteKind::Hub),
                Origin::Direct => {}
            }
            // Step 6, the hello, runs inside the session.
            super::peer::serve_inbound(engine.clone(), tls, peer, ours, Some(guard), inbound, None)
                .await;
        }
        Err(super::sessions::Full::Member { .. }) => {
            audit("-", "error:PEER_BUSY");
            super::peer::serve_inbound(
                engine.clone(),
                tls,
                peer,
                ours,
                None,
                inbound,
                Some(crate::engine_state::codes::PEER_BUSY.to_string()),
            )
            .await;
        }
        Err(super::sessions::Full::Global { .. }) => audit("-", "error:PEER_BUSY:sessions"),
        Err(super::sessions::Full::Closed { code }) => audit("-", &format!("error:{code}")),
    }
}

/// C45 after the handshake: a device is admitted as a peer is (step 4),
/// registered beside the computers with its own caps (step 5), then served
/// the daemon's protocol ([`super::device::serve`]).
#[allow(clippy::too_many_arguments)]
async fn serve_device<S>(
    shared: &Accepting,
    mut tls: S,
    exporter: [u8; 32],
    cert: pu_core::mesh::root::MemberCert,
    address: SocketAddr,
    origin: Origin,
    handshake: tokio::sync::OwnedSemaphorePermit,
    pre_handshake: super::sessions::Ticket,
    audit: impl Fn(&str, &str) + Send + Sync,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send,
{
    let engine = &shared.engine;
    let member = cert.member_id.clone();
    // The verifier took only a device certificate; this holds it anyway.
    if cert.kind != pu_core::mesh::root::MemberKind::Device {
        audit("-", "error:not_a_device");
        return;
    }
    // Ruling 34: a B2 device proves its Secure Enclave key before anything
    // else, holding its handshake slot meanwhile; a bad or late proof
    // closes with nothing sent.
    if let Err(why) = super::device::device_proof(&mut tls, &cert, &exporter).await {
        audit("-", &format!("error:proof:{why}"));
        return;
    }
    // C2.2: from here the device has proved who it is, so a refusal says why
    // (`refuse`), within its deadline and still under the handshake permit.
    if super::device::expired(&cert) {
        let code = crate::engine_state::codes::CERT_EXPIRED;
        audit("-", &format!("error:{code}"));
        super::device::refuse(&mut tls, code).await;
        return;
    }
    let ticket = engine
        .mesh_sessions()
        .ticket(&member)
        .with_all(pre_handshake);
    if let Err(refusal) = engine.admit_peer(&cert) {
        let code = match *refusal {
            pu_core::protocol::Response::Error { code, .. } => code,
            _ => "refused".into(),
        };
        audit("-", &format!("error:{code}"));
        super::device::refuse(&mut tls, &code).await;
        return;
    }
    // The device's place, checked and held at once (its own pool, C48).
    let reservation = match engine.mesh_device_sessions().reserve(&member) {
        Ok(reservation) => reservation,
        Err(full) => {
            audit("-", &format!("error:PEER_BUSY:{}", full.as_str()));
            super::device::refuse(&mut tls, crate::engine_state::codes::PEER_BUSY).await;
            return;
        }
    };
    let caps = super::sessions::Caps {
        global: None,
        per_member: None,
        pool: super::sessions::Pool::Devices,
    };
    let registered = if shared.per_member.allow(&member) {
        engine.mesh_sessions().register(
            &member,
            super::sessions::Direction::Inbound,
            &address.to_string(),
            super::unix_now(),
            caps,
            ticket,
        )
    } else {
        Err(super::sessions::Full::Member {
            limit: super::device::SESSIONS_PER_DEVICE,
        })
    };
    let guard = match registered {
        Ok(guard) => guard,
        Err(full) => {
            // A refused device keeps no place while it is told.
            drop(reservation);
            let code = match full {
                super::sessions::Full::Closed { code } => code,
                _ => crate::engine_state::codes::PEER_BUSY.into(),
            };
            audit("-", &format!("error:{code}"));
            super::device::refuse(&mut tls, &code).await;
            return;
        }
    };
    drop(handshake);
    let via_hub = match origin {
        Origin::Hub { hub } => {
            engine
                .mesh_sessions()
                .set_route(guard.id, super::sessions::RouteKind::Hub);
            Some(hub)
        }
        Origin::Direct => None,
    };
    let session = guard.id.to_string();
    audit(&session, "ok");
    let via = via_hub
        .as_deref()
        .map(|hub| format!(" via_hub={}", pu_core::audit::field(hub)))
        .unwrap_or_default();
    let closed = |outcome: &str| {
        engine.mesh_audit(format!(
            "session={} event=close peer={} address={} alpn={} outcome={}{via}",
            pu_core::audit::field(&session),
            pu_core::audit::field(&member),
            pu_core::audit::field(&address.to_string()),
            String::from_utf8_lossy(super::ALPN_DEVICE),
            pu_core::audit::field(outcome)
        ));
    };
    super::device::serve(
        engine.clone(),
        tls,
        cert,
        address,
        via_hub.clone(),
        guard,
        reservation,
        closed,
    )
    .await;
}

#[cfg(test)]
#[path = "edge_tests.rs"]
mod tests;
