//! Decide whether the local daemon belongs to this app's engine.
use pu_core::protocol::PROTOCOL_VERSION;

use super::lifecycle::Probe;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Decision {
    Attach,
    Launch,
    Restart,
}

pub(super) fn decide(probe: Probe, can_launch: bool, matching_image: Option<bool>) -> Decision {
    match probe {
        Probe::Unreachable => Decision::Launch,
        Probe::Busy => Decision::Attach,
        Probe::Healthy {
            protocol_version, ..
        } if can_launch
            && (protocol_version != PROTOCOL_VERSION || matching_image == Some(false)) =>
        {
            Decision::Restart
        }
        Probe::Healthy { .. } => Decision::Attach,
    }
}

#[cfg(windows)]
pub(super) fn same_engine(expected: &std::path::Path, running: &std::path::Path) -> Option<bool> {
    use std::fs::{File, OpenOptions};
    use std::io::{self, Read};
    use std::os::windows::fs::OpenOptionsExt;

    use sha2::{Digest, Sha256};
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

    fn digest(mut file: File) -> io::Result<Vec<u8>> {
        let mut hasher = Sha256::new();
        let mut buffer = vec![0; 65536];
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                return Ok(hasher.finalize().to_vec());
            }
            hasher.update(&buffer[..count]);
        }
    }

    // Keep both files open without delete sharing so their names cannot be swapped during
    // comparison. An installed copy can have a different file ID and the same contents.
    let open = |path: &std::path::Path| {
        OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(path)
    };
    let expected = open(expected).ok()?;
    let running = open(running).ok()?;
    let identity = pu_core::private_fs::file_identity;
    if identity(&expected).ok()? == identity(&running).ok()? {
        return Some(true);
    }
    if expected.metadata().ok()?.len() != running.metadata().ok()?.len() {
        return Some(false);
    }
    Some(digest(expected).ok()? == digest(running).ok()?)
}
