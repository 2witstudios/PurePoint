//! The device invite a computer shows as a QR code (C46, MESH-PHONE;
//! Rev 2.8.1 ruling 8), shared with the iPhone and iPad through
//! `docs/reference/fixtures/mesh-invite/invites.json`.
//!
//! - The payload is compact JSON with its keys in C46's order: `type`,
//!   `version`, `mesh_id`, `root_sha256`, `computer`, `name`, `endpoints`,
//!   `hub` (left out when empty), `token`, `expires_at`.
//! - `token` is 32 random bytes in base64url without padding (43
//!   characters); `expires_at` is Unix seconds; `root_sha256` is lowercase
//!   hex of SHA-256 over the root certificate's DER.
//! - `endpoints` must each pass the LANP address rule ([`super::address`]),
//!   as `host:port`. `hub` entries are the signed `hub_addresses` (C33),
//!   which may be public: only their form is checked.
//! - An invite holds no key and no grant; the scan pins the root its hash
//!   names, and the computer still checks the token, once.

use base64::Engine as _;
use serde::{Deserialize, Serialize};

/// The invite's `type`.
pub const TYPE: &str = "pu-mesh-invite";
/// The invite format this build reads and writes.
pub const VERSION: u32 = 1;
/// How long an invite lives (C46: 5 minutes).
pub const TTL_SECONDS: i64 = 300;
/// The token's random bytes.
pub const TOKEN_BYTES: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invite {
    #[serde(rename = "type")]
    pub kind: String,
    pub version: u32,
    pub mesh_id: String,
    pub root_sha256: String,
    /// The member ID of the computer showing the invite (`m-…`).
    pub computer: String,
    /// That computer's roster name.
    pub name: String,
    pub endpoints: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hub: Vec<String>,
    pub token: String,
    pub expires_at: i64,
}

/// Why an invite is refused. `as_str` is the code the shared fixture names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Not JSON, a field missing or of the wrong type, or an unknown field.
    Malformed(String),
    /// `type` is not [`TYPE`].
    Type,
    /// A `version` this build doesn't read.
    Version(u32),
    /// Past `expires_at`, or further ahead than one TTL (a clock or a forgery).
    Expired,
    /// `root_sha256` is not 64 lowercase hex characters.
    RootHash,
    /// `mesh_id` is not `x-` and 16 base32 characters.
    MeshId,
    /// `computer` is not a computer's member ID.
    Computer,
    /// `name` is not a roster name (`check_member_name`: C28 rulings 10
    /// and 12).
    Name,
    /// `token` is not 32 bytes in unpadded base64url.
    Token,
    /// No endpoint and no hub: nowhere to dial.
    NoRoute,
    /// An endpoint is not `host:port` or fails the LANP rule.
    Endpoint(String),
    /// A hub address is not `host:port`.
    Hub(String),
}

impl Refusal {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Malformed(_) => "malformed",
            Self::Type => "type",
            Self::Version(_) => "version",
            Self::Expired => "expired",
            Self::RootHash => "root_sha256",
            Self::MeshId => "mesh_id",
            Self::Computer => "computer",
            Self::Name => "name",
            Self::Token => "token",
            Self::NoRoute => "no_route",
            Self::Endpoint(_) => "endpoint",
            Self::Hub(_) => "hub",
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Malformed(why) => write!(f, "not a PurePoint invite: {why}"),
            Self::Type => f.write_str("not a PurePoint mesh invite"),
            Self::Version(version) => write!(f, "invite version {version} is not supported"),
            Self::Expired => f.write_str("the invite has expired: show a new one"),
            Self::RootHash => f.write_str("the invite's root fingerprint is malformed"),
            Self::MeshId => f.write_str("the invite's mesh ID is malformed"),
            Self::Computer => f.write_str("the invite's machine ID is malformed"),
            Self::Name => f.write_str("the invite's machine name is not a roster name"),
            Self::Token => f.write_str("the invite's token is malformed"),
            Self::NoRoute => f.write_str("the invite names no address"),
            Self::Endpoint(endpoint) => {
                write!(f, "{endpoint} is not a private-network address")
            }
            Self::Hub(hub) => write!(f, "{hub} is not a host:port"),
        }
    }
}

impl std::error::Error for Refusal {}

