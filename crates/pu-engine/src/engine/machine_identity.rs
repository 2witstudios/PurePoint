//! The daemon's machine identity (MESH-ID; see `pu_core::identity`).

use std::path::Path;
use std::sync::Arc;

use pu_core::identity::{self, BackendChoice, IdentityError, MachineIdentity};

use super::Engine;

/// The identity the daemon opened at startup, or why it has none.
pub type MachineIdentityState = Result<Arc<dyn MachineIdentity>, String>;

impl Engine {
    /// Opens this daemon's machine identity from `pu_dir`. With `enrol`, an
    /// install without one enrols in that store; without it, only an existing
    /// enrolment is loaded. Called once, at startup; a failure is kept and
    /// reported rather than stopping the daemon.
    pub fn init_machine_identity(&self, pu_dir: &Path, enrol: Option<BackendChoice>) {
        let opened = match enrol {
            Some(choice) => identity::open(pu_dir, choice).map(Some),
            None => identity::open_existing(pu_dir),
        };
        let state = match opened {
            Ok(Some(key)) => {
                tracing::info!(machine_id = %key.machine_id(), backend = %key.backend(), "machine identity");
                Ok(Arc::from(key))
            }
            Ok(None) => return,
            Err(error) => return self.machine_identity_failed(&error),
        };
        let _ = self.machine_identity.set(state);
    }

    /// Records why this daemon has no machine identity.
    pub fn machine_identity_failed(&self, error: &IdentityError) {
        tracing::warn!(%error, "no machine identity");
        let _ = self.machine_identity.set(Err(error.to_string()));
    }

    /// The identity opened at startup: `None` for a daemon that has none and
    /// was not asked to enrol one.
    pub fn machine_identity(&self) -> Option<&MachineIdentityState> {
        self.machine_identity.get()
    }

    /// This machine's ID, if it has an identity.
    pub fn machine_id(&self) -> Option<String> {
        self.machine_identity()?
            .as_ref()
            .ok()
            .map(|key| key.machine_id())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_the_default_daemon_should_enrol_and_keep_its_machine_id() {
        let pu = tempfile::tempdir().unwrap();
        let engine = Engine::new();
        engine.init_machine_identity(pu.path(), Some(BackendChoice::File));
        let id = engine.machine_id().expect("enrolled");
        assert!(identity::is_machine_id(&id));

        let restarted = Engine::new();
        restarted.init_machine_identity(pu.path(), Some(BackendChoice::File));
        assert_eq!(restarted.machine_id(), Some(id));
    }

    #[test]
    fn given_a_daemon_on_its_own_socket_should_not_enrol() {
        let pu = tempfile::tempdir().unwrap();
        let engine = Engine::new();
        engine.init_machine_identity(pu.path(), None);
        assert!(engine.machine_identity().is_none());
        assert!(identity::read_record(pu.path()).unwrap().is_none());
    }

    #[test]
    fn given_a_lost_key_should_report_reenrolment_and_have_no_id() {
        let pu = tempfile::tempdir().unwrap();
        let id = identity::open(pu.path(), BackendChoice::File)
            .unwrap()
            .machine_id();
        std::fs::remove_file(
            identity::identity_dir(pu.path()).join(identity::Backend::File.key_file_name()),
        )
        .unwrap();
        let engine = Engine::new();
        engine.init_machine_identity(pu.path(), None);
        let error = engine.machine_identity().unwrap().as_ref().unwrap_err();
        assert!(
            error.contains(&id) && error.contains("re-enrolment"),
            "{error}"
        );
        assert_eq!(engine.machine_id(), None);
    }
}
