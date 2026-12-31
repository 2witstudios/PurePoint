//! What each agent may do here (ROLE-6).
//!
//! An agent's [`Access`] is settled when it is created, from its role's file
//! and from whoever starts it, and kept in the daemon's database. Neither a
//! changed role file nor a changed manifest alters it afterwards. An agent
//! without a row has everything; one whose manifest entry names a role and
//! that has no row is not opened, as nobody knows any more what it was given.

mod confine;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use pu_core::conversation::{ConversationAction, is_person_only};
use pu_core::protocol::{
    BrowserOp, Permission, Request, Response, RoleApprover, RoleInfo, operations,
};
use pu_core::roles::{self, Access, Found, Role, RolePlace, Trust, Who};
use rusqlite::OptionalExtension as _;
use sha2::{Digest as _, Sha256};

use crate::callers::Refusal;
use crate::engine::Engine;
use crate::engine_state::{EngineState, StateError, now_ms};
use crate::own_tools::RoleApproval;
use crate::principal::{AgentCaller, Launcher, Principal};

pub(crate) use confine::{gate, git_env};

/// The error code of what an agent's role doesn't allow.
pub const ROLE_REFUSED: &str = "ROLE_REFUSED";
/// The error code of what only the person can do.
pub const PERSON_ONLY: &str = "PERSON_ONLY";
/// The error code of a role that the person has not approved as it is now.
pub const ROLE_NOT_APPROVED: &str = "ROLE_NOT_APPROVED";
/// The error code of a role that isn't there or can't be used.
pub const ROLE_INVALID: &str = "ROLE_INVALID";

/// The access of every agent that has less than everything, and the roles
/// the person approved.
#[derive(Debug, Default)]
pub(crate) struct Roles {
    state: OnceLock<EngineState>,
    /// `None`: what is stored for it can't be read.
    limited: Mutex<HashMap<String, Option<Arc<Access>>>>,
    /// Held while the person's choice for a role is written into its file.
    choosing: tokio::sync::Mutex<()>,
}

fn unsaved(error: &StateError) -> Response {
    Response::error(
        "STATE_ERROR",
        format!("can't keep the agent's role: {error}"),
    )
}

impl Roles {
    fn limited(&self) -> MutexGuard<'_, HashMap<String, Option<Arc<Access>>>> {
        self.limited.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Read what earlier daemons kept in `state`, and keep it there from now
    /// on. Called once, before the daemon answers anyone.
    pub(crate) async fn open(&self, state: EngineState) -> Result<(), StateError> {
        let rows = state
            .call(|conn| {
                let mut statement = conn.prepare("SELECT agent_id, access FROM agent_access")?;
                let rows = statement
                    .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect::<Result<Vec<(String, String)>, _>>()?;
                Ok(rows)
            })
            .await?;
        let mut noted = Vec::new();
        for (agent, access) in rows {
            let read = serde_json::from_str::<Access>(&access).inspect_err(
                |error| tracing::error!(%agent, %error, "an agent's role can't be read"),
            );
            let access = read.ok().map(|mut access| {
                // From before anybody noted who is above an agent.
                if access.note_who() {
                    noted.push((agent.clone(), access.clone()));
                }
                Arc::new(access)
            });
            self.limited().insert(agent, access);
        }
        let noted = noted.into_iter().map(|(agent, access)| {
            let row = serde_json::to_string(&access).map_err(StateError::from)?;
            Ok((agent, row))
        });
        let noted = noted.collect::<Result<Vec<_>, StateError>>()?;
        if !noted.is_empty() {
            let save = state.call(move |conn| {
                let mut save =
                    conn.prepare("UPDATE agent_access SET access = ?2 WHERE agent_id = ?1")?;
                for (agent, row) in noted {
                    save.execute([agent, row])?;
                }
                Ok(())
            });
            save.await?;
        }
        let _ = self.state.set(state);
        Ok(())
    }

    /// `agent_id` was just made with `access`, for good. Called before
    /// anything of it can run.
    pub(crate) async fn give(&self, agent_id: &str, access: &Arc<Access>) -> Result<(), Response> {
        if access.is_full() {
            return Ok(());
        }
        if let Some(state) = self.state.get() {
            let row = serde_json::to_string(&**access).map_err(|error| {
                Response::error("INTERNAL_ERROR", format!("can't write the role: {error}"))
            })?;
            let id = agent_id.to_owned();
            state
                .call(move |conn| {
                    conn.execute(
                        "INSERT INTO agent_access (agent_id, access, given_at) VALUES (?1, ?2, ?3)",
                        rusqlite::params![id, row, now_ms()],
                    )?;
                    Ok(())
                })
                .await
                .map_err(|error| unsaved(&error))?;
        }
        self.limited()
            .insert(agent_id.to_owned(), Some(Arc::clone(access)));
        Ok(())
    }

    /// The access of `agent_id`, whose manifest entry names `role` and those
    /// it was `started_by`.
    pub(crate) fn of(
        &self,
        agent_id: &str,
        role: Option<&str>,
        started_by: &[String],
    ) -> Result<Arc<Access>, Refusal> {
        match (self.limited().get(agent_id), role) {
            (Some(Some(access)), _) => Ok(Arc::clone(access)),
            // Whoever started it had everything too.
            (None, None) => {
                let phone = |by: &String| pu_core::mesh::is_device(by);
                let person = started_by.first().is_none_or(phone);
                // Behind a phone comes the computer that passed it on.
                let asked = started_by.iter().find(|by| !by.starts_with("ag-"));
                let machine = asked.filter(|by| pu_core::mesh::is_computer(by)).cloned();
                let above = machine.map_or(Who::NoRole, |machine| Who::NoRoleOn { machine });
                Ok(Arc::new(Access::without_a_role((!person).then_some(above))))
            }
            (Some(None), _) | (None, Some(_)) => Err(Box::new(Response::error(
                ROLE_INVALID,
                format!(
                    "what the agent {agent_id} may do was kept by PurePoint and is gone, so it stays closed: start a new one"
                ),
            ))),
        }
    }

