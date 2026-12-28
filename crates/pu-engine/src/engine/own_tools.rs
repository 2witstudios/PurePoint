//! The person's own tools ([`crate::own_tools`]), as requests ask for them.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use pu_core::protocol::{AddedBy, OwnTool, Request, Response};
use pu_core::types::AgentLocation;

use super::Engine;
use crate::own_tools::{Harness, OwnTools};
use crate::principal::{AgentCaller, Principal};

impl Engine {
    /// Keep the person's tools beside `socket`'s other state.
    pub fn with_own_tools_for(self, socket: &Path) -> Self {
        self.with_own_tools(socket, crate::own_tools::store_of_this_computer())
    }

    /// The same for a test: their keys never reach the person's own store.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_own_tools_and_keys_in_memory(self, socket: &Path) -> Self {
        self.with_own_tools(socket, Arc::new(crate::own_tools::Memory::default()))
    }

    fn with_own_tools(mut self, socket: &Path, keys: Arc<dyn crate::own_tools::Vault>) -> Self {
        let dir = crate::engine_state::state_dir_for_socket(socket).join("own-tools");
        self.own_tools = OwnTools::new(
            Some(dir),
            keys,
            Arc::clone(&self.callers),
            Arc::clone(&self.login_env),
            self.home.clone().unwrap_or_default(),
        );
        self
    }

    /// Bring the tools' secrets into the system's store, for as long as it
    /// takes.
    pub fn settle_keys(&self) {
        self.own_tools.settle_keys();
    }

    pub(crate) fn own_tools(&self) -> &Arc<OwnTools> {
        &self.own_tools
    }

    /// Answer `request` if it is about them. A call streams, and is answered
    /// where streams are.
    pub(super) async fn handle_own_tools(
        &self,
        principal: &Principal,
        request: Request,
    ) -> Response {
        let tools = self.own_tools();
        let answer = match request {
            Request::OwnToolList { after: None } => tools.list(),
            Request::OwnToolList { after: Some(after) } => tools.list_after(&after).await,
            Request::OwnToolSave {
                tool,
                secrets,
                change,
            } => {
                let by = added_by(principal).await;
                // A secret may be kept by now that wasn't when it was looked
                // at whether the app has to prove this.
                let unproven = self.lacks_proof(principal);
                let person = principal.is_the_person() && !unproven;
                match tools
                    .save(tool, secrets, change.as_deref(), by, person)
                    .await
                {
                    Response::Error { code, .. } if unproven && code == "SECRET_KEPT" => {
                        Response::error(
                            "APP_ONLY",
                            "nothing was changed: a key or its command was saved for what the tool runs while this was on its way. Try again",
                        )
                    }
                    answer => answer,
                }
            }
            Request::OwnToolSwitch { name, on } => tools.switch(&name, on).await,
            Request::OwnToolRemove { name } => tools.remove(&name).await,
            Request::OwnToolTry { name } => tools.try_out(&name).await,
            Request::OwnToolsFind => tools.find(self.project_folders()).await,
            Request::OwnToolsBringIn { names } => {
                let by = added_by(principal).await;
                tools.bring_in(self.project_folders(), &names, by).await
            }
            Request::OwnToolSignIn { name, return_to } => {
                tools.begin_sign_in(&name, &return_to).await
            }
            Request::OwnToolSignedIn { name, address } => tools.end_sign_in(&name, &address).await,
            Request::OwnToolSignOut { name } => tools.sign_out(&name).await,
            Request::OwnToolCatalog { after } => {
                let has = match principal.agent() {
                    Some(agent) => self.harness_has(agent).await,
                    None => Vec::new(),
                };
                tools.catalog(principal, after.as_deref(), &has).await
            }
            _ => Response::error("INVALID_REQUEST", "not about the person's tools"),
        };
        self.say_changeable(answer)
    }

    /// Say in `answer` of which tools agents can change what they run.
    pub(super) fn say_changeable(&self, answer: Response) -> Response {
        let mut theirs = self.project_folders();
        theirs.extend(pu_core::worktree_layout::worktrees_root());
        self.own_tools().say_changeable(answer, &theirs)
    }

    /// Whether PurePoint's app has to prove that it asks for `request`, on a
    /// Mac.
    #[cfg(any(target_os = "macos", test))]
    pub(super) fn the_app_proves(&self, request: &Request) -> bool {
        let Request::OwnToolSave {
            tool,
            secrets,
            change: Some(change),
        } = crate::roles::carried(request)
        else {
            return crate::roles::the_app_proves(request);
        };
        if matches!(request, Request::OwnToolSave { .. }) {
            return self.own_tools().takes_along(tool, secrets, change);
        }
        // What another machine keeps can't be seen from here.
        tool.uses().iter().any(|name| !secrets.contains_key(name))
    }

    /// Whether the app would have to prove that it asks, for what only the
    /// person may do, and `principal` didn't.
    fn lacks_proof(&self, principal: &Principal) -> bool {
        #[cfg(any(target_os = "macos", test))]
        let lacks = *principal == Principal::Local
            && self.app_proofs.get().is_some()
            && !crate::callers::is_proven();
        #[cfg(not(any(target_os = "macos", test)))]
        let lacks = {
            let _ = principal;
            false
        };
        lacks
    }

    fn project_folders(&self) -> Vec<PathBuf> {
        let projects = self.registered_projects();
        projects.into_iter().map(PathBuf::from).collect()
    }

    /// What `agent`'s harness gives it itself, which it needs only once. One
    /// that is held to its lists has nothing from its harness.
    async fn harness_has(&self, agent: &AgentCaller) -> Vec<OwnTool> {
        if agent.access.is_confined() {
            return Vec::new();
        }
        let Some((_, kind)) = entry(agent).await else {
            return Vec::new();
        };
        let harness = match kind.as_str() {
            "claude" => Harness::Claude,
            "codex" => Harness::Codex,
            "opencode" => Harness::OpenCode,
            _ => return Vec::new(),
        };
        self.own_tools()
            .of_harness(harness, &agent.project_root)
            .await
    }
}

/// The agent's name and type, as its project keeps them.
async fn entry(agent: &AgentCaller) -> Option<(String, String)> {
    let (root, id) = (agent.project_root.clone(), agent.agent_id.clone());
    let read = move || {
        let manifest = pu_core::manifest::read_manifest(Path::new(&root)).ok()?;
        let entry = match manifest.find_agent(&id)? {
            AgentLocation::Root(agent) => agent,
            AgentLocation::Worktree { agent, .. } => agent,
        };
        Some((entry.name.clone(), entry.agent_type.clone()))
    };
    tokio::task::spawn_blocking(read).await.ok().flatten()
}

/// The agent that adds a tool, here or on another computer; `None` for the
/// person.
pub(crate) async fn added_by(principal: &Principal) -> Option<AddedBy> {
    if let Principal::Peer(peer) = principal {
        return peer.within.agent.clone();
    }
    let agent = principal.agent()?;
    let name = entry(agent).await.map(|(name, _)| name);
    Some(AddedBy {
        agent_id: agent.agent_id.clone(),
        name: name.unwrap_or_else(|| agent.agent_id.clone()),
    })
}
