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
            && (protocol_version < PROTOCOL_VERSION
                || (protocol_version == PROTOCOL_VERSION && matching_image == Some(false))) =>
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_decision_preserves_busy_and_unknown_images_and_restarts_known_mismatches() {
        let healthy = Probe::Healthy {
            pid: 9,
            protocol_version: PROTOCOL_VERSION,
        };
        assert_eq!(decide(Probe::Busy, true, Some(false)), Decision::Attach);
        assert_eq!(decide(Probe::Unreachable, true, None), Decision::Launch);
        assert_eq!(decide(healthy.clone(), true, None), Decision::Attach);
        assert_eq!(decide(healthy.clone(), true, Some(true)), Decision::Attach);
        assert_eq!(decide(healthy, true, Some(false)), Decision::Restart);
        let old = Probe::Healthy {
            pid: 9,
            protocol_version: PROTOCOL_VERSION - 1,
        };
        assert_eq!(decide(old.clone(), true, Some(true)), Decision::Restart);
        assert_eq!(decide(old, false, None), Decision::Attach);
    }

    #[test]
    fn newer_daemon_is_left_running_even_with_a_different_image() {
        let newer = Probe::Healthy {
            pid: 9,
            protocol_version: PROTOCOL_VERSION + 1,
        };
        assert_eq!(decide(newer, true, Some(false)), Decision::Attach);
    }

    #[cfg(windows)]
    #[test]
    fn engine_image_matches_file_identity_or_contents() {
        let directory = tempfile::tempdir().unwrap();
        let expected = directory.path().join("expected.exe");
        let running = directory.path().join("running.exe");
        std::fs::write(&expected, b"engine").unwrap();
        assert_eq!(same_engine(&expected, &expected), Some(true));

        std::fs::write(&running, b"engine").unwrap();
        assert_eq!(same_engine(&expected, &running), Some(true));

        std::fs::write(&running, b"older!").unwrap();
        assert_eq!(same_engine(&expected, &running), Some(false));

        std::fs::write(&running, b"short").unwrap();
        assert_eq!(same_engine(&expected, &running), Some(false));
    }
}
