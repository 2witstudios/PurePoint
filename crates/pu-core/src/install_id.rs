//! The daemon install ID: a random ID created once per `~/.pu/` and never
//! changed. It keys local-only projects (D-H16) so a folder on one computer
//! never merges with a folder of the same path on another, and later
//! identifies the daemon to the hub (MESH-ID).

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// The file holding the install ID, beside the daemon's other state in `dir`
/// (`~/.pu/` for the default daemon).
pub fn install_id_path(dir: &Path) -> PathBuf {
    dir.join("install-id")
}

/// A fresh random ID, for a daemon with nowhere to keep one.
pub fn generate() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// The ID stored at `path`, creating it on first use. Concurrent first calls
/// agree: only one creates the file and the other reads it.
pub fn load_or_create(path: &Path) -> io::Result<String> {
    if let Some(id) = read(path)? {
        return Ok(id);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let id = generate();
    match crate::private_fs::create_new_private_file(path) {
        Ok(mut file) => {
            file.write_all(format!("{id}\n").as_bytes())?;
            file.sync_all()?;
            Ok(id)
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            // Another process won the race; it may still be writing.
            for _ in 0..50 {
                if let Some(id) = read(path)? {
                    return Ok(id);
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "install id file is empty",
            ))
        }
        Err(e) => Err(e),
    }
}

fn read(path: &Path) -> io::Result<Option<String>> {
    let mut text = String::new();
    match std::fs::File::open(path) {
        Ok(mut file) => {
            file.read_to_string(&mut text)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    }
    let id = text.trim();
    if id.is_empty() {
        return Ok(None);
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "install id file holds an invalid id",
        ));
    }
    Ok(Some(id.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_no_file_should_create_an_id_once_and_keep_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = install_id_path(dir.path());
        let first = load_or_create(&path).unwrap();
        assert_eq!(first.len(), 36);
        assert_eq!(load_or_create(&path).unwrap(), first);
        assert_eq!(std::fs::read_to_string(&path).unwrap().trim(), first);
    }

    #[test]
    fn given_concurrent_first_calls_should_agree() {
        let dir = tempfile::tempdir().unwrap();
        let path = install_id_path(&dir.path().join("nested"));
        let ids: Vec<String> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| load_or_create(&path).unwrap()))
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert!(ids.iter().all(|id| id == &ids[0]));
    }

    #[test]
    fn given_a_corrupt_file_should_refuse_rather_than_replace_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = install_id_path(dir.path());
        std::fs::write(&path, "not/an id\n").unwrap();
        assert!(load_or_create(&path).is_err());
    }
}
