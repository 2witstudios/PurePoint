//! Who calls this daemon and what they did, as its connections and `pu` ask
//! of it (ROLE-1, ROLE-3).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use pu_core::audit::{AuditLog, Wanted};
use pu_core::protocol::{CallingAgent, PersonAnswer, PersonQuestion, Request, Response};
use pu_core::roles::{Access, Trust};
use pu_core::types::AgentLocation;

use super::Engine;
use crate::audit::{Asked, Entry};
use crate::callers::{Callers, Refusal};
use crate::chat::person::{Gone, WhyGone};
use crate::own_tools::Calling;
use crate::own_tools::person::Ask;
use crate::principal::{Principal, ResolvedProject, TerminalCaller};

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
        if matches!(request, Some(Request::WhoAmI | Request::AppProof)) {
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
                let asked = Asked::new(request, project.as_deref(), None);
                asked.trusted(self.trust_of(&caller.access, request))
            }
        };
        Some(self.agents_audit.asked(Some(caller), asked))
    }

    /// How much whoever has `access` may do with the apps here in `request`,
    /// if that is about them.
    pub(crate) fn trust_of(&self, access: &Access, request: &Request) -> Option<Trust> {
        let Request::OwnToolCall { call } = request else {
            return None;
        };
        self.own_tools().trust_through(access, &call.entry)
    }

    /// Who calls a tool, for one that uses the apps here.
    pub(crate) async fn calling(&self, principal: &Principal) -> Calling {
        let (machine, job) = match principal {
            Principal::Peer(peer) => (Some(peer.member_id()), peer.within.job.clone()),
            _ => (None, self.job_of(principal).await),
        };
        Calling {
            agent: super::own_tools::added_by(principal).await,
            machine: self.machine_name(machine),
            job,
            used: Default::default(),
            answers: crate::audit::Answers::of(&self.agents_audit, principal),
            stopped: Default::default(),
            confirm_first: Default::default(),
            phones: None,
        }
    }

    /// Say in the chat of `agent_id` why a call of it ended.
    pub(crate) async fn say_stopped(&self, agent_id: &str, why: &str) {
        if let Some(chat) = self.live_chat(agent_id) {
            chat.note_stopped(why).await;
        }
    }

    /// Say in the chat of `agent_id` that its tool `entry` asks the person at
    /// the screen of `machine`, so that they can go there, or know why not.
    pub(crate) async fn say_window(
        &self,
        agent_id: &str,
        entry: &str,
        machine: &str,
        window: &crate::own_tools::Window,
    ) {
        if let Some(chat) = self.live_chat(agent_id) {
            chat.note_window(entry, machine, window).await;
        }
    }

    /// What the agent that asks is at: the turn of its chat.
    pub(crate) async fn job_of(&self, principal: &Principal) -> Option<String> {
        let chat = self.live_chat(&principal.agent()?.agent_id)?;
        chat.running_turn().await
    }

    /// Record that a caller was turned away before it could be told apart.
    pub(crate) fn turned_away(&self, request: Option<&Request>, refusal: &Response) {
        let asked =
            request.map_or_else(Asked::unreadable, |request| Asked::new(request, None, None));
        self.agents_audit.asked(None, asked).answered_with(refusal);
    }

    /// From now on, what only the person may ask on this Mac has to come from
    /// the app, which proves it. A daemon that wasn't delivered with one
    /// can't tell, and changes nothing. Called once, at startup.
    #[cfg(target_os = "macos")]
    pub fn want_proof_of_the_app(&self) {
        if let Some(proofs) = crate::app_proof::AppProofs::start() {
            let _ = self.app_proofs.set(proofs);
        }
    }

    /// From now on, what only the person may ask on this PC has to come from
    /// the app that is installed here. A daemon that wasn't installed can't
    /// tell which that is, and changes nothing. Called once, at startup.
    #[cfg(windows)]
    pub fn take_it_from_the_app_alone(&self) {
        match crate::desktop_app::TheApp::here() {
            Some(app) => self.take_it_from(app),
            None => tracing::info!("not installed: the person isn't told by the app"),
        }
    }

    #[cfg(windows)]
    pub(crate) fn take_it_from(&self, app: crate::desktop_app::TheApp) {
        let _ = self.the_app.set(app);
    }

    /// Whether `request`, which seems to come from the person, has to come
    /// from the app, and does: `program` is what the caller runs. The refusal,
    /// if it doesn't.
    #[cfg(windows)]
    pub(crate) fn told_by_the_app(
        &self,
        program: Result<&std::path::Path, crate::win_proc::NotHeld>,
        request: &Request,
    ) -> Result<bool, Box<Response>> {
        let Some(app) = self.the_app.get() else {
            return Ok(false);
        };
        if !self.the_app_proves(request) {
            return Ok(false);
        }
        let Err(refusal) = app.asks(program, request) else {
            return Ok(true);
        };
        self.turned_away(Some(request), &refusal);
        Err(refusal)
    }

    #[cfg(all(test, unix))]
    pub(crate) fn want_proofs(&self, proofs: Arc<crate::app_proof::AppProofs>) {
        assert!(self.app_proofs.set(proofs).is_ok());
    }

    /// Whether `line`, which says `request` and seems to come from the
    /// person, may be answered: the refusal, if the app has to prove it.
    /// `proving` is what its connection has to prove already. Whether it was
    /// proved: what only then may be done is looked at again as it is done.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) async fn proven(
        &self,
        proving: &mut Option<crate::app_proof::Proving>,
        line: &str,
        request: &Request,
    ) -> Result<bool, Box<Response>> {
        match self.app_proofs.get() {
            Some(proofs) if self.the_app_proves(request) => {
                let refused = self
                    .agents_audit
                    .asked(None, Asked::new(request, None, None));
                let taken = proofs.take(proving, line, request, refused).await;
                taken.map(|()| true)
            }
            _ => Ok(false),
        }
    }

    /// Put a tool's question to the person, in the chat of `agent_id`, which
    /// called it here. Withdrawn once nobody waits for the answer: `why`, if
    /// whoever drops this knows.
    pub(crate) async fn ask_the_person(&self, agent_id: &str, ask: Ask, why: WhyGone) {
        let Ask {
            question,
            mut answer,
            kept,
        } = ask;
        let machine = self.machine_name(None);
        // The question is dropped before what follows a branch runs, so it is
        // said in the branch why.
        let over = async {
            answer.closed().await;
            if self.own_tools().never_asks() {
                let _ = why.set(Gone::NeverAsks);
            }
        };
        let said = tokio::select! {
            said = self.answer_of_the_person(agent_id, &question, &machine, Arc::clone(&why)) => said,
            () = over => return,
        };
        let _ = answer.send(said);
        if !matches!(said, PersonAnswer::Always | PersonAnswer::Never) {
            return;
        }
        let Some(chat) = self.live_chat(agent_id) else {
            return;
        };
        // The chat hears of it also when the call is over by then.
        tokio::spawn(async move {
            let kept = kept.await.is_ok_and(|kept| kept == said);
            chat.note_for_good(&question, said, kept).await;
        });
    }

    /// Whether a question that a phone answers with a signature can be put to
    /// the person for `principal`: it has a chat here.
    pub(crate) fn has_a_chat(&self, principal: &Principal) -> bool {
        let agent = principal.agent();
        agent.is_some_and(|agent| self.live_chat(&agent.agent_id).is_some())
    }

    /// Put a question to the person's phones, in the chat of `agent_id`, which
    /// called the tool on `machine`.
    pub(crate) async fn ask_the_phones(
        &self,
        agent_id: &str,
        ask: crate::own_tools::signed::Ask,
        machine: &str,
    ) {
        let Some(chat) = self.live_chat(agent_id) else {
            return;
        };
        chat.ask_signed(ask, machine).await;
    }

    /// What the person says to `question`, about something on `machine`.
    pub(crate) async fn answer_of_the_person(
        &self,
        agent_id: &str,
        question: &PersonQuestion,
        machine: &str,
        why: WhyGone,
    ) -> PersonAnswer {
        match self.live_chat(agent_id) {
            Some(chat) => chat.ask_person(question, machine, why).await,
            None => PersonAnswer::Nobody,
        }
    }

    /// This machine's ID in the mesh, if it is in one.
    pub(crate) fn own_member_id(&self) -> Option<String> {
        let store = self.mesh_store_if_any()?;
        let me = store.own_member(crate::audit::now()).ok().flatten()?;
        Some(me.member_id)
    }

    /// What the computer or phone that `principal` uses is called.
    pub(crate) fn device_of(&self, principal: &Principal) -> String {
        let Some(member) = principal.peer_member_id() else {
            return self.machine_name(None);
        };
        let policy = self.mesh_policy();
        let entry = policy.as_ref().and_then(|policy| policy.member(member));
        entry.map_or_else(|| member.to_owned(), |entry| entry.name.clone())
    }

    /// What the mesh member `member`, or this machine, is called.
    pub(crate) fn machine_name(&self, member: Option<&str>) -> String {
        let id = match member {
            Some(member) => self.resolve_member(member).ok(),
            None => self.own_member_id(),
        };
        let policy = self.mesh_policy();
        let named = id
            .as_deref()
            .and_then(|id| policy.as_ref()?.member(id))
            .map(|member| member.name.clone());
        named.unwrap_or_else(|| match member {
            Some(member) => member.to_owned(),
            None => super::mesh::computer_name(),
        })
    }

    /// Who was behind `run_id`, if an earlier daemon had it: a terminal that
    /// the person or another member opened. Refused for an agent's, whose run
    /// is over, and for one that nothing is known of any more.
    pub(crate) async fn earlier_run(&self, run_id: &str) -> Option<Result<Principal, Refusal>> {
        let state = (self.engine_state()).filter(|_| self.callers.never_had(run_id))?;
        let id = run_id.to_owned();
        let run = state.call(move |conn| crate::engine_state::get_run(conn, &id));
        let run = run.await.ok()??;
        let terminal = self.terminal_of(&run.agent_id).await;
        Some(
            terminal
                .map(Principal::Terminal)
                .ok_or_else(crate::callers::old_shell),
        )
    }

    /// The terminal `id`, unless an agent opened it.
    async fn terminal_of(&self, id: &str) -> Option<TerminalCaller> {
        let (root, _) = self.resolve_agent(id, None).await.ok()?;
        let manifest = self.read_manifest_async(&root?).await.ok()?;
        let (AgentLocation::Root(agent) | AgentLocation::Worktree { agent, .. }) =
            manifest.find_agent(id)?;
        let by_an_agent = agent.started_by.first();
        let is_one =
            agent.agent_type == "terminal" && !by_an_agent.is_some_and(|by| by.starts_with("ag-"));
        is_one.then(|| TerminalCaller {
            agent_id: Some(id.to_owned()),
            started_by: agent.started_by.clone(),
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
