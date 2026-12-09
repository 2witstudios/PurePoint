//! Port of `Services/PointGuardPhoneNetwork.swift` (LANP-7): the "Allow phones on this
//! network" setting and this PC's host name for the bridge's `.local` name.
//!
//! The setting is saved as `point-guard-phone-network.json` in the app data directory (as
//! `window-state.json` is), because the backend starts Point Guard at launch before the page
//! exists. Absent or unreadable means on (plan D1). The listener environment built from it is
//! in [`super::service::bridge_environment`].

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const FILE_NAME: &str = "point-guard-phone-network.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    allows_lan: bool,
}

pub fn path_in(dir: &Path) -> PathBuf {
    dir.join(FILE_NAME)
}

/// The saved setting; on when there is no file or it cannot be read.
pub fn load(path: Option<&Path>) -> bool {
    path.and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str::<Saved>(&text).ok())
        .is_none_or(|saved| saved.allows_lan)
}

/// Writes the setting, replacing the file in one rename so a crash never leaves half of it.
pub fn save(path: &Path, allows_lan: bool) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let json =
        serde_json::to_string_pretty(&Saved { allows_lan }).map_err(std::io::Error::other)?;
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, json)?;
    std::fs::rename(&temp, path)
}

/// This PC's DNS host name (`studio`, without a domain), which Windows answers over mDNS as
/// `<name>.local`. The bridge appends `.local` and drops a name the address rule rejects.
#[cfg(windows)]
pub fn local_host_name() -> Option<String> {
    use windows_sys::Win32::System::SystemInformation::{
        ComputerNameDnsHostname, GetComputerNameExW,
    };
    let mut size: u32 = 0;
    // SAFETY: a null buffer with size 0 asks for the required size (including the NUL).
    unsafe { GetComputerNameExW(ComputerNameDnsHostname, std::ptr::null_mut(), &mut size) };
    if size == 0 {
        return None;
    }
    let mut buffer = vec![0u16; size as usize];
    // SAFETY: `buffer` holds `size` UTF-16 units; on success `size` is the length without NUL.
    let ok = unsafe { GetComputerNameExW(ComputerNameDnsHostname, buffer.as_mut_ptr(), &mut size) };
    if ok == 0 {
        return None;
    }
    host_name(&String::from_utf16_lossy(&buffer[..size as usize]))
}

#[cfg(not(windows))]
pub fn local_host_name() -> Option<String> {
    None
}

/// A trimmed, non-empty host name, or None.
pub fn host_name(raw: &str) -> Option<String> {
    let name = raw.trim();
    (!name.is_empty()).then(|| name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_no_saved_setting_should_allow_phones_on_this_network() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load(None));
        assert!(load(Some(&path_in(dir.path()))));
        std::fs::write(path_in(dir.path()), "not json").unwrap();
        assert!(load(Some(&path_in(dir.path()))));
    }

    #[test]
    fn given_a_saved_setting_should_read_it_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = path_in(&dir.path().join("nested"));
        save(&path, false).unwrap();
        assert!(!load(Some(&path)));
        save(&path, true).unwrap();
        assert!(load(Some(&path)));
        assert!(!path.with_extension("json.tmp").exists());
    }

    #[test]
    fn given_a_blank_host_name_should_have_none() {
        assert_eq!(host_name("  studio \n"), Some("studio".into()));
        assert_eq!(host_name("   "), None);
    }
}
