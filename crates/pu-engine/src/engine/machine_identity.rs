//! The daemon's machine identity (MESH-ID; see `pu_core::identity`).

use std::path::Path;
use std::sync::Arc;

use pu_core::identity::{self, BackendChoice, IdentityError, MachineIdentity};
use pu_core::mesh::root::MeshError;

use super::Engine;
use crate::mesh::join::Failure;

/// The identity the daemon opened at startup, or why it has none.
pub type MachineIdentityState = Result<Arc<dyn MachineIdentity>, String>;

impl Engine {
    /// Opens this daemon's machine identity from `pu_dir`. With `enrol`, an
    /// install without one enrols in that store; without it, only an existing
    /// enrolment is loaded. Called once, at startup; a failure is kept and
    /// reported rather than stopping the daemon.
    pub fn init_machine_identity(&self, pu_dir: &Path, enrol: Option<BackendChoice>) {
        let _ = self.machine_identity_home.set(pu_dir.to_path_buf());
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
        self.set_machine_identity(state);
    }

    /// Records why this daemon has no machine identity.
    pub fn machine_identity_failed(&self, error: &IdentityError) {
        tracing::warn!(%error, "no machine identity");
        self.set_machine_identity(Err(error.to_string()));
    }

    pub(super) fn set_machine_identity(&self, state: MachineIdentityState) {
        *self
            .machine_identity
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(state);
    }

    /// Retire this machine's key and make a new one, for a machine a mesh
    /// removed (V8): its old key is barred there for good. Refused in a mesh,
    /// whose certificate and policies name the old key, and, for a join under
    /// way (`hint`), once that join is no longer the one waiting.
    pub(crate) async fn renew_machine_identity(
        &self,
        hint: Option<&str>,
    ) -> Result<Arc<dyn MachineIdentity>, Failure> {
        let failed = |why: String| {
            tracing::warn!(%why, "no new machine identity");
            Failure {
                code: "JOIN_NO_NEW_KEY",
                message: format!(
                    "this machine was removed from the mesh and could not make the new key it needs to join again: {why}"
                ),
            }
        };
        // Held to the end: a mesh made or joined meanwhile would be bound to
        // the key this retires.
        let _edit = self.mesh_edits.lock().await;
        if let Some(store) = self.mesh_store_if_any() {
            let unread = |error: MeshError| failed(error.to_string());
            if store.pinned_root().map_err(unread)?.is_some() {
                return Err(Failure {
                    code: "ALREADY_IN_MESH",
                    message:
                        "this machine is in a mesh, so it keeps its key: run `pu mesh leave` first"
                            .into(),
                });
            }
            if let Some(hint) = hint
                && store
                    .joining()
                    .map_err(unread)?
                    .is_none_or(|joining| joining.hint != hint || !joining.is_waiting())
            {
                return Err(Failure {
                    code: "JOIN_CANCELLED",
                    message: "the join was cancelled".into(),
                });
            }
        }
        let old = self.machine_id();
        let dir = self
            .machine_identity_home
            .get()
            .cloned()
            .ok_or_else(|| failed("this daemon keeps no machine identity".into()))?;
        // Key generation in a hardware store can take a while.
        let renewed = tokio::task::spawn_blocking(move || {
            identity::reenrol(&dir, BackendChoice::from_env()?)
        })
        .await
        .map_err(|e| failed(e.to_string()))?;
        match renewed {
            Ok(key) => {
                let key: Arc<dyn MachineIdentity> = Arc::from(key);
                tracing::info!(machine_id = %key.machine_id(), "this machine has a new identity");
                self.mesh_audit(format!(
                    "session=- event=rekey peer=- address=- alpn=- outcome=ok member={} was={}",
                    key.machine_id(),
                    old.as_deref().unwrap_or("-")
                ));
                self.set_machine_identity(Ok(key.clone()));
                if let Some(store) = self.mesh_store_if_any() {
                    store.set_key(key.clone());
                }
                Ok(key)
            }
            Err(error) => {
                self.set_machine_identity(Err(error.to_string()));
                Err(failed(error.to_string()))
            }
        }
    }

    /// Whether this machine's enrolment lost its key, so only a new identity
    /// helps (a renewal that stopped part-way, a cloned disk).
    pub(super) fn machine_identity_lost(&self) -> bool {
        self.machine_identity_home.get().is_some_and(|dir| {
            matches!(
                identity::open_existing(dir),
                Err(IdentityError::ReenrolmentRequired { .. })
            )
        })
    }

    /// This machine's identity now: `None` for a daemon that has none and
    /// was not asked to enrol one.
    pub fn machine_identity(&self) -> Option<MachineIdentityState> {
        self.machine_identity
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// This machine's ID, if it has an identity.
    pub fn machine_id(&self) -> Option<String> {
        self.machine_identity()?.ok().map(|key| key.machine_id())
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

    /// V8: a mesh made while a join asked for a new key keeps the key its
    /// certificate is for, and a cancelled join gets none.
    #[tokio::test]
    async fn given_a_mesh_or_a_cancelled_join_should_not_make_a_new_key() {
        let pu = tempfile::tempdir().unwrap();
        let engine = Engine::new();
        engine.init_machine_identity(pu.path(), Some(BackendChoice::File));
        engine.init_mesh(pu.path());
        let id = engine.machine_id();
        let store = engine.mesh_store_if_any().unwrap();
        let refused = |renewed: Result<Arc<dyn MachineIdentity>, Failure>| {
            renewed.err().map(|failure| failure.code)
        };
        assert_eq!(
            refused(engine.renew_machine_identity(Some("gone")).await),
            Some("JOIN_CANCELLED")
        );
        store.create("a", None, crate::mesh::unix_now()).unwrap();
        assert_eq!(
            refused(engine.renew_machine_identity(None).await),
            Some("ALREADY_IN_MESH")
        );
        assert_eq!(engine.machine_id(), id);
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
        let error = engine.machine_identity().unwrap().err().unwrap();
        assert!(
            error.contains(&id) && error.contains("re-enrolment"),
            "{error}"
        );
        assert_eq!(engine.machine_id(), None);
    }
}
