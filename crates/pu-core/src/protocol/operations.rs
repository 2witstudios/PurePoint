//! What every request is, for a role and for an agent (MCP-10): the one
//! permission it takes, and how an agent reaches it.
//!
//! Each `match` below has no catch-all, so a new request, or a new kind of a
//! request that carries several, does not compile until it is placed.

use serde::{Deserialize, Serialize};

use super::{BrowserOp, Request, SimOp, WorkspaceCommand};
use crate::conversation::ConversationAction;

/// What a role lets an agent do (C5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    /// See agents, chats, worktrees, files, definitions and machines.
    Read,
    /// Say something to an agent.
    Message,
    /// Start agents and worktrees.
    Start,
    /// Stop, end and rename agents, and undo or compact their chats.
    Control,
    /// Change how agents and the project are set up: a chat's model and mode,
    /// saved definitions, skills and commit checks. Much of it runs later,
    /// also as the person.
    Configure,
    /// Answer an agent's question or request for approval.
    Approve,
    /// Open terminals and type into them, which runs any command.
    TerminalInput,
    /// Write and delete a project's files, and run Git there, through PurePoint.
    Files,
    /// Delete worktrees and their branches.
    Delete,
    /// Arrange panes and tabs.
    Workspace,
    /// Use the browser, with the person's sign-ins.
    Browser,
    /// Run code in its pages.
    BrowserScript,
    /// Use simulators.
    Simulator,
    /// Set up triggers and loops.
    Automate,
    /// Change projects, machines, the mesh and the daemon.
    Admin,
}

impl Permission {
    pub const ALL: [Self; 15] = [
        Self::Read,
        Self::Message,
        Self::Start,
        Self::Control,
        Self::Configure,
        Self::Approve,
        Self::TerminalInput,
        Self::Files,
        Self::Delete,
        Self::Workspace,
        Self::Browser,
        Self::BrowserScript,
        Self::Simulator,
        Self::Automate,
        Self::Admin,
    ];

    /// As role files and refusals write it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Message => "message",
            Self::Start => "start",
            Self::Control => "control",
            Self::Configure => "configure",
            Self::Approve => "approve",
            Self::TerminalInput => "terminal_input",
            Self::Files => "files",
            Self::Delete => "delete",
            Self::Workspace => "workspace",
            Self::Browser => "browser",
            Self::BrowserScript => "browser_script",
            Self::Simulator => "simulator",
            Self::Automate => "automate",
            Self::Admin => "admin",
        }
    }
}