/// A new token: [`TOKEN_BYTES`] random bytes, unpadded base64url.
pub fn new_token() -> String {
    use rand::RngExt as _;
    let mut bytes = [0u8; TOKEN_BYTES];
    rand::rng().fill(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// The ALPN a tokenless redial offers after `pu-enroll/1`, followed by
/// its [`redial_hint`] (Rev 2.8.6 ruling 32).
pub const REDIAL_ALPN_PREFIX: &str = "pu-redial/";
/// A redial hint's length in characters.
pub const REDIAL_HINT_LEN: usize = 22;

/// The hint a device's tokenless redial names its held join by (ruling 32):
/// the first 22 characters of unpadded base64url(SHA-256("pu-redial" ‖ 0x00
/// ‖ token)), over the token's 32 decoded bytes. `None` for a token that
/// isn't 32 bytes of unpadded base64url. Shared vectors:
/// `docs/reference/fixtures/mesh-invite/redial.json`.
pub fn redial_hint(token: &str) -> Option<String> {
    use sha2::Digest as _;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(token)
        .ok()
        .filter(|bytes| bytes.len() == TOKEN_BYTES)?;
    let mut hash = sha2::Sha256::new();
    hash.update(b"pu-redial\0");
    hash.update(&bytes);
    let mut hint = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(hash.finalize());
    hint.truncate(REDIAL_HINT_LEN);
    Some(hint)
}

/// The hint in a redial's second ALPN, `pu-redial/<hint>`, if it is one.
pub fn redial_hint_of_alpn(alpn: &[u8]) -> Option<&str> {
    let hint = std::str::from_utf8(alpn.strip_prefix(REDIAL_ALPN_PREFIX.as_bytes())?).ok()?;
    (hint.len() == REDIAL_HINT_LEN).then_some(hint)
}

/// `root_sha256` for a root certificate's DER.
pub fn root_sha256(root_der: &[u8]) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(root_der)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

impl Invite {
    /// The QR payload: compact JSON, keys in C46's order.
    pub fn encode(&self) -> String {
        serde_json::to_string(self).expect("an invite serializes")
    }

    /// Read and check a scanned payload at `now` (Unix seconds).
    pub fn parse(text: &str, now: i64) -> Result<Self, Refusal> {
        let value: serde_json::Value =
            serde_json::from_str(text).map_err(|e| Refusal::Malformed(e.to_string()))?;
        // The type and version first: a newer invite says so, rather than
        // failing on a field this build doesn't know.
        if value.get("type").and_then(|t| t.as_str()) != Some(TYPE) {
            return Err(Refusal::Type);
        }
        match value.get("version").and_then(|v| v.as_u64()) {
            Some(version) if version == u64::from(VERSION) => {}
            Some(version) => return Err(Refusal::Version(version.min(u32::MAX as u64) as u32)),
            None => return Err(Refusal::Malformed("no version".into())),
        }
        let invite: Self =
            serde_json::from_value(value).map_err(|e| Refusal::Malformed(e.to_string()))?;
        invite.check(now)?;
        Ok(invite)
    }

    /// Whether this invite may be used at `now`.
    pub fn check(&self, now: i64) -> Result<(), Refusal> {
        if self.kind != TYPE {
            return Err(Refusal::Type);
        }
        if self.version != VERSION {
            return Err(Refusal::Version(self.version));
        }
        if now >= self.expires_at || self.expires_at - now > TTL_SECONDS {
            return Err(Refusal::Expired);
        }
        if self.root_sha256.len() != 64
            || !self
                .root_sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(Refusal::RootHash);
        }
        if !is_id(&self.mesh_id, "x-") {
            return Err(Refusal::MeshId);
        }
        if !is_id(&self.computer, "m-") {
            return Err(Refusal::Computer);
        }
        if super::join::check_member_name(&self.name).is_err() {
            return Err(Refusal::Name);
        }
        let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&self.token);
        if !token.is_ok_and(|bytes| bytes.len() == TOKEN_BYTES) {
            return Err(Refusal::Token);
        }
        if self.endpoints.is_empty() && self.hub.is_empty() {
            return Err(Refusal::NoRoute);
        }
        for endpoint in &self.endpoints {
            let host = host_of(endpoint).ok_or_else(|| Refusal::Endpoint(endpoint.clone()))?;
            if super::address::host_class(host).is_none() {
                return Err(Refusal::Endpoint(endpoint.clone()));
            }
        }
        for hub in &self.hub {
            if host_of(hub).is_none() {
                return Err(Refusal::Hub(hub.clone()));
            }
        }
        Ok(())
    }
}

/// `prefix` and 16 lowercase base32 characters (C9, C17).
pub(super) fn is_id(id: &str, prefix: &str) -> bool {
    id.strip_prefix(prefix).is_some_and(|rest| {
        rest.len() == 16
            && rest
                .bytes()
                .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
    })
}

/// Whether `address` is `host:port` ([`host_of`]).
pub(super) fn is_host_port(address: &str) -> bool {
    host_of(address).is_some()
}

/// The host of `host:port` (`[v6]:port` for IPv6), when the port is a
/// number from 1 to 65535.
fn host_of(address: &str) -> Option<&str> {
    let (host, port) = match address.strip_prefix('[') {
        Some(rest) => {
            let (host, port) = rest.split_once("]:")?;
            (host, port)
        }
        None => {
            let (host, port) = address.rsplit_once(':')?;
            if host.contains(':') {
                return None;
            }
            (host, port)
        }
    };
    let port: u16 = port.parse().ok()?;
    (!host.is_empty() && port != 0).then_some(host)
}

#[cfg(test)]
#[path = "invite_tests.rs"]
mod tests;