    /// The agent is gone for good.
    pub(crate) async fn forget(&self, agent_id: &str) {
        if self.limited().remove(agent_id).is_none() {
            return;
        }
        let Some(state) = self.state.get() else {
            return;
        };
        let id = agent_id.to_owned();
        let removed = state.call(move |conn| {
            conn.execute("DELETE FROM agent_access WHERE agent_id = ?1", [id])?;
            Ok(())
        });
        if let Err(error) = removed.await {
            tracing::warn!(%agent_id, %error, "a removed agent's role stays in the database");
        }
    }

    /// What the person approved of the name of `role`: its file as it was.
    pub(crate) async fn approved(
        &self,
        root: &str,
        role: &Found,
    ) -> Result<Option<String>, Response> {
        if role.place == RolePlace::BuiltIn {
            return Ok(Some(role.content.clone()));
        }
        let Some(state) = self.state.get() else {
            return Ok(None);
        };
        let (root, name) = (place(root, role), role.name.clone());
        state
            .call(move |conn| {
                let content = conn.query_row(
                    "SELECT content FROM approved_roles WHERE root = ?1 AND name = ?2",
                    [root, name],
                    |row| row.get(0),
                );
                Ok(content.optional()?)
            })
            .await
            .map_err(|error| unsaved(&error))
    }

    /// What the role `name` allows in the project at `project_root`, cut down
    /// by nobody. Only as the person approved it: its file may be anything.
    pub(crate) async fn uncut(&self, project_root: &str, name: &str) -> Result<Access, Response> {
        let role = find(project_root, name).await?;
        if self.approved(project_root, &role).await?.as_ref() != Some(&role.content) {
            return Err(Response::error(
                ROLE_NOT_APPROVED,
                format!("the person has not approved the role `{name}` as its file is now"),
            ));
        }
        let parsed = Role::parse(&role.content).map_err(|error| {
            Response::error(ROLE_INVALID, format!("the role `{name}`: {error}"))
        })?;
        Ok(parsed.within(Who::role_here(name), &Access::full()))
    }

    /// `request` as another computer has to get it from `caller`: with what
    /// `caller` may do, or the approvals here, when either matters there. A
    /// daemon too old to know roles refuses it, and never starts an agent
    /// that has more than it should. `job` is the turn that `caller` is in, and
    /// `here` this computer's ID, whose roles they are. `access` is what
    /// `caller` may do by now.
    pub(crate) async fn sent(
        &self,
        caller: &Principal,
        access: &Access,
        request: Request,
        job: Option<String>,
        here: Option<&str>,
    ) -> Result<Request, Response> {
        let names_roles = match carried(&request) {
            Request::Spawn { role, .. } => role.is_some(),
            _ => false,
        };
        let starts_many = matches!(carried(&request), Request::RunSwarm { .. });
        let approved = match self.state.get() {
            Some(state) if names_roles || starts_many => state
                .call(|conn| {
                    let mut all = conn.prepare("SELECT DISTINCT content FROM approved_roles")?;
                    let all = all.query_map([], |row| row.get::<_, String>(0))?;
                    let all = all.map(|content| content.map(|content| digest(&content)));
                    Ok(all.collect::<Result<Vec<String>, _>>()?)
                })
                .await
                .map_err(|error| unsaved(&error))?,
            _ => Vec::new(),
        };
        let agent = match carried(&request) {
            Request::OwnToolSave { .. }
            | Request::OwnToolsBringIn { .. }
            | Request::OwnToolCall { .. } => crate::engine::own_tools::added_by(caller).await,
            // It cuts off Claude's turn only for the person. An agent can
            // type in a terminal here, so one counts as an agent there too.
            Request::ConversationSubmitSteered { .. }
            | Request::ConversationSteer { .. }
            | Request::ConversationSteerTracked { .. } => match caller {
                Principal::Terminal(terminal) => Some(terminal.as_an_agent()),
                _ => crate::engine::own_tools::added_by(caller).await,
            },
            _ => None,
        };
        // Said only where it matters: a daemon too old to know it still
        // takes everything else.
        let person = caller.is_the_person() && answers_for_the_person(&request);
        let asks =
            caller.agent().is_some() && matches!(carried(&request), Request::OwnToolCall { .. });
        let nothing_to_say = access.is_full() && !names_roles && approved.is_empty();
        if nothing_to_say && agent.is_none() && !person && !asks {
            return Ok(request);
        }
        // Whose roles they are matters where a rule can be kept for one. What
        // is there of older daemons takes everything else without it.
        let matters = access.chain.iter().any(roles::Link::limits)
            || matches!(carried(&request), Request::OwnToolCall { .. })
            || operations::operation(&request).needs == Some(Permission::Start);
        let mut access = access.clone();
        match matters {
            true => here.into_iter().for_each(|here| access.told_by(here)),
            false => access.chain.clear(),
        }
        Ok(Request::Within {
            access,
            agent,
            approved,
            person,
            asks,
            plans: asks,
            signs: false,
            job: job.filter(|_| asks),
            request: Box::new(request),
        })
    }

