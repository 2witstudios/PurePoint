//! Push notification devices: what an app registers with a daemon so the
//! daemon can tell it, through the push relay, when an agent needs it.
use serde::{Deserialize, Serialize};

/// Which events reach a device. Questions and permission requests are on by
/// default; finished turns and errors are opt-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PushKinds {
    #[serde(default = "yes")]
    pub question: bool,
    #[serde(default = "yes")]
    pub permission: bool,
    #[serde(default)]
    pub finished: bool,
    #[serde(default)]
    pub error: bool,
}

fn yes() -> bool {
    true
}

impl Default for PushKinds {
    fn default() -> Self {
        Self {
            question: true,
            permission: true,
            finished: false,
            error: false,
        }
    }
}

/// One app install asking to be told about this daemon's agents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PushDeviceRegistration {
    /// Chosen by the app, stable for the install: 8–64 of `A-Z a-z 0-9 - _`.
    pub device_id: String,
    /// Shown in `pu push devices`, e.g. "Jono's iPad". At most 64 characters.
    pub label: String,
    /// The relay base URL that issued the ticket (`https://…`).
    pub relay: String,
    /// The relay's sealed push ticket for this install.
    pub ticket: String,
    /// The device's X25519 public key, base64 (32 bytes). Previews are sealed
    /// to it; only the device can read them.
    pub preview_key: String,
    /// The app's own name for this daemon, echoed in every push so a tap
    /// opens the right machine. At most 128 characters.
    #[serde(default)]
    pub host_tag: String,
    #[serde(default)]
    pub kinds: PushKinds,
    /// Send the question or request text (sealed). Off: a generic alert only.
    #[serde(default = "yes")]
    pub previews: bool,
}

/// A registered device as listed back, without its ticket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PushDeviceSummary {
    pub device_id: String,
    pub label: String,
    pub relay: String,
    pub kinds: PushKinds,
    pub previews: bool,
    pub registered_at_ms: i64,
    /// The last push's outcome (`sent`, `retry`, `failed`), if any.
    #[serde(default)]
    pub last_result: Option<String>,
}
