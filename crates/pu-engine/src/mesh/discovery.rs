//! Discovery on the LAN (C23 Rev 2.5): DNS-SD `_pu-mesh._tcp`.
//!
//! - A listening computer advertises its member ID as the instance name,
//!   the listener's port, and TXT `v=1`, `m=<member-id>`,
//!   `x=<first 8 base32 chars of SHA-256(mesh_id)>`: nothing secret, no
//!   display name. The hash only filters strangers' meshes; the TLS
//!   identity check decides who answers.
//! - Browsing keeps `member_id → [address:port]` for this mesh's hash, and
//!   forgets an instance when it goes away.
//! - The responder is the system's on macOS (`dns_sd`, mDNSResponder owns
//!   port 5353 there) and `mdns-sd` on Windows and Linux (ruling 3).

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};

#[cfg(target_os = "macos")]
#[path = "discovery_macos.rs"]
mod platform;
#[cfg(not(target_os = "macos"))]
#[path = "discovery_mdns.rs"]
mod platform;

/// The DNS-SD service type (without the domain).
pub const SERVICE: &str = "_pu-mesh._tcp";
/// The TXT format version.
pub const TXT_VERSION: &str = "1";

/// `x=`: the first 8 base32 characters of SHA-256 over the mesh ID.
pub fn mesh_hash(mesh_id: &str) -> String {
    pu_core::identity::base32_lower(&Sha256::digest(mesh_id.as_bytes()))[..8].to_string()
}

/// What this computer advertises.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Advert {
    pub member_id: String,
    pub mesh_hash: String,
    pub port: u16,
    /// The addresses the listener is bound to; the advertisement covers
    /// only their interfaces.
    pub addresses: Vec<IpAddr>,
}

impl Advert {
    pub fn txt(&self) -> Vec<(String, String)> {
        vec![
            ("v".into(), TXT_VERSION.into()),
            ("m".into(), self.member_id.clone()),
            ("x".into(), self.mesh_hash.clone()),
        ]
    }
}

/// What a browse saw of one instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seen {
    /// An instance resolved (again) with these TXT entries and addresses.
    Resolved {
        instance: String,
        txt: HashMap<String, String>,
        addresses: Vec<SocketAddr>,
    },
    /// The instance went away.
    Removed { instance: String },
}

/// The members a browse has found, by member ID.
#[derive(Debug, Default)]
pub struct Found {
    members: Mutex<HashMap<String, Vec<SocketAddr>>>,
}

impl Found {
    /// Take one browse event for the mesh `hash`. An instance of another
    /// mesh, another TXT version, or whose `m=` is not its name is ignored;
    /// so are addresses outside the LANP rule.
    pub fn take(&self, hash: &str, seen: Seen) {
        let mut members = self.members.lock().unwrap_or_else(|e| e.into_inner());
        match seen {
            Seen::Resolved {
                instance,
                txt,
                addresses,
            } => {
                let ours = txt.get("v").map(String::as_str) == Some(TXT_VERSION)
                    && txt.get("x").map(String::as_str) == Some(hash)
                    && txt.get("m") == Some(&instance);
                if !ours {
                    return;
                }
                let mut addresses: Vec<SocketAddr> = addresses
                    .into_iter()
                    .filter(|address| pu_core::mesh::address::ip_class(address.ip()).is_some())
                    .collect();
                addresses.sort();
                addresses.dedup();
                if addresses.is_empty() {
                    return;
                }
                let known = members.entry(instance).or_default();
                for address in addresses {
                    if !known.contains(&address) {
                        known.push(address);
                    }
                }
            }
            Seen::Removed { instance } => {
                members.remove(&instance);
            }
        }
    }

    /// The addresses found for `member_id`.
    pub fn candidates(&self, member_id: &str) -> Vec<SocketAddr> {
        self.members
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(member_id)
            .cloned()
            .unwrap_or_default()
    }
}

/// A running browse, and an advertisement while there is one. Dropping it
/// stops both.
pub struct Discovery {
    found: Arc<Found>,
    responder: platform::Responder,
}

impl Discovery {
    /// Browse for this mesh's members (`mesh_hash`).
    pub fn start(mesh_hash: String) -> std::io::Result<Self> {
        let found = Arc::new(Found::default());
        let sink = {
            let found = found.clone();
            Arc::new(move |seen: Seen| found.take(&mesh_hash, seen))
                as Arc<dyn Fn(Seen) + Send + Sync>
        };
        Ok(Self {
            found,
            responder: platform::Responder::start(sink)?,
        })
    }

    /// Advertise `advert`, replacing any earlier advertisement; `None`
    /// withdraws it.
    pub fn advertise(&self, advert: Option<Advert>) {
        self.responder.advertise(advert);
    }

    /// The addresses found for `member_id`.
    pub fn candidates(&self, member_id: &str) -> Vec<SocketAddr> {
        self.found.candidates(member_id)
    }
}

#[cfg(test)]
#[path = "discovery_tests.rs"]
mod tests;