    /// The person approved `role` as it is. That replaces what they approved
    /// of that name before.
    pub(crate) async fn approve(&self, root: &str, role: &Found) -> Result<(), Response> {
        let state = self.state.get().ok_or_else(|| {
            Response::error(
                "STATE_ERROR",
                "this daemon keeps nothing, so no approval either",
            )
        })?;
        let (root, name, content) = (place(root, role), role.name.clone(), role.content.clone());
        state
            .call(move |conn| {
                conn.execute(
                    "INSERT OR REPLACE INTO approved_roles (root, name, content, approved_at)
                     VALUES (?1, ?2, ?3, ?4)",
                    rusqlite::params![root, name, content, now_ms()],
                )?;
                Ok(())
            })
            .await
            .map_err(|error| unsaved(&error))
    }

    /// Nothing of the name of `role` is approved any more.
    async fn withdraw(&self, root: &str, role: &Found) -> Result<(), Response> {
        let Some(state) = self.state.get() else {
            return Ok(());
        };
        let (root, name) = (place(root, role), role.name.clone());
        state
            .call(move |conn| {
                conn.execute(
                    "DELETE FROM approved_roles WHERE root = ?1 AND name = ?2",
                    [root, name],
                )?;
                Ok(())
            })
            .await
            .map_err(|error| unsaved(&error))
    }
}

/// Which roles an approval is for: a project's, or this machine's.
fn place(root: &str, role: &Found) -> String {
    match role.place {
        RolePlace::Project => root.to_owned(),
        RolePlace::Machine | RolePlace::BuiltIn => String::new(),
    }
}

