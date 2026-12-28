//! A file in the place of a keyring, on a Linux computer that never had one:
//! most servers. Only the person's account can read it, so any program that
//! they run can. It holds what a keyring would, and moves there once there is
//! one ([`super::OwnTools::choose_store`]).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use pu_core::private_fs::{create_private_dir, write_private_file};

use super::{Shut, Vault, What, digest_of, lock};

pub(super) const NAME: &str = "file";
pub(in crate::own_tools) const FILE: &str = "keys.json";

pub(super) struct File {
    dir: PathBuf,
    turn: Mutex<()>,
}

type All = BTreeMap<String, String>;

fn wrong(what: impl std::fmt::Display) -> Shut {
    Shut::Other(format!("`{FILE}` {what}"))
}

impl File {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            turn: Mutex::default(),
        }
    }

    fn all(&self) -> Result<All, Shut> {
        match std::fs::read(self.dir.join(FILE)) {
            // Without the reason, which can quote a value.
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| wrong("can't be read")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(All::new()),
            Err(error) => Err(wrong(error)),
        }
    }

    fn keep(&self, all: &All) -> Result<(), Shut> {
        if all.is_empty() {
            return self.forget();
        }
        let bytes = serde_json::to_vec(all).map_err(wrong)?;
        create_private_dir(&self.dir).map_err(wrong)?;
        write_private_file(&self.dir.join(FILE), &bytes).map_err(wrong)
    }

    /// Delete it, with all that it has.
    pub fn forget(&self) -> Result<(), Shut> {
        match std::fs::remove_file(self.dir.join(FILE)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(wrong(error)),
            _ => Ok(()),
        }
    }
}

impl Vault for File {
    fn name(&self) -> &'static str {
        NAME
    }

    fn takes_over(&self) -> bool {
        true
    }

    fn about(&self, of: &What) -> Option<&'static str> {
        Some(match of {
            What::SignIn => {
                "This computer has no keyring, so sign-ins are kept in a file only your account can read. Any program you run can read it too."
            }
            _ => {
                "This computer has no keyring, so keys are kept in a file only your account can read. Any program you run can read it too."
            }
        })
    }

    fn read(&self, id: &str) -> Result<Vec<u8>, Shut> {
        let item = self.all()?.remove(id);
        item.map(String::into_bytes).ok_or(Shut::TypeAgain)
    }

    fn write(&self, id: &str, what: &[u8]) -> Result<(), Shut> {
        let _turn = lock(&self.turn);
        let mut all = self.all()?;
        let what = String::from_utf8(what.to_owned()).map_err(|_| wrong("takes only text"))?;
        all.insert(id.to_owned(), what);
        self.keep(&all)
    }

    fn remove(&self, id: &str) -> Result<(), Shut> {
        let _turn = lock(&self.turn);
        let mut all = self.all()?;
        match all.remove(id) {
            Some(_) => self.keep(&all),
            None => Ok(()),
        }
    }

    /// Every process of the person's reads it.
    fn reads_back(&self, all: &[(String, String)]) -> Result<(), Shut> {
        let kept = self.all()?;
        let is_there = |(id, is): &(String, String)| {
            let item = kept.get(id);
            item.is_some_and(|it| digest_of(it.as_bytes()) == *is)
        };
        match all.iter().all(is_there) {
            true => Ok(()),
            false => Err(Shut::TypeAgain),
        }
    }
}
