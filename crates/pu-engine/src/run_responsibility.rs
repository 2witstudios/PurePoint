//! The daemon's `macos_responsibility` setting (C14 Rev 2.2.6): which runs
//! start responsible for themselves on macOS, so the guardian can follow
//! everything they start (see `guardian::responsibility`). Read once at
//! daemon start from `PU_MACOS_RESPONSIBILITY` or, failing that, the
//! machine's agent settings; unset (tests without a daemon) it is the
//! default, `remote`.

use std::sync::OnceLock;

use pu_core::config::MacosResponsibility;

/// Overrides the setting for one daemon (tests set `all`).
pub const ENV: &str = "PU_MACOS_RESPONSIBILITY";

static POLICY: OnceLock<MacosResponsibility> = OnceLock::new();

/// The setting this daemon starts with: the environment, then the
/// machine's agent settings, then the default.
pub fn configured() -> MacosResponsibility {
    if let Ok(text) = std::env::var(ENV) {
        match MacosResponsibility::parse(&text) {
            Some(policy) => return policy,
            None => tracing::warn!(value = %text, "{ENV} is not off, remote or all; ignored"),
        }
    }
    pu_core::config::load_global_agent_settings()
        .map(|settings| settings.macos_responsibility)
        .unwrap_or_default()
}

pub fn set(policy: MacosResponsibility) {
    let _ = POLICY.set(policy);
}

pub fn policy() -> MacosResponsibility {
    POLICY.get().copied().unwrap_or_default()
}

/// Whether a run launched for `by` (this computer itself, or another
/// computer in the mesh, MESH-BRIDGE) disclaims responsibility.
pub fn disclaims(by: &pu_core::types::LaunchedBy) -> bool {
    cfg!(target_os = "macos") && policy().disclaims(by.is_peer())
}

/// Whether a run spawned on this machine's own behalf disclaims
/// responsibility.
pub fn local_runs_disclaim() -> bool {
    disclaims(&pu_core::types::LaunchedBy::Local)
}