/// What an approval names: these very contents.
pub(crate) fn digest(content: &str) -> String {
    let digest = Sha256::digest(content.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// The access of an agent that `by` starts in the role `name`, or without
/// naming one. `same` when it only is a terminal of theirs.
pub(crate) async fn settle(
    kept: &Roles,
    project_root: &str,
    name: Option<&str>,
    by: &Launcher,
    same: bool,
    lowerings: u64,
) -> Result<Arc<Access>, Response> {
    let above = &*by.above();
    if same {
        return match name {
            None => Ok(Arc::clone(&by.access)),
            Some(_) => Err(Response::error(
                ROLE_INVALID,
                "a terminal has no role: it is its owner's",
            )),
        };
    }
    let wanted = name.unwrap_or(&above.role);
    if !above.may_start(wanted) {
        return Err(cannot_start(above, wanted));
    }
    let Some(name) = name else {
        return Ok(Arc::new(above.starts()));
    };
    let role = find(project_root, name).await?;
    let approved = &by.approved;
    let there = approved.digests.contains(&digest(&role.content));
    let counts = there && approved.confirm_first.is_none();
    if !counts && kept.approved(project_root, &role).await?.as_ref() != Some(&role.content) {
        let first = approved.confirm_first.as_ref().filter(|_| there);
        return Err(Response::error(
            ROLE_NOT_APPROVED,
            match first {
                None => format!("the person has not approved the role `{name}` as its file is now"),
                Some(first) => format!(
                    "the person approved the role `{name}` on the machine you are on, which doesn't count here yet, and only they can change that. Tell them: {first}"
                ),
            },
        ));
    }
    let parsed = Role::parse(&role.content)
        .map_err(|error| Response::error(ROLE_INVALID, format!("the role `{name}`: {error}")))?;
    let who = Who::Role {
        name: name.to_owned(),
        project: Some(place(project_root, &role)).filter(|root| !root.is_empty()),
        machine: None,
    };
    let mut access = parsed.within(who, above);
    if let Some(own) = access.chain.first_mut() {
        own.as_of = lowerings;
    }
    Ok(Arc::new(access))
}

impl Engine {
    pub(crate) async fn handle_role_list(&self, project_root: &str) -> Response {
        let root = project_root.to_owned();
        let found =
            tokio::task::spawn_blocking(move || roles::list(Some(std::path::Path::new(&root))));
        let found = match found.await {
            Ok(found) => found,
            Err(error) => return Response::error("INTERNAL_ERROR", error.to_string()),
        };
        // The list is no less right without them.
        let by_agents = self.own_tools().role_approvals().unwrap_or_default();
        let mut listed = Vec::with_capacity(found.len());
        for role in found {
            let approved = match self.roles().approved(project_root, &role).await {
                Ok(approved) => approved,
                Err(error) => return error,
            };
            let parsed = Role::parse(&role.content);
            let digest = digest(&role.content);
            let at = place(project_root, &role);
            let is_approved = approved.as_ref() == Some(&role.content);
            let by = by_agents.iter().find(|by| {
                is_approved && by.digest == digest && by.name == role.name && by.root == at
            });
            let level = parsed.as_ref().map_or(Some(Trust::Off), computer_level);
            let path = role.path(Some(std::path::Path::new(project_root)));
            let path = path.map(|path| path.display().to_string());
            let left_out = parsed.is_ok().then(|| roles::left_out(&role.content));
            let left_out = left_out.flatten().map(|why| match &path {
                Some(path) => format!("{path}, {why}"),
                None => why,
            });
            listed.push(RoleInfo {
                digest,
                approved_by: by.map(|by| approver(by, level)),
                path,
                left_out,
                rules: (parsed.iter().filter_map(|role| role.computer.as_ref()))
                    .flat_map(|computer| computer.rules.iter().map(Into::into))
                    .collect(),
                name: role.name,
                place: role.place,
                problem: parsed.as_ref().err().cloned(),
                role: parsed.ok(),
                approved: is_approved,
                approved_before: approved.filter(|before| *before != role.content),
                content: role.content,
            });
        }
        Response::RoleList { roles: listed }
    }

    pub(crate) async fn handle_role_approve(
        &self,
        principal: &Principal,
        project_root: &str,
        name: &str,
        seen: &str,
    ) -> Response {
        let agent = principal.agent();
        let may = || match agent {
            _ if principal.is_the_person() => Ok(()),
            Some(agent) if self.stands_in(agent)? => Ok(()),
            _ => Err(Box::new(not_the_person())),
        };
        if let Err(refused) = may() {
            return *refused;
        }
        // Each replaces what was approved before, and what is said of that.
        let _one = self.roles().choosing.lock().await;
        // The person may have turned it off while another was approved.
        if let Err(refused) = may() {
            return *refused;
        }
        let role = match find(project_root, name).await {
            Ok(role) => role,
            Err(error) => return error,
        };
        if digest(&role.content) != seen {
            return Response::error(
                "ROLE_CHANGED",
                format!("the role `{name}` changed since you looked at it: look again"),
            );
        }
        if let Err(error) = Role::parse(&role.content) {
            return Response::error(ROLE_INVALID, format!("the role `{name}`: {error}"));
        }
        let approved = match agent {
            None => self.approve_for_the_person(project_root, &role).await,
            Some(agent) => self.approve_by(agent, project_root, &role).await,
        };
        if let Err(refused) = approved {
            return refused;
        }
        let by = agent.map_or("the person", |agent| &agent.agent_id);
        tracing::info!(%by, %name, digest = %seen, place = ?role.place, "a role was approved");
        Response::Ok
    }

    async fn approve_for_the_person(&self, root: &str, role: &Found) -> Result<(), Response> {
        self.roles().approve(root, role).await?;
        let at = place(root, role);
        let forget = |by: &mut Vec<RoleApproval>| by.retain(|by| !is_of(by, &at, &role.name));
        if let Err(error) = self.own_tools().change_role_approvals(forget) {
            tracing::warn!(?error, "could not note that the person approved a role");
        }
        Ok(())
    }

    /// `agent` approves `role` for a person who chose never to be asked. That
    /// is written down first, so that they can see it beside the role.
    async fn approve_by(
        &self,
        agent: &AgentCaller,
        root: &str,
        role: &Found,
    ) -> Result<(), Response> {
        let before = self.roles().approved(root, role).await?;
        if before.as_ref() == Some(&role.content) {
            return Ok(());
        }
        let at = place(root, role);
        let had = before.as_deref().map(digest);
        let by = RoleApproval {
            root: at.clone(),
            name: role.name.clone(),
            digest: digest(&role.content),
            agent: agent.agent_id.clone(),
            agent_name: crate::engine::agent_name(&agent.agent_id, &agent.project_root),
            at: now_ms() / 1000,
            level_of_person: before
                .and_then(|before| Role::parse(&before).ok())
                .and_then(|before| computer_level(&before)),
        };
        let note = |all: &mut Vec<RoleApproval>| {
            let mut by = by;
            // What is approved now stays, in case this doesn't go through.
            all.retain(|it| !is_of(it, &at, &by.name) || Some(&it.digest) == had.as_ref());
            if let Some(last) = all.iter().find(|it| is_of(it, &at, &by.name)) {
                by.level_of_person = last.level_of_person;
            }
            all.push(by);
        };
        let noted = self.own_tools().change_role_approvals(note);
        noted.map_err(|refused| *refused)?;
        self.roles().approve(root, role).await
    }

    /// The person chose `trust` for the role `name`, as they saw it.
    pub(crate) async fn handle_role_trust_set(
        &self,
        principal: &Principal,
        (project_root, name, seen): (&str, &str, &str),
        trust: Option<Trust>,
    ) -> Response {
        if !principal.is_the_person() {
            return not_the_persons_choice();
        }
        // Two at once would each write the file as they read it.
        let _one = self.roles().choosing.lock().await;
        match self.set_role_trust((project_root, name, seen), trust).await {
            Ok(()) => self.handle_role_list(project_root).await,
            Err(refused) => refused,
        }
    }

    async fn set_role_trust(
        &self,
        (project_root, name, seen): (&str, &str, &str),
        trust: Option<Trust>,
    ) -> Result<(), Response> {
        let invalid = |error| Response::error(ROLE_INVALID, format!("the role `{name}`: {error}"));
        let role = find(project_root, name).await?;
        let Some(path) = role.path(Some(std::path::Path::new(project_root))) else {
            return Err(invalid("it is built in, so nobody can change it".into()));
        };
        if digest(&role.content) != seen {
            return Err(Response::error(
                "ROLE_CHANGED",
                format!("the role `{name}` changed since you looked at it: look again"),
            ));
        }
        // The rest of what they approve with it, they approved before.
        if self.roles().approved(project_root, &role).await?.as_ref() != Some(&role.content) {
            return Err(Response::error(
                ROLE_NOT_APPROVED,
                format!("the role `{name}` changed since you approved it: look at that first"),
            ));
        }
        let had = Role::parse(&role.content).map_err(invalid)?.computer;
        let had = had.and_then(|it| it.level).unwrap_or(Trust::Full);
        let content = roles::with_level(&role.content, trust).map_err(invalid)?;
        let who = Who::Role {
            name: name.to_owned(),
            project: Some(place(project_root, &role)).filter(|root| !root.is_empty()),
            machine: None,
        };
        // First the approval goes, then the lower level counts, then the file
        // is written: whatever fails, no agent that runs has more than was
        // chosen, and none that has heard of it starts with what the file said.
        let level = trust.unwrap_or(Trust::Full);
        let mut then = "";
        if level < had {
            self.roles().withdraw(project_root, &role).await?;
            let lowered = self.own_tools().lower_role(who, level);
            lowered.map_err(|refused| *refused)?;
            then = ". Agents that run are held to what you chose, and none can start in this role: its file still has the level from before, so change that before you approve it again";
        }
        if content != role.content {
            let (before, text) = (role.content.clone(), content.clone());
            let write = tokio::task::spawn_blocking(move || {
                // A link stays one. What it leads to by now is what they saw,
                // or nothing is written.
                let path = pu_core::canon::canonicalize(&path)?;
                let same = roles::read(&path)? == before;
                if same {
                    pu_core::private_fs::write_file(&path, text.as_bytes())?;
                }
                Ok::<_, std::io::Error>(same)
            });
            let written = write.await.unwrap_or_else(|error| Err(error.into()));
            let written = written.map_err(|error| {
                let told = format!("can't write the role `{name}`: {error}{then}");
                Response::error("IO_ERROR", told)
            })?;
            if !written {
                let told = format!("the role `{name}` changed just now: look again{then}");
                return Err(Response::error("ROLE_CHANGED", told));
            }
            self.approve_for_the_person(project_root, &Found { content, ..role })
                .await?;
        }
        tracing::info!(%name, %level, "the person chose what agents in a role may do with the apps");
        Ok(())
    }
}

/// The most that `role` allows with the apps. `None`: what the computer does.
fn computer_level(role: &Role) -> Option<Trust> {
    role.computer.as_ref()?.level
}

fn is_of(approval: &RoleApproval, root: &str, name: &str) -> bool {
    approval.root == root && approval.name == name
}

/// `by` as it is shown beside a role that allows `level` now.
fn approver(by: &RoleApproval, level: Option<Trust>) -> RoleApprover {
    let raised = |had: &Trust| level.is_none_or(|level| level > *had);
    RoleApprover {
        agent: by.agent.clone(),
        agent_name: by.agent_name.clone(),
        at: by.at,
        raised_from: by.level_of_person.filter(raised),
    }
}

async fn find(project_root: &str, name: &str) -> Result<Found, Response> {
    let (root, wanted) = (project_root.to_owned(), name.to_owned());
    let found = tokio::task::spawn_blocking(move || {
        roles::find(Some(std::path::Path::new(&root)), &wanted)
    });
    match found.await {
        Ok(Ok(Some(found))) => Ok(found),
        Ok(Ok(None)) => Err(Response::error(
            "ROLE_NOT_FOUND",
            format!("there is no role `{name}`"),
        )),
        Ok(Err(error)) => Err(Response::error(ROLE_INVALID, error)),
        Err(error) => Err(Response::error("INTERNAL_ERROR", error.to_string())),
    }
}

fn cannot_start(above: &Access, wanted: &str) -> Response {
    if !above.allows(Permission::Start) {
        return refuse(above, Permission::Start);
    }
    let may: Vec<_> = above
        .may_start
        .iter()
        .flatten()
        .map(String::as_str)
        .collect();
    let may = match may.as_slice() {
        [] => "none".to_owned(),
        names => format!("`{}`", names.join("`, `")),
    };
    Response::error(
        ROLE_REFUSED,
        format!(
            "the role `{}` can't start an agent as `{wanted}`; it may start: {may}",
            above.role
        ),
    )
}

pub(crate) fn refuse(access: &Access, needs: Permission) -> Response {
    Response::error(
        ROLE_REFUSED,
        format!(
            "the role `{}` doesn't have the permission `{needs}`. Ask the agent or person who started you to do this",
            access.role
        ),
    )
}

/// Whether `agent` may ask for `request` at all, by what the request itself
/// says. What depends on whom it is about is up to its handler. `stands_in`:
/// it is asked here, and [`Engine::stands_in`] says so of the agent.
pub(crate) fn check(
    agent: &AgentCaller,
    request: &Request,
    stands_in: bool,
) -> Result<(), Refusal> {
    let access = &agent.access;
    if let Some(refusal) = only_the_person(request)
        && !(stands_in && is_let_do(request))
    {
        return Err(Box::new(refusal));
    }
    if let Some(needs) = operations::operation(request).needs {
        has(access, needs)?;
    }
    for also in also_needs(agent, request) {
        has(access, also)?;
    }
    if answers_itself(agent, request) {
        return Err(Box::new(Response::error(
            ROLE_REFUSED,
            "an agent can't answer its own questions, approve its own plan or change what it is asked approval for: someone else has to",
        )));
    }
    // In PurePoint's browser an agent has the person's own sign-ins.
    if matches!(
        carried(request),
        Request::OwnToolSignIn { .. } | Request::OwnToolSignedIn { .. }
    ) {
        return Err(Box::new(Response::error(
            ROLE_REFUSED,
            "only the person can sign in to a tool: ask them to, in PurePoint under Agents & skills › Tools",
        )));
    }
    if access.is_confined()
        && let Some(what) = breaks_out(agent, request)
    {
        return Err(Box::new(Response::error(
            ROLE_REFUSED,
            format!("the role `{}` is held to its lists, so {what}", access.role),
        )));
    }
    Ok(())
}

fn has(access: &Access, needs: Permission) -> Result<(), Refusal> {
    if access.allows(needs) {
        Ok(())
    } else {
        Err(Box::new(refuse(access, needs)))
    }
}

/// Whether it answers what only the person can.
pub(crate) fn answers_for_the_person(request: &Request) -> bool {
    matches!(
        carried(request),
        Request::ConversationRespond { request_id, .. } if is_person_only(request_id)
    ) || matches!(carried(request), Request::ConversationSign { .. })
}

/// Whether `request` counts only from a phone or a computer that the person
/// confirmed: all that [`answers_for_the_person`] but a plain no.
pub(crate) fn needs_the_person_confirmed(request: &Request) -> bool {
    answers_for_the_person(request)
        && !matches!(
            carried(request),
            Request::ConversationRespond { request_id, decision, .. }
                if crate::chat::person::only_refuses(request_id, decision)
        )
        // The signature says that it is theirs.
        && !matches!(carried(request), Request::ConversationSign { .. })
}

/// Whether an agent may do it for a person who chose never to be asked
/// (HAND-5.12). Not among it is what the choice itself is about: the level,
/// the rules and that choice. Nor is what shows or takes the recovery key.
pub(crate) fn is_let_do(request: &Request) -> bool {
    matches!(
        request,
        Request::RoleApprove { .. }
            | Request::MeshJoin { .. }
            | Request::MeshApprove { .. }
            | Request::MeshAddAdmin { .. }
    )
}

/// Whether `agent` can do it in the place of the person here, as far as roles
/// go: it is the agent and no tool that runs for it, neither it nor one above
/// it has a role, and nobody on another machine is behind it. Who started it
/// and who had a say in it, [`Engine::stands_in`] looks at.
pub(crate) fn could_stand_in(agent: &AgentCaller) -> bool {
    let here = |link: &pu_core::roles::Link| link.who == pu_core::roles::Who::NoRole;
    let access = &agent.access;
    let full = access.is_full() && access.chain.iter().all(here);
    full && !agent.by_a_tool
}

/// Why nobody but the person can ask for `request`, if that is so.
pub(crate) fn only_the_person(request: &Request) -> Option<Response> {
    if answers_for_the_person(request) {
        return Some(person_only());
    }
    match carried(request) {
        Request::RoleApprove { .. } => Some(not_the_person()),
        Request::ComputerTrustSet { .. }
        | Request::NeverAskSet { .. }
        | Request::RoleTrustSet { .. }
        | Request::ComputerRuleAdd { .. }
        | Request::ComputerRuleRemove { .. } => Some(not_the_persons_choice()),
        // It runs as the person, and could print anything that they have.
        Request::OwnToolFetch { .. } => Some(not_theirs_to_fetch()),
        // A phone answers for the person, and a machine says that they
        // asked.
        Request::MeshJoin { .. } | Request::MeshApprove { .. } | Request::MeshAddAdmin { .. } => {
            Some(not_theirs_to_let_in())
        }
        Request::MeshConfirm { .. } | Request::MeshNotMine { .. } => Some(not_theirs_to_confirm()),
        Request::OwnToolPhoneConnect { .. } | Request::OwnToolPhones { .. } => {
            Some(not_the_persons_choice())
        }
        Request::AgentsWhose | Request::AgentsSayWhose { .. } => Some(not_theirs_to_say_whose()),
        // Whoever makes a mesh is handed its recovery key.
        Request::MeshCreate { .. }
        | Request::MeshRecover { .. }
        | Request::MeshRevoke {
            recovery_key: Some(_),
            ..
        } => Some(not_theirs_to_see()),
        _ => None,
    }
}

/// Whether `request` has to come from PurePoint's app: on a Mac the app proves
/// it, on Windows it is told by its place ([`crate::desktop_app`]).
/// Letting a phone or a machine in isn't among them, nor confirming one: a Mac
/// without a screen joins over SSH. Nor is a "never" for good, which only ever takes away, and
/// which the app has no page to make. One that ends would take the place of a
/// rule that doesn't. Nor is being asked again, or that an agent isn't the
/// person's: that only takes away too.
#[cfg(any(target_os = "macos", windows, test))]
pub(crate) fn the_app_proves(request: &Request) -> bool {
    match carried(request) {
        Request::ComputerRuleAdd { rule } => {
            rule.answer != pu_core::roles::Answer::Never || rule.until.is_some()
        }
        Request::NeverAskSet { on } => *on,
        Request::AgentsSayWhose { .. } => says_mine(request),
        // Fetching it no longer only takes away.
        Request::OwnToolFetch { from, .. } => from.is_some(),
        Request::RoleApprove { .. }
        | Request::AppProof
        | Request::ComputerTrustSet { .. }
        | Request::RoleTrustSet { .. }
        | Request::ComputerRuleRemove { .. } => true,
        _ => answers_for_the_person(request),
    }
}

/// Whether its answers count, asked by an app that they don't count from.
pub(crate) fn not_the_persons_app() -> Response {
    Response::error(
        PERSON_ONLY,
        "it was started by an agent or in one of PurePoint's own terminals, so an agent could be behind it",
    )
}

/// The error code of a request that only the app may make.
#[cfg(any(target_os = "macos", windows, test))]
pub(crate) const APP_ONLY: &str = "APP_ONLY";

/// Whether there is a PurePoint app for this system, which alone may do what
/// only the person may. On Linux a terminal of theirs has to do.
pub(crate) const HAS_AN_APP: bool = cfg!(any(target_os = "macos", windows));

/// Where the person does what takes the app: also on a computer that nobody
/// sits at.
pub(crate) const IN_THE_APP: &str = if cfg!(windows) {
    "in the PurePoint app on this PC, over Remote Desktop if it has no screen"
} else {
    "in the PurePoint app on this Mac, over Screen Sharing if it has no screen"
};

/// Refuses `request` from a terminal, and says where the person does it.
#[cfg(any(target_os = "macos", windows, test))]
pub(crate) fn only_in_the_app(request: &Request) -> Response {
    let place = match carried(request) {
        Request::ConversationRespond { .. } => {
            "answer it in the PurePoint app, or on a paired phone"
        }
        Request::ComputerRuleAdd { .. } => {
            "answer “Always” in the PurePoint app when an agent asks. Only a rule that says never, for good, can be made here"
        }
        Request::RoleApprove { .. } => &format!("approve it {IN_THE_APP}"),
        Request::OwnToolFetch { .. } => {
            "choose it in the PurePoint app, under Agents & skills › Tools"
        }
        Request::OwnToolSave { .. } => {
            "a saved key or its command was given for what the tool runs now. Change it in the PurePoint app, under Agents & skills › Tools, or type every value again"
        }
        Request::AgentsSayWhose { .. } => &format!("say it {WHERE_TO_SAY_MINE}"),
        Request::AppProof => "it is how the PurePoint app finds out whether it can",
        _ => &format!("choose it under Settings › Computer use {IN_THE_APP}"),
    };
    let on = if cfg!(windows) { "Windows" } else { "a Mac" };
    Response::error(
        APP_ONLY,
        format!(
            "on {on}, this can't be done in a terminal, because an agent could do it there too: {place}"
        ),
    )
}

/// Choosing what agents may do with the apps here, asked from where an agent
/// could be asking.
pub(crate) fn not_the_persons_choice() -> Response {
    let place = match HAS_AN_APP {
        true => format!("under Settings › Computer use {IN_THE_APP}"),
        false => "in the app's Settings › Computer use, or with `pu computer` in a terminal outside PurePoint".into(),
    };
    Response::error(
        PERSON_ONLY,
        format!(
            "only the person can choose what agents may do with the apps on their computer, and in PurePoint's own terminals an agent could type this too: they do it {place}"
        ),
    )
}

/// Saying what is run to fetch a secret, asked from where an agent could be
/// asking.
pub(crate) fn not_theirs_to_fetch() -> Response {
    Response::error(
        PERSON_ONLY,
        "only the person can say what is run to fetch a secret, on the computer that runs the tool, and in PurePoint's own terminals an agent could type this too: they do it in the app under Agents & skills › Tools or, on Linux, with `pu tool fetch` in a terminal outside PurePoint",
    )
}

/// Letting a phone or a machine in, asked from where an agent could be
/// asking.
pub(crate) fn not_theirs_to_let_in() -> Response {
    Response::error(
        PERSON_ONLY,
        "only the person can let a phone or a machine in, since it may then answer for them, and in PurePoint's own terminals an agent could type this too: they do it in the app under Settings › Machines & devices, or in a terminal outside PurePoint, and an agent in PurePoint without a role may do it for them while “Never ask me” is on in Settings › Computer use",
    )
}

/// Saying which phones and computers may answer for the person, asked from
/// where an agent could be asking. Never asking them changes nothing of it.
fn not_theirs_to_confirm() -> Response {
    Response::error(
        PERSON_ONLY,
        "only the person can confirm a phone or a machine, since it may then answer for them, and in PurePoint's own terminals an agent could type this too: they do it in the app under Settings › Machines & devices, or in a terminal outside PurePoint",
    )
}

/// Where the person says that an agent is theirs. No system can tell by its
/// process alone a terminal of theirs from a program that an agent had the
/// system start, so none takes a terminal's word.
pub(crate) const WHERE_TO_SAY_MINE: &str = if cfg!(target_os = "macos") {
    "in the PurePoint app on this Mac under Settings › Computer use, or on their iPhone or iPad once it is confirmed here"
} else if cfg!(windows) {
    "in the PurePoint app on this PC under Settings › Computer use, or on their iPhone or iPad once it is confirmed here"
} else {
    "on their iPhone or iPad once it is confirmed here"
};

/// Saying which agents are the person's, asked from where an agent could be
/// asking.
pub(crate) fn not_theirs_to_say_whose() -> Response {
    Response::error(
        PERSON_ONLY,
        format!(
            "only the person can say which agents are theirs, since those may then act for them, and an agent could run this too: they do it {WHERE_TO_SAY_MINE}"
        ),
    )
}

/// Whether `request` says that an agent is the person's.
pub(crate) fn says_mine(request: &Request) -> bool {
    matches!(carried(request), Request::AgentsSayWhose { mine, .. } if !mine.is_empty())
}

/// What shows or takes the mesh's recovery key, asked from where an agent
/// could be asking.
fn not_theirs_to_see() -> Response {
    Response::error(
        PERSON_ONLY,
        "only the person can do this: it shows or takes the mesh's recovery key, which nobody else should see, and in PurePoint's own terminals an agent could read it. They do it in the app under Settings › Machines & devices, or in a terminal outside PurePoint",
    )
}

/// Answering such a question, asked by anybody else.
pub(crate) fn person_only() -> Response {
    Response::error(
        PERSON_ONLY,
        "only the person can answer this, in PurePoint or on their phone: no agent, and nothing that PurePoint started. Leave it to them",
    )
}

/// Approving a role, asked from where an agent could be asking.
pub(crate) fn not_the_person() -> Response {
    let place = match HAS_AN_APP {
        true => IN_THE_APP,
        false => "in the app, or in a terminal outside PurePoint",
    };
    Response::error(
        ROLE_REFUSED,
        format!(
            "only the person can approve a role, and in PurePoint's own terminals an agent could type this too: they approve it {place}"
        ),
    )
}

/// The request that is carried out in the end.
pub(crate) fn carried(request: &Request) -> &Request {
    match request {
        Request::NestedWorktree { request, .. }
        | Request::MeshPeerCall { request, .. }
        | Request::SpawnMachineHome {
            launch: request, ..
        }
        | Request::Within { request, .. }
        | Request::AsDevice { request, .. } => carried(request),
        request => request,
    }
}

/// Whether `request` is about the machine's Home, wherever it is carried.
fn opens_home(request: &Request) -> bool {
    match request {
        Request::OpenMachineHome | Request::SpawnMachineHome { .. } => true,
        Request::NestedWorktree { request, .. }
        | Request::MeshPeerCall { request, .. }
        | Request::Within { request, .. }
        | Request::AsDevice { request, .. } => opens_home(request),
        _ => false,
    }
}

/// An address without what a browser ignores in it.
fn plain(url: &str) -> String {
    url.chars()
        .filter(|c| !c.is_whitespace() && !c.is_control())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// What `request` takes beyond its operation's permission.
fn also_needs(agent: &AgentCaller, request: &Request) -> Vec<Permission> {
    let script = |url: &str| plain(url).starts_with("javascript:");
    match carried(request) {
        Request::Spawn {
            agent,
            command,
            trigger,
            ..
        } => {
            let command = command.as_deref().is_some_and(|c| !c.trim().is_empty());
            let terminal = command || agent == "terminal";
            [
                terminal.then_some(Permission::TerminalInput),
                trigger.as_ref().map(|_| Permission::Automate),
            ]
            .into_iter()
            .flatten()
            .collect()
        }
        // About its own loop anyone may speak.
        Request::AgentTriggerReport { agent_id, .. } if *agent_id != agent.agent_id => {
            vec![Permission::Automate]
        }
        Request::Browser {
            op:
                BrowserOp::Open { url: Some(url), .. }
                | BrowserOp::SignIn { url: Some(url), .. }
                | BrowserOp::Navigate { url, .. },
            ..
        } if script(url) => vec![Permission::BrowserScript],
        _ => Vec::new(),
    }
}

fn answers_itself(agent: &AgentCaller, request: &Request) -> bool {
    match carried(request) {
        Request::ConversationRespond { agent_id, .. }
        | Request::ConversationAction {
            agent_id,
            action: ConversationAction::ImplementPlan { .. },
        }
        // They say what it is asked about at all.
        | Request::ConversationSetMode { agent_id, .. }
        | Request::ConversationSetSetting { agent_id, .. } => *agent_id == agent.agent_id,
        _ => false,
    }
}

/// Why a confined agent can't ask for `request`: with it the daemon would do
/// what its lists keep from it.
fn breaks_out(agent: &AgentCaller, request: &Request) -> Option<&'static str> {
    const WRITES: &str = "it writes files with its own tools alone";
    const LAUNCH: &str =
        "it starts agents as they are set up: no command, no arguments and no terminal";
    const READS: &str = "it opens web addresses alone: files it reads with its own tools";
    // What the browser would be given, not what was typed.
    let web = |url: &str| {
        let url = plain(&crate::browser::normalize_url(url));
        ["http://", "https://", "about:"]
            .iter()
            .any(|scheme| url.starts_with(scheme))
    };
    if opens_home(request) {
        return Some("it stays out of your home folder");
    }
    // What it starts keeps its lists, but works on the files there. One on
    // another machine is for that machine's grants to allow.
    let starts = operations::operation(request).needs == Some(Permission::Start);
    let elsewhere =
        |root: &str| !root.is_empty() && !pu_core::canon::same_path(root, &agent.project_root);
    if starts
        && !matches!(request, Request::MeshPeerCall { .. })
        && carried(request).project_root().is_some_and(elsewhere)
    {
        return Some("it starts agents in its own project alone");
    }
    match carried(request) {
        Request::FsWrite { .. } | Request::FsDelete { .. } | Request::GitExec { .. } => {
            Some(WRITES)
        }
        Request::Browser {
            op: BrowserOp::Screenshot { path: Some(_), .. },
            ..
        } => Some("PurePoint chooses where its screenshots go"),
        Request::Browser {
            op:
                BrowserOp::Open { url: Some(url), .. }
                | BrowserOp::SignIn { url: Some(url), .. }
                | BrowserOp::Navigate { url, .. },
            ..
        } if !web(url) => Some(READS),
        Request::Spawn {
            command,
            extra_args,
            no_auto,
            mode,
            ..
        } if command.is_some()
            || !extra_args.is_empty()
            || *no_auto
            || *mode == Some(pu_core::types::AgentMode::Terminal) =>
        {
            Some(LAUNCH)
        }
        // They are any command, and it could name any folder for them.
        Request::EvaluateGate { .. } => Some("its project's checks run as it commits and pushes"),
        Request::EvaluateHookGate { project_root, .. } if elsewhere(project_root) => {
            Some("it runs its own project's checks alone")
        }
        _ => None,
    }
}

#[cfg(test)]
#[path = "roles/tests.rs"]
mod tests;
