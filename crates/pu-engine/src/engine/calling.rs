//! Who calls this daemon and what they did, as its connections and `pu` ask
//! of it (ROLE-1, ROLE-3).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use pu_core::audit::{AuditLog, Wanted};
use pu_core::protocol::{CallingAgent, Request, Response};
use pu_core::types::AgentLocation;

use super::Engine;
use crate::audit::{Asked, Entry};
use crate::callers::Callers;
use crate::principal::{Principal, ResolvedProject};

/// How long a reader waits for lines that are still being written.
const WRITTEN_WITHIN: Duration = Duration::from_secs(2);
/// The most entries one answer holds.
const MOST_ENTRIES: u32 = 5_000;

impl Engine {
    /// Keep the log of what agents do in `pu_dir`. Called once, at startup.
    pub fn init_agents_audit(&self, pu_dir: &Path) {
        self.agents_audit.open(AuditLog::agents(pu_dir));
    }

    pub(crate) fn callers(&self) -> &Arc<Callers> {
        &self.callers
    }

    pub(crate) fn roles(&self) -> &crate::roles::Roles {
        &self.roles
    }

    /// Start the audit line of `request`, or of a line that is none, which is
    /// for the mesh member `machine` if one is given. `None` for the person:
    /// their own requests are not recorded.
    pub(crate) async fn asked(
        &self,
        principal: &Principal,
        request: Option<&Request>,
        machine: Option<&str>,
    ) -> Option<Entry> {
        let caller = principal.agent()?;
        // `pu mcp` starting: it does nothing yet.
        if matches!(request, Some(Request::WhoAmI)) {
            return None;
        }
        let asked = match request {
            None => Asked::unreadable(),
            // Another machine's projects mean nothing here.
            Some(request) if machine.is_some() => Asked::new(request, None, machine),
            // Before it runs: a killed agent no longer names its project.
            Some(request) => {
                let project = match self.project_of(request).await {
                    ResolvedProject::Id(id) => Some(id),
                    _ => None,
                };
                Asked::new(request, project.as_deref(), None)
            }
        };
        Some(self.agents_audit.asked(Some(caller), asked))
    }

    /// Record that a caller was turned away before it could be told apart.
    pub(crate) fn turned_away(&self, request: Option<&Request>, refusal: &Response) {
        let asked =
            request.map_or_else(Asked::unreadable, |request| Asked::new(request, None, None));
        self.agents_audit.asked(None, asked).answered_with(refusal);
    }

    /// Whether an earlier daemon had `run_id`, as an agent's. Not a terminal
    /// that the person opened.
    pub(crate) async fn was_an_agents(&self, run_id: &str) -> bool {
        let Some(state) = self
            .engine_state()
            .filter(|_| self.callers.never_had(run_id))
        else {
            return false;
        };
        let id = run_id.to_owned();
        let run = state.call(move |conn| crate::engine_state::get_run(conn, &id));
        let Ok(Some(run)) = run.await else {
            return false;
        };
        let Ok((Some(root), _)) = self.resolve_agent(&run.agent_id, None).await else {
            return true;
        };
        let Ok(manifest) = self.read_manifest_async(&root).await else {
            return true;
        };
        let agent = manifest.find_agent(&run.agent_id);
        agent.is_none_or(|found| {
            let (AgentLocation::Root(agent) | AgentLocation::Worktree { agent, .. }) = found;
            let by_an_agent = agent.started_by.first();
            agent.agent_type != "terminal" || by_an_agent.is_some_and(|by| by.starts_with("ag-"))
        })
    }

    pub(super) fn who_am_i(&self, principal: &Principal) -> Response {
        let agent = principal.agent().map(|agent| CallingAgent {
            agent_id: agent.agent_id.clone(),
            run_id: agent.run_id.clone(),
            project_root: agent.project_root.clone(),
            started_by: agent.started_by.clone(),
            has_tools: self.callers.has_tools(&agent.agent_id),
            role: agent.access.role.clone(),
            permissions: agent.access.permissions.clone(),
        });
        Response::Caller { agent }
    }

    /// Both logs, as one.
    pub(super) async fn read_audits(
        &self,
        about: Option<String>,
        since: Option<i64>,
        limit: u32,
    ) -> Response {
        let limit = limit.min(MOST_ENTRIES) as usize;
        tokio::join!(
            self.agents_audit.written(WRITTEN_WITHIN),
            self.mesh_audit_written(WRITTEN_WITHIN),
        );
        let mesh = self.mesh_store_if_any().map(|store| store.audit_log());
        let logs = [self.agents_audit.log(), mesh];
        let read = tokio::task::spawn_blocking(move || {
            let wanted = Wanted {
                about: about.as_deref(),
                since,
            };
            let (mut entries, mut more) = (Vec::new(), false);
            for log in logs.into_iter().flatten() {
                let (found, left_out) = log.read(&wanted, limit)?;
                entries.extend(found);
                more |= left_out;
            }
            entries.sort_by_key(|entry| entry.at);
            let too_many = entries.len().saturating_sub(limit);
            entries.drain(..too_many);
            Ok::<_, std::io::Error>((entries, more || too_many > 0))
        });
        match read.await.map_err(std::io::Error::other).flatten() {
            Ok((entries, more)) => Response::Audit { entries, more },
            Err(error) => Response::error(
                "AUDIT_UNREADABLE",
                format!("the audit can't be read: {error}"),
            ),
        }
    }
}
