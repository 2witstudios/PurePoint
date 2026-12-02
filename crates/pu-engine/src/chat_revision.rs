//! Reserve a durable revision range before a daemon publishes conversation data.

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use pu_core::private_fs;

// JSON numbers must round-trip through the v17 JavaScript clients.
const EPOCH_WIDTH: u64 = 1 << 32;
const MAX_EPOCH: u64 = ((1 << 53) - 1) / EPOCH_WIDTH;

#[derive(Debug)]
pub(crate) struct Epochs {
    path: PathBuf,
    latest: Mutex<u64>,
}

pub(crate) struct RevisionWindow {
    pub(crate) first: u64,
    pub(crate) last: u64,
    epochs: Arc<Epochs>,
}

impl Epochs {
    /// The daemon holds its socket lock while this clock is in use.
    pub(crate) fn open(registry: &Path) -> io::Result<Arc<Self>> {
        let path = registry.with_extension("chat-epoch");
        let latest = match private_fs::open_private_no_follow(&path) {
            Ok(file) => {
                private_fs::check_private_file(&file, &path)?;
                let mut contents = String::new();
                file.take(32).read_to_string(&mut contents)?;
                if contents.len() == 32 {
                    return Err(io::Error::other("invalid chat revision epoch"));
                }
                let epoch = contents.trim().parse::<u64>().map_err(io::Error::other)?;
                if epoch > MAX_EPOCH {
                    return Err(io::Error::other("invalid chat revision epoch"));
                }
                epoch
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
            Err(error) => return Err(error),
        };
        let epochs = Arc::new(Self {
            path,
            latest: Mutex::new(latest),
        });
        // Even an unchanged conversation must be newer than everything this
        // daemon could have sent before it stopped.
        epochs.window_after(latest * EPOCH_WIDTH)?;
        Ok(epochs)
    }

    pub(crate) fn window_after(self: &Arc<Self>, revision: u64) -> io::Result<RevisionWindow> {
        let mut latest = self.latest.lock().unwrap_or_else(|e| e.into_inner());
        let required = revision / EPOCH_WIDTH + 1;
        if required > MAX_EPOCH {
            return Err(io::Error::other("chat revision space exhausted"));
        }
        if required > *latest {
            private_fs::write_private_file(&self.path, required.to_string().as_bytes())?;
            *latest = required;
        }
        let first = *latest * EPOCH_WIDTH;
        Ok(RevisionWindow {
            first,
            last: first + EPOCH_WIDTH - 1,
            epochs: Arc::clone(self),
        })
    }
}

impl RevisionWindow {
    pub(crate) fn next(&self) -> io::Result<Self> {
        self.epochs.window_after(self.last)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_reserved_range_should_never_reuse_any_of_it_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let registry = dir.path().join("projects.json");
        let first = Epochs::open(&registry).unwrap();
        let window = first.window_after(0).unwrap();
        let extended = window.next().unwrap();
        assert_eq!(extended.first, window.last + 1);
        drop((first, window));

        let restarted = Epochs::open(&registry).unwrap();
        let window = restarted.window_after(0).unwrap();

        assert!(window.first > extended.last);
        assert!(window.last <= (1 << 53) - 1);
    }

    #[test]
    fn given_the_last_javascript_safe_range_should_refuse_to_wrap_the_epoch() {
        let dir = tempfile::tempdir().unwrap();
        let registry = dir.path().join("projects.json");
        let epochs = Epochs::open(&registry).unwrap();
        let window = epochs.window_after((MAX_EPOCH - 1) * EPOCH_WIDTH).unwrap();
        assert_eq!(window.last, (1 << 53) - 1);
        assert!(window.next().is_err());
        assert!(Epochs::open(&registry).is_err());
    }
}
