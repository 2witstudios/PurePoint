//! This computer's machine identity as the CLI shows it (MESH-ID, contract C9):
//! the daemon's `HealthReport.machine_id` / `machine_identity_error`, plus the
//! key store from the local enrolment record when that record is the same
//! identity (D-H25: a Mac on the file key says so).

use std::path::Path;
use std::time::Duration;

use pu_core::identity::{self, Backend};
use pu_core::protocol::{Request, Response};
use serde_json::{Map, Value, json};

/// How long to wait for the extra health request.
const HEALTH_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IdentityView {
    pub machine_id: Option<String>,
    pub error: Option<String>,
    /// Only from a local record whose ID matches.
    pub backend: Option<Backend>,
}

impl IdentityView {
    /// From a daemon's health reply; `pu_dir` is that daemon's state directory
    /// when it is on this computer (never for a remote daemon).
    pub fn from_health(response: &Response, pu_dir: Option<&Path>) -> Option<Self> {
        let Response::HealthReport {
            machine_id,
            machine_identity_error,
            ..
        } = response
        else {
            return None;
        };
        let backend = machine_id
            .as_ref()
            .and_then(|id| local_backend(pu_dir?, id));
        Some(Self {
            machine_id: machine_id.clone(),
            error: machine_identity_error.clone(),
            backend,
        })
    }

    /// From the local enrolment record alone (no daemon running).
    pub fn from_record(pu_dir: &Path) -> Self {
        match identity::read_record(pu_dir) {
            Ok(Some(record)) => Self {
                machine_id: Some(record.machine_id),
                error: None,
                backend: Some(record.backend),
            },
            Ok(None) => Self::default(),
            Err(error) => Self {
                error: Some(error.to_string()),
                ..Self::default()
            },
        }
    }

    pub fn is_empty(&self) -> bool {
        self.machine_id.is_none() && self.error.is_none()
    }

    /// Adds `machine_id`, `machine_identity_error` and `machine_key_backend`,
    /// each only when known.
    pub fn add_json_fields(&self, object: &mut Map<String, Value>) {
        if let Some(id) = &self.machine_id {
            object.insert("machine_id".into(), json!(id));
        }
        if let Some(error) = &self.error {
            object.insert("machine_identity_error".into(), json!(error));
        }
        if let Some(backend) = self.backend {
            object.insert("machine_key_backend".into(), json!(backend));
        }
    }

    /// `m-… (secure-enclave key)`, or the error.
    pub fn describe(&self) -> Option<String> {
        match (&self.machine_id, &self.error) {
            (Some(id), _) => Some(match self.backend {
                Some(backend) => format!("{id} ({backend} key)"),
                None => id.clone(),
            }),
            (None, Some(error)) => Some(format!("no machine identity: {error}")),
            (None, None) => None,
        }
    }
}

fn local_backend(pu_dir: &Path, machine_id: &str) -> Option<Backend> {
    identity::read_record(pu_dir)
        .ok()
        .flatten()
        .filter(|record| record.machine_id == machine_id)
        .map(|record| record.backend)
}

/// Asks the daemon at `socket` for its health, briefly; `None` if it does not
/// answer.
pub async fn query(socket: &Path, pu_dir: Option<&Path>) -> Option<IdentityView> {
    let reply = tokio::time::timeout(
        HEALTH_TIMEOUT,
        crate::client::send_request(socket, &Request::Health),
    )
    .await
    .ok()?
    .ok()?;
    IdentityView::from_health(&reply, pu_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn health(machine_id: Option<&str>, error: Option<&str>) -> Response {
        Response::HealthReport {
            pid: 1,
            uptime_seconds: 0,
            protocol_version: pu_core::protocol::PROTOCOL_VERSION,
            projects: vec![],
            agent_count: 0,
            machine_id: machine_id.map(str::to_owned),
            machine_identity_error: error.map(str::to_owned),
        }
    }

    #[test]
    fn given_a_local_enrolment_should_show_its_id_and_store() {
        let pu = tempfile::tempdir().unwrap();
        let id = identity::open(pu.path(), identity::BackendChoice::File)
            .unwrap()
            .machine_id();
        let view = IdentityView::from_health(&health(Some(&id), None), Some(pu.path())).unwrap();
        assert_eq!(view.backend, Some(Backend::File));
        assert_eq!(view.describe().unwrap(), format!("{id} (file key)"));
        let mut object = Map::new();
        view.add_json_fields(&mut object);
        assert_eq!(object["machine_id"], id);
        assert_eq!(object["machine_key_backend"], "file");
        assert!(!object.contains_key("machine_identity_error"));
        assert_eq!(IdentityView::from_record(pu.path()), view);
    }

    #[test]
    fn given_another_daemons_id_should_not_borrow_the_local_store() {
        let pu = tempfile::tempdir().unwrap();
        identity::open(pu.path(), identity::BackendChoice::File).unwrap();
        let view =
            IdentityView::from_health(&health(Some("m-aaaaaaaaaaaaaaaa"), None), Some(pu.path()))
                .unwrap();
        assert_eq!(view.backend, None);
        let remote =
            IdentityView::from_health(&health(Some("m-aaaaaaaaaaaaaaaa"), None), None).unwrap();
        assert_eq!(remote.describe().unwrap(), "m-aaaaaaaaaaaaaaaa");
    }

    #[test]
    fn given_an_identity_error_should_report_it() {
        let view = IdentityView::from_health(&health(None, Some("lost")), None).unwrap();
        assert_eq!(view.describe().unwrap(), "no machine identity: lost");
        let mut object = Map::new();
        view.add_json_fields(&mut object);
        assert_eq!(object["machine_identity_error"], "lost");
        assert!(!object.contains_key("machine_id"));
    }

    #[test]
    fn given_an_older_daemon_should_show_nothing() {
        let view = IdentityView::from_health(&health(None, None), None).unwrap();
        assert!(view.is_empty());
        assert_eq!(view.describe(), None);
    }
}