impl std::fmt::Display for Permission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// How an agent reaches an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// With this tool of PurePoint's, or as a step of it.
    Tool(&'static str),
    /// With `pu` alone, and why there is no tool.
    Cli(&'static str),
    /// Not at all: only the apps, `pu` itself or another machine ask it, and
    /// why.
    App(&'static str),
}

/// One operation, and what it takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Operation {
    /// The variant's name.
    pub name: &'static str,
    /// `None` for what any caller may do, whatever its role: it learns who it
    /// is, or Git calls it.
    pub needs: Option<Permission>,
    pub reach: Reach,
}

/// Defines a function from `$request` to its [`Operation`], and the list of
/// them all. What follows `@split` carries operations of its own.
macro_rules! operations {
    (
        $(#[$doc:meta])*
        fn $of:ident($request:ty) -> $all:ident {
            $(@split { $($split:ident { $($field:ident),+ } => $inner:expr;)* })?
            $($needs:ident, $reach:ident($text:literal): [$($variant:ident),+ $(,)?];)*
        }
    ) => {
        $(#[$doc])*
        pub fn $of(request: &$request) -> Operation {
            type Of = $request;
            match request {
                $($(Of::$split { $($field,)+ .. } => $inner,)*)?
                $($(Of::$variant { .. } => Operation {
                    name: stringify!($variant),
                    needs: operations!(@needs $needs),
                    reach: Reach::$reach($text),
                },)+)*
            }
        }

        #[doc = concat!("Every operation [`", stringify!($of), "`] places itself.")]
        pub const $all: &[Operation] = &[$($(Operation {
            name: stringify!($variant),
            needs: operations!(@needs $needs),
            reach: Reach::$reach($text),
        },)+)*];
    };
    (@needs Anyone) => { None };
    (@needs $needs:ident) => { Some(Permission::$needs) };
}

operations! {
    /// What `request` is. One that carries another (for a nested worktree, or
    /// for another machine) is what it carries.
    fn operation(Request) -> REQUESTS {
        @split {
            NestedWorktree { request } => operation(request);
            MeshPeerCall { request } => operation(request);
            AsDevice { request } => operation(request);
            Within { request } => operation(request);
            Browser { op } => browser_operation(op);
            Sim { op } => sim_operation(op);
            Workspace { command } => workspace_operation(command);
            ConversationAction { action } => conversation_operation(action);
            // Text for a terminal can answer a prompt or run a command there,
            // whether an agent reads it or a shell.
            Input { submit } => if *submit { SUBMIT } else { KEYS };
        }

        Anyone, App("a client says and learns who it is"): [Identify, WhoAmI, AppProof, CheckGrant];
        Anyone, Tool("machine_list"): [Health];
        Anyone, Cli("Git calls these as it commits and pushes"): [EvaluateGate, EvaluateHookGate];

        // Seeing.
        Read, Tool("agent_list"): [
            Status, SubscribeStatus, Inventory, ResolveAgent, AgentHealth, MeshStatus,
        ];
        Read, Tool("agent_read"): [
            Read, ConversationGet, ConversationPoll, ConversationAttachmentRead, ConversationPlan,
            ConversationSigned,
        ];
        Read, Tool("agent_wait"): [ConversationSubscribe, ConversationDelivery];
        Read, Tool("worktree_diff"): [WorktreeChanges];
        Read, Tool("worktree_remove"): [HostBranch];
        Read, Cli("worktree_diff says more, a file at a time"): [Diff];
        Read, Tool("trigger_list"): [AgentTriggersGet, ListTriggerPresets, GetTriggerPreset];
        Read, Tool("definition_list"): [
            RoleList, ListTemplates, GetTemplate, ListAgentDefs, GetAgentDef, ListSwarmDefs, GetSwarmDef,
            SkillsList, SkillRead,
        ];
        Read, Tool("checks_list"): [CommitChecksGet];
        Read, Tool("project_list"): [SubscribeProjects, ProjectLocations];
        Read, Tool("machine_list"): [
            MachineStats, SubscribeMachineStats, SubscribeMesh, MeshPresence,
            MeshEffectiveGrants,
        ];
        Read, Tool("agent_spawn"): [SuggestCloneDir];
        Read, Tool("worktree_list"): [Pulse];
        Read, Tool("audit_read"): [Audit];
        Read, Cli("a view for a person in a terminal, where agent_read says the same"): [
            Logs, Attach,
        ];
        Read, App("the apps show settings"): [GetGlobalAgentSettings, GetConfig];
        Read, App("agents read files themselves"): [FsList, FsStat, FsRead, SubscribeFs];
        Read, App("the apps' review sheet"): [ConversationReviewSources];
        Read, App("the header of a chat"): [ConversationComputer];

        // Working with agents.
        Message, Tool("agent_send"): [
            ConversationSend, ConversationSubmit, ConversationSubmitSteered,
        ];
        Message, Tool("trigger_report"): [AgentTriggerReport];
        Message, App("the apps' message box"): [
            ConversationSteer, ConversationSteerTracked, AttachFile,
        ];
        Start, Tool("agent_spawn"): [
            Spawn, CreateWorktree, CloneProject, MirrorPublish, OpenMachineHome, SpawnMachineHome,
        ];
        Start, Tool("swarm_run"): [RunSwarm];
        Control, Tool("agent_interrupt"): [ConversationInterrupt];
        Control, Tool("agent_end"): [Kill];
        Control, Tool("agent_suspend"): [Suspend];
        Control, Tool("agent_resume"): [Resume];
        Control, App("the apps' chat menus"): [
            Rename, ConversationUnqueue, ConversationCompact, ConversationRetry, CancelClone,
        ];
        Configure, Tool("agent_configure"): [
            ConversationSetModel, ConversationSetMode, ConversationSetEffort,
            ConversationSetSetting,
        ];
        // Using one takes no permission, only a role that doesn't limit an
        // agent's tools or names this one (C17).
        Anyone, Tool("tool_list"): [OwnToolCatalog];
        Anyone, Cli("each is a tool of its own"): [OwnToolCall];
        Read, Tool("tool_list"): [OwnToolList];
        Read, Cli("the person's setting, which tool_list says beside each tool"): [ComputerTrust];
        Configure, Tool("tool_change"): [
            OwnToolSave, OwnToolSwitch, OwnToolRemove, OwnToolTry, OwnToolsFind, OwnToolsBringIn,
            OwnToolSignIn, OwnToolSignedIn, OwnToolSignOut,
        ];
        Approve, Tool("agent_respond"): [ConversationRespond];
        Approve, App("the person signs it on their phone"): [ConversationSign];
        TerminalInput, App("the apps' terminals"): [SpawnShell, ClaimSize, Resize];
        Delete, Tool("worktree_remove"): [DeleteWorktreeLocal, DeleteWorktree];
        Automate, Tool("trigger_change"): [
            AgentTriggerAdd, AgentTriggerAddPreset, AgentTriggerUpdate, AgentTriggerSet,
            AgentTriggerRemove, AgentPrOfferDismiss, AgentPrSubscribe,
        ];

        // What agents have better ways to do.
        Files, App("agents write files and run Git themselves"): [FsWrite, FsDelete, GitExec];

        // What later runs, also for the person.
        Configure, Tool("definition_change"): [
            SaveTemplate, DeleteTemplate, SaveAgentDef, DeleteAgentDef, SaveSwarmDef,
            DeleteSwarmDef, SaveTriggerPreset, DeleteTriggerPreset, SkillResolveConflict,
        ];
        Configure, Tool("checks_change"): [CommitCheckSet];
        Configure, App("the apps' skills page"): [
            SkillCreate, SkillDuplicate, SkillDelete, SkillImport,
        ];

        // Panes, pages and simulators, streamed to an app.
        Admin, App("the app that shows the workspace"): [SubscribeWorkspace, AnswerWorkspace];
        Browser, App("the pane that shows a page"): [BrowserAttach];
        Simulator, App("the pane that shows a simulator"): [SimAttach];

        // The person's.
        Admin, Tool("role_approve"): [RoleApprove];
        Admin, Cli("only the person can say what agents may do with their apps"): [RoleTrustSet, ComputerTrustSet, NeverAskSet, ComputerRuleAdd, ComputerRuleRemove];
        Admin, Cli("only the person can say which agents are theirs"): [AgentsWhose, AgentsSayWhose];
        Admin, App("the person connects their phone on it"): [OwnToolPhoneConnect, OwnToolPhones];
        Admin, Cli("only the person can say what is run to fetch a secret"): [OwnToolFetch];
        Admin, Tool("project_change"): [
            ReopenProject, RemoveProject, PublishProject, ProjectSettingsUpdate,
        ];
        Admin, Cli("repairs a project from before worktrees had their own"): [MigrateWorktrees];
        Admin, App("an app opens a project"): [Init, AddProject];
        Admin, App("the apps' settings and sidebar"): [
            ReorderProjects, UpdateGlobalAgentSettings, UpdateAgentConfig,
        ];
        Admin, Cli("stops the daemon that the tools talk to"): [Shutdown];
        Admin, App("an app and the daemon update each other"): [
            RegisterApp, ReportAppUpdate, DaemonUpdateStatus, DaemonUpdate, DaemonRestart, Wake,
        ];
        Admin, Tool("machine_change"): [
            MeshRestart, MeshUpdate, MeshUpdateStatus, MeshWake, PushTest, PushUnregister,
            RecoverRun,
        ];
        Admin, App("a phone registers itself"): [PushRegister];
        Admin, Tool("mesh_show"): [MeshPeers, MeshPending, PushDevices];
        Admin, Tool("mesh_change"): [
            MeshInvite, MeshRefuse, MeshRename, MeshRevoke, MeshStopAdmin, MeshGrant, MeshUngrant,
            MeshHubSet, MeshPeerAdd, MeshPeerRemove, MeshLeave, MeshJoin, MeshApprove, MeshAddAdmin,
        ];
        Admin, Cli("only the person says which phones and machines are theirs"): [
            MeshConfirm, MeshNotMine,
        ];
        Admin, App("an app asks it before it offers to add an admin, which checks the same"): [
            MeshAdminCheck,
        ];
        Admin, Cli("takes or gives the recovery key, which has no place in a chat"): [
            MeshCreate, MeshRecover,
        ];
        Admin, Cli("mesh_show says the same"): [MeshPolicyGet];
        Admin, App("machines and devices ask each other"): [
            MeshRootKeyGet, MeshJoinAnnounce, MeshJoinClaim, MeshJoinDeliver,
            MeshProjectSettingsGet, MeshProjectSettingsUpdate, MeshProjectSettingsPush,
            MirrorFetch, MirrorPush, DeviceHello, DeviceGrants,
        ];
    }
}

/// Text typed into an agent and sent.
const SUBMIT: Operation = Operation {
    name: "Input:submit",
    needs: Some(Permission::TerminalInput),
    reach: Reach::Tool("agent_send"),
};

/// Keys, as a terminal sends them.
const KEYS: Operation = Operation {
    name: "Input:keys",
    needs: Some(Permission::TerminalInput),
    reach: Reach::Tool("agent_keys"),
};

operations! {
    /// What a [`Request::Browser`] does.
    fn browser_operation(BrowserOp) -> BROWSER {
        Browser, Tool("browser_open"): [Open, Navigate, History];
        Browser, Tool("browser_tabs"): [List];
        Browser, Tool("browser_close"): [Close];
        Browser, Tool("browser_snapshot"): [Snapshot];
        Browser, Tool("browser_act"): [Click, Type, Press, Scroll];
        Browser, Tool("browser_screenshot"): [Picture, Screenshot];
        Browser, Tool("browser_console"): [Console];
        Browser, Tool("browser_wait"): [Wait];
        BrowserScript, Tool("browser_eval"): [Eval];
        Browser, Tool("browser_hand_over"): [SignIn, Control];
        Browser, App("the pane that shows a page"): [Input, Resize, FrameAck];
    }
}

operations! {
    /// What a [`Request::Sim`] does.
    fn sim_operation(SimOp) -> SIM {
        Simulator, Tool("sim_list"): [List, Apps];
        Simulator, Tool("sim_power"): [Open, Close, Shutdown, Control];
        Simulator, Tool("sim_snapshot"): [Snapshot];
        Simulator, Tool("sim_act"): [Tap, Type, Swipe, Scroll, Press, Button];
        Simulator, Tool("sim_capture"): [Picture, Record, Screenshot];
        Simulator, Tool("sim_app"): [Install, Launch, Terminate, OpenUrl];
        Simulator, Tool("sim_set"): [Rotate, Appearance, TextSize, Location, Permission, Push];
        Simulator, Tool("sim_logs"): [Logs];
        Simulator, Tool("sim_wait"): [Wait];
        Simulator, App("the pane that shows a simulator"): [Pick, Input, Resize, FrameAck];
    }
}

operations! {
    /// What a [`Request::Workspace`] does.
    fn workspace_operation(WorkspaceCommand) -> WORKSPACE {
        Read, Tool("workspace_view"): [Snapshot];
        Workspace, Tool("workspace_arrange"): [
            SplitPane, ClosePane, FocusPane, OpenTab, SelectTab, MoveTab, CloseTab,
        ];
        Workspace, Tool("page_show"): [ShowPage];
        Workspace, Tool("sim_power"): [ShowSim];
    }
}

operations! {
    /// What a [`Request::ConversationAction`] does.
    fn conversation_operation(ConversationAction) -> CONVERSATION {
        Read, Tool("agent_fork"): [ListSessions];
        Start, Tool("agent_fork"): [Fork, OpenSession];
        Control, Tool("agent_rewind"): [Rewind, Redo];
        Read, App("the apps' chat menus"): [ContextBreakdown, Stats, SavedPermissions];
        Message, App("the apps' chat menus"): [Review];
        Control, App("the apps' chat menus"): [StopTask, Rename];
        Approve, App("the person approves a plan"): [ImplementPlan];
        Configure, App("the person's servers and permission rules"): [
            McpReconnect, McpAuthenticate, RevokePermission,
        ];
        Admin, App("publishing a chat is the person's"): [Share, Unshare];
        // Refused by every agent: a later version's.
        Admin, App("no version knows it"): [Unknown];
    }
}

/// Every operation there is.
pub fn all() -> impl Iterator<Item = &'static Operation> {
    [
        REQUESTS,
        BROWSER,
        SIM,
        WORKSPACE,
        CONVERSATION,
        &[SUBMIT, KEYS],
    ]
    .into_iter()
    .flatten()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::protocol::BrowserDriver;

    fn needs(request: &Request) -> Option<Permission> {
        operation(request).needs
    }

    /// Publishing a chat goes with `admin` only as long as no agent type offers
    /// it (HAND-5.14). The first that does needs a permission of its own for it
    /// here, or this fails.
    #[test]
    fn given_an_agent_type_that_can_publish_a_chat_should_need_a_permission_of_its_own() {
        let share = conversation_operation(&ConversationAction::Share).needs;
        if share != Some(Permission::Admin) {
            return;
        }
        let cargo = |args: &[&str]| {
            let mut cargo = std::process::Command::new(env!("CARGO"));
            let cargo = cargo.args(args).current_dir(env!("CARGO_MANIFEST_DIR"));
            let output = cargo.output().unwrap();
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "cargo {args:?}: {error}");
            String::from_utf8(output.stdout).unwrap()
        };
        // Fetches what a build of this crate alone left out, as `cargo` would.
        let version = cargo(&["-vV"]);
        let host = version.lines().find_map(|line| line.strip_prefix("host: "));
        let packages = cargo(&[
            "metadata",
            "--format-version=1",
            "--locked",
            "--filter-platform",
            host.unwrap(),
        ]);
        let packages: serde_json::Value = serde_json::from_str(&packages).unwrap();
        let packages = packages["packages"].as_array().unwrap();
        let mut dirs: Vec<_> = ["byo-agent-kit", "pu-engine"]
            .map(|name| {
                let package = packages.iter().find(|it| it["name"] == name).unwrap();
                let manifest = package["manifest_path"].as_str().unwrap();
                std::path::Path::new(manifest).with_file_name("src")
            })
            .into();
        let (mut offers, mut kit_has_it) = (Vec::new(), false);
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                if path.is_dir() {
                    dirs.push(path);
                } else if name.ends_with(".rs") && !name.ends_with("tests.rs") {
                    let source = std::fs::read_to_string(&path).unwrap();
                    let is_tests = |line: &&str| {
                        !line.starts_with(' ') && line.contains("mod ") && line.ends_with("tests {")
                    };
                    let code = source.lines().take_while(|line| !is_tests(line));
                    for line in code.map(str::trim) {
                        match line {
                            "pub share: bool," => kit_has_it = true,
                            // Two sets of what is offered, put together.
                            "share: self.share || other.share," | "share: false," => {}
                            _ if line.starts_with("share:") || line.contains(".share = ") => {
                                offers.push(format!("{}: {line}", path.display()));
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        assert!(kit_has_it, "sharing has another name now: look for that");
        assert_eq!(offers, [""; 0], "publishing needs its own permission");
    }

    fn browser(op: BrowserOp) -> Request {
        Request::Browser {
            project_root: "/work".into(),
            op,
        }
    }

    fn input(submit: bool) -> Request {
        Request::Input {
            agent_id: "ag-1".into(),
            data: b"y".to_vec(),
            submit,
            cancel_on_disconnect: false,
        }
    }

    #[test]
    fn given_a_request_that_carries_several_operations_should_tell_them_apart() {
        let looks = browser(BrowserOp::Control {
            tab_id: None,
            driver: BrowserDriver::Agent,
        });
        let runs_code = browser(BrowserOp::Eval {
            tab_id: None,
            expression: "1".into(),
        });
        assert_eq!(needs(&looks), Some(Permission::Browser));
        assert_eq!(needs(&runs_code), Some(Permission::BrowserScript));
        assert_eq!(needs(&input(true)), Some(Permission::TerminalInput));
        assert_eq!(needs(&input(false)), Some(Permission::TerminalInput));
    }

    #[test]
    fn given_a_request_within_another_should_be_the_one_within() {
        let inner = browser(BrowserOp::Eval {
            tab_id: None,
            expression: "1".into(),
        });
        let nested = Request::NestedWorktree {
            project_root: "/work".into(),
            parent_worktree_id: "wt-1".into(),
            request: Box::new(inner),
        };
        let elsewhere = Request::MeshPeerCall {
            member: "m-1".into(),
            request: Box::new(nested),
        };
        assert_eq!(needs(&elsewhere), Some(Permission::BrowserScript));
    }

    /// A role that leaves a permission out has to leave something out.
    #[test]
    fn given_every_permission_should_have_an_operation_and_one_name() {
        let used: BTreeSet<_> = all().filter_map(|operation| operation.needs).collect();
        assert_eq!(used, Permission::ALL.into_iter().collect());
        for permission in Permission::ALL {
            let written = serde_json::to_value(permission).unwrap();
            assert_eq!(written, permission.name());
        }
    }

    #[test]
    fn given_what_anyone_may_do_should_be_these_alone() {
        let open: Vec<_> = all()
            .filter(|operation| operation.needs.is_none())
            .collect();
        let names: Vec<_> = open.iter().map(|operation| operation.name).collect();
        let expected = [
            "Identify",
            "WhoAmI",
            "AppProof",
            "CheckGrant",
            "Health",
            "EvaluateGate",
            "EvaluateHookGate",
            // Each answers by the caller's role, tool by tool.
            "OwnToolCatalog",
            "OwnToolCall",
        ];
        assert_eq!(names, expected);
    }
}
