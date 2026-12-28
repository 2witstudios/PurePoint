#![cfg_attr(all(windows, not(test)), deny(clippy::disallowed_methods))]
#![cfg_attr(any(not(windows), test), allow(clippy::disallowed_methods))]

mod address;
mod client;
mod commands;
mod daemon_ctrl;
mod error;
mod machine_identity;
mod output;
mod service;
mod signal_helper;
mod tty;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "pu", about = "PurePoint workspace orchestrator")]
struct Cli {
    /// Route a command to this project; overrides PU_PROJECT_ROOT and cwd
    #[arg(long, global = true, value_name = "ROOT")]
    project: Option<String>,
    /// Use the selected daemon account's Home workspace, without a Git project
    #[arg(long, global = true, conflicts_with = "project")]
    home: bool,
    /// Connect to a specific daemon socket
    #[arg(long, global = true, value_name = "PATH")]
    socket: Option<std::path::PathBuf>,
    /// Only this machine in the mesh (`local`, or a name or ID from `pu
    /// status`). Without it, commands that look cover every machine, and
    /// commands that change something run here unless they are given an ID
    #[arg(long, global = true, value_name = "NAME", conflicts_with = "socket")]
    machine: Option<String>,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize a PurePoint workspace
    Init {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Serve PurePoint's tools to a coding agent over MCP (stdin and stdout)
    #[command(after_help = "Your agent starts this itself. To add it:
  Claude Code:  claude mcp add --scope user purepoint -- pu mcp
  OpenCode:     opencode mcp add --global purepoint -- pu mcp
  Codex:        see https://purepoint.dev/docs/guide/mcp")]
    Mcp {
        /// How the daemon starts it for an agent of its own
        #[arg(long, hide = true)]
        for_agent: bool,
    },
    /// Spawn an agent (chat by default when supported)
    Spawn {
        /// The prompt for the agent (optional if --template or --file provided)
        prompt: Option<String>,
        /// Agent type (default: the template's, else `defaultAgent` in config.yaml)
        #[arg(short, long)]
        agent: Option<String>,
        /// Worktree name
        #[arg(short, long)]
        name: Option<String>,
        /// Base branch; with `--at` a mesh machine, also a full commit ID to
        /// start at exactly (how a repeat with `--op-id` names its start)
        #[arg(short, long, conflicts_with = "home")]
        base: Option<String>,
        /// Spawn in project root (no worktree)
        #[arg(long, conflicts_with = "worktree")]
        root: bool,
        /// Add to existing worktree
        #[arg(short, long, conflicts_with = "home")]
        worktree: Option<String>,
        /// Create a child of this worktree ID on the selected project and machine
        #[arg(long, value_name = "ID", conflicts_with_all = ["root", "worktree", "top_level", "home"])]
        parent_worktree: Option<String>,
        /// Create a top-level worktree even when running in a managed worktree
        #[arg(long, conflicts_with_all = ["root", "worktree", "home"])]
        top_level: bool,
        /// Fetch the base branch from the project's remote first and start the
        /// new worktree from it (fails, creating nothing, if the fetch fails)
        #[arg(long, conflicts_with_all = ["root", "worktree", "home", "parent_worktree"])]
        fetch: bool,
        /// Start the new worktree from the local base as it is, without fetching
        /// (the explicit choice after a failed --fetch)
        #[arg(long, conflicts_with_all = ["root", "worktree", "home", "parent_worktree"])]
        allow_local_base: bool,
        /// Where to run: `local`, or a machine in the mesh (its name or ID).
        /// The new worktree starts at exactly the base's commit here, which
        /// that machine fetches from its own sources
        #[arg(long = "at", value_name = "MACHINE", conflicts_with_all = ["machine"])]
        at: Option<String>,
        /// Repeat an earlier spawn by its operation ID: its answer comes back
        /// and nothing is launched twice (printed when a remote spawn's
        /// connection drops)
        #[arg(long, value_name = "ID")]
        op_id: Option<String>,
        /// With --at <machine>: don't put a base commit no remote branch
        /// holds into the hub's project mirror first (that machine then has
        /// to reach the commit some other way)
        #[arg(long, requires = "at")]
        no_publish: bool,
        /// Use a saved prompt template by name
        #[arg(long, conflicts_with = "file")]
        template: Option<String>,
        /// Read prompt from a file path
        #[arg(long, conflicts_with = "template")]
        file: Option<String>,
        /// Command to run in the terminal (for terminal agents)
        #[arg(long)]
        command: Option<String>,
        /// Variable substitution (KEY=VALUE), repeatable
        #[arg(long = "var", value_name = "KEY=VALUE")]
        vars: Vec<String>,
        /// Launch the bare agent command, ignoring configured launch args (project and machine). --agent-args still apply
        #[arg(long)]
        no_auto: bool,
        /// Extra CLI flags passed directly to the agent (space-separated)
        #[arg(long)]
        agent_args: Option<String>,
        /// Launch agent in plan/architect mode (read-only research)
        #[arg(long, alias = "plan-mode")]
        plan: bool,
        /// Add a trigger preset to the new chat (name in .pu/triggers/)
        #[arg(long, conflicts_with = "home")]
        trigger: Option<String>,
        /// Limit what the agent may do to a role, such as `reviewer` (`pu role list`)
        #[arg(long, value_name = "NAME", conflicts_with = "command")]
        role: Option<String>,
        /// Run the agent as a chat the daemon drives, with no terminal
        #[arg(long, conflicts_with = "terminal")]
        chat: bool,
        /// Run the agent in a terminal even if its configured mode is chat
        #[arg(long)]
        terminal: bool,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Preview or apply the one-time worktree manifest migration on this host
    #[command(
        after_help = "On the project host, update any pre-v0.14 daemon before migrating. Use the current CLI.
\
        In the primary checkout, preview with `pu migrate-worktrees`, then run `pu migrate-worktrees --apply`.
\
        For all registered projects on this host, run `pu migrate-worktrees --all`, then `pu migrate-worktrees --all --apply`.
\
        For a project on another machine, run `pu migrate-worktrees --machine <machine> --project <root there>`, then add `--apply`: that machine's daemon migrates it."
    )]
    MigrateWorktrees {
        /// Use this host's default local registry to migrate all registered projects
        #[arg(long, conflicts_with_all = ["project", "parent"])]
        all: bool,
        /// Back up and replace v1 metadata while a v0.14+ daemon can stay running
        #[arg(long)]
        apply: bool,
        /// Override a child's parent by ID. Use CHILD=root for a top-level worktree
        #[arg(long, value_name = "CHILD=PARENT")]
        parent: Vec<String>,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Show the recorded Git base for a managed worktree, for example before opening its PR
    WorktreeBase {
        /// Read this worktree ID. Without it, use the current managed checkout
        #[arg(short, long, value_name = "ID")]
        worktree: Option<String>,
        /// Verify a child PR still targets the recorded branch
        #[arg(long, value_name = "NUMBER", value_parser = clap::value_parser!(u64).range(1..))]
        verify_pr: Option<u64>,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Show every project's agents and worktrees on every machine. Use
    /// --project for one project, --machine for one machine and --agent for
    /// a single agent
    Status {
        /// Show a single agent, whichever machine it is on
        #[arg(long)]
        agent: Option<String>,
        /// Seconds to wait for the other machines (1-30, default 1)
        #[arg(long, value_name = "SECS", value_parser = clap::value_parser!(u64).range(1..=30))]
        timeout: Option<u64>,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// List, add or remove the projects the daemon serves
    Projects {
        #[command(subcommand)]
        action: ProjectsAction,
    },
    /// List agent instances (saved definitions use `pu agent`)
    Agents {
        #[command(subcommand)]
        action: InventoryAction,
    },
    /// List worktrees
    Worktrees {
        #[command(subcommand)]
        action: InventoryAction,
    },
    /// Bench (suspend) agents — pull them off the court
    #[command(long_about = "Bench (suspend) agents — pull them off the court.\n\n\
        When using --all, the invoking managed agent is excluded.\n\
        Use `pu play <agent_id>` to resume a benched agent.")]
    Bench {
        /// Agent ID to bench
        #[arg(conflicts_with = "all")]
        agent_id: Option<String>,
        /// Bench all the project's active agents on one machine: this one, or --machine
        #[arg(long)]
        all: bool,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Put a benched agent back in play (resume)
    Play {
        /// Agent ID to resume
        agent_id: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Kill agents
    Kill {
        /// Kill specific agent
        #[arg(long, conflicts_with_all = ["worktree", "all"])]
        agent: Option<String>,
        /// Kill all agents in worktree
        #[arg(short, long, conflicts_with = "all")]
        worktree: Option<String>,
        /// Kill all the project's agents on one machine: this one, or --machine
        #[arg(long)]
        all: bool,
        /// Also kill root-level agents (point guards). By default --all only kills worktree agents.
        #[arg(long, requires = "all")]
        include_root: bool,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Attach to an agent's terminal
    Attach {
        /// Agent ID
        agent_id: String,
    },
    /// Read an agent's native conversation (or rendered terminal text)
    Read {
        agent_id: String,
        /// Maximum records; initial read returns the latest records
        #[arg(long, default_value = "50")]
        limit: usize,
        /// Continue forward from a cursor returned by --json
        #[arg(long)]
        since: Option<String>,
        /// Bind an existing agent to its exact native session ID
        #[arg(long = "session")]
        session_id: Option<String>,
        /// Keep printing as the conversation grows (chat agents)
        #[arg(long, short = 'f', conflicts_with_all = ["since", "session_id"])]
        follow: bool,
        #[arg(long)]
        json: bool,
    },
    /// Show a chat agent's conversation and anything it is waiting on
    Chat {
        agent_id: String,
        #[arg(long)]
        json: bool,
    },
    /// Wait for a chat turn or receipt, or for the command a terminal was
    /// started with. Exit code for a chat: 0 finished, 1 failed, 2 stopped or
    /// withdrawn, 3 waiting on you, 4 uncertain, 124 timed out. For a terminal:
    /// the command's own, or 2, 4 or 124 as above (`--json` tells them apart)
    Wait {
        agent_id: String,
        /// Follow the submission with this client request ID
        #[arg(long, conflicts_with = "turn")]
        request_id: Option<String>,
        /// Follow the submission with this turn ID from its receipt
        #[arg(long, visible_alias = "turn-id")]
        turn: Option<String>,
        /// Give up after this many seconds
        #[arg(long)]
        timeout: Option<u64>,
        #[arg(long)]
        json: bool,
    },
    /// Stop a chat agent's running turn, keeping the agent
    Stop {
        agent_id: String,
        #[arg(long)]
        json: bool,
    },
    /// Allow what a chat agent is asking to do
    Approve {
        agent_id: String,
        /// The request to answer, when more than one is pending
        #[arg(long)]
        request: Option<String>,
        /// Also allow the same thing for the rest of the session
        #[arg(long, conflicts_with_all = ["always", "option"])]
        session: bool,
        /// Always allow the same thing
        #[arg(long, conflicts_with = "option")]
        always: bool,
        /// Choose one of the request's options by ID
        #[arg(long)]
        option: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Refuse what a chat agent is asking to do
    Deny {
        agent_id: String,
        /// The request to answer, when more than one is pending
        #[arg(long)]
        request: Option<String>,
        /// Tell the agent why
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Answer a chat agent's question: one answer per question, in order
    Answer {
        agent_id: String,
        /// A choice's label, or your own text
        #[arg(required = true)]
        answers: Vec<String>,
        /// The request to answer, when more than one is pending
        #[arg(long)]
        request: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Show a chat agent's reasoning efforts, or choose one
    Effort {
        agent_id: String,
        /// The effort to use, such as low, medium or high
        level: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Show a chat agent's modes, such as its permission mode, or change it
    Mode {
        agent_id: String,
        /// The mode to use, by ID or label, such as acceptEdits or bypassPermissions
        mode: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// List a chat agent's own settings, or change one
    Setting {
        agent_id: String,
        /// The setting to change
        #[arg(requires = "value")]
        setting_id: Option<String>,
        /// A choice's ID, or true/false for a toggle
        value: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// List the agent's own sessions in this chat agent's worktree
    Sessions {
        agent_id: String,
        #[arg(long)]
        json: bool,
    },
    /// Copy a chat agent's session into a new chat agent
    Fork {
        agent_id: String,
        /// Copy only up to this message
        #[arg(long)]
        at: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Rewind a chat agent to before one of its messages
    Rewind {
        agent_id: String,
        /// The message to rewind to
        item_id: String,
        /// How to rewind, from the session's rewind options
        #[arg(long)]
        option: String,
        #[arg(long)]
        json: bool,
    },
    /// Undo a chat agent's last rewind
    Redo {
        agent_id: String,
        #[arg(long)]
        json: bool,
    },
    /// Run any conversation action, given as JSON, e.g. '{"type":"stats"}'
    Action {
        agent_id: String,
        /// The action, e.g. '{"type":"review","target":{"type":"uncommitted"}}'
        action: String,
        #[arg(long)]
        json: bool,
    },
    /// Read raw PTY bytes for diagnostics (deprecated for monitoring; use read)
    Logs {
        /// Agent ID
        agent_id: String,
        /// Number of bytes to read from tail
        #[arg(long, default_value = "500")]
        tail: usize,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Start, stop or supervise the daemon (systemd/launchd user service)
    Daemon {
        #[command(subcommand)]
        action: commands::daemon::DaemonAction,
    },
    /// The phones and iPads this machine sends push notifications to
    Push {
        #[command(subcommand)]
        action: commands::push::PushAction,
    },
    /// Release an agent's runs left `unknown` by a daemon that died (C12)
    ///
    /// Sweeps each run again and marks the ones confirmed gone `interrupted`,
    /// freeing their capacity. Run it on the agent's own machine.
    Recover {
        /// Agent ID
        agent_id: String,
        /// Mark every unknown run interrupted, whatever the sweep finds
        #[arg(long)]
        mark_interrupted: bool,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Check daemon health
    Health {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Show what agents and other machines did through this daemon
    Audit(commands::audit::Command),
    /// What agents may do: list, show and approve roles
    Role {
        #[command(subcommand)]
        action: commands::role::Action,
    },
    /// How much agents may do with the apps on this computer: show it, or
    /// choose it. Only you can choose, never an agent
    Computer {
        #[command(subcommand)]
        asked: Option<commands::computer::Computer>,
        /// Output as JSON
        #[arg(long, global = true)]
        json: bool,
    },
    /// The agents and terminals here of which PurePoint doesn't know who
    /// started them or told them something. That one is yours, you say in the
    /// app or on your iPhone or iPad: an agent could run this command too
    Whose {
        /// These aren't yours, and you aren't asked about them again
        #[arg(long, value_name = "ID", num_args = 1..)]
        not_mine: Vec<String>,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Your own tools for every agent: MCP servers and programs
    Tool {
        #[command(subcommand)]
        action: commands::tool::Action,
    },
    /// Manage saved prompt templates
    Prompt {
        #[command(subcommand)]
        action: PromptAction,
    },
    /// Manage saved agent definitions
    Agent {
        #[command(subcommand)]
        action: AgentAction,
    },
    /// The skills every agent gets, whatever its harness
    Skills {
        #[command(subcommand)]
        action: Option<SkillsAction>,
    },
    /// Manage swarm compositions
    Swarm {
        #[command(subcommand)]
        action: SwarmAction,
    },
    /// Submit chat text with a receipt, or send text or keys to a terminal
    Send {
        /// Agent ID
        agent_id: String,
        /// Text to send
        text: Option<String>,
        /// Don't append Enter after text
        #[arg(long)]
        no_enter: bool,
        /// Send a control key sequence (e.g., C-c, C-d)
        #[arg(long, conflicts_with = "text")]
        keys: Option<String>,
        /// Chat idempotency key. Reuse it only with the same payload.
        #[arg(long, requires = "text", conflicts_with = "keys")]
        request_id: Option<String>,
        /// Try to steer the current chat turn. Falls back to the next turn in FIFO order.
        #[arg(long, requires = "text", conflicts_with_all = ["keys", "no_enter"])]
        steer: bool,
        /// Queue chat text for the next turn.
        #[arg(long, requires = "text", conflicts_with_all = ["steer", "keys", "no_enter"])]
        queue: bool,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// See your workspace in the PurePoint app: its panes, their tabs and who opened them
    Workspace {
        /// Also list the project's other workspaces
        #[arg(long)]
        all: bool,
        #[command(flatten)]
        target: commands::workspace::Target,
    },
    /// Split, close or focus panes in your workspace
    Pane {
        #[command(flatten)]
        target: commands::workspace::Target,
        #[command(subcommand)]
        action: commands::workspace::PaneAction,
    },
    /// Open, select, move or close tabs in your workspace
    Tab {
        #[command(flatten)]
        target: commands::workspace::Target,
        #[command(subcommand)]
        action: commands::workspace::TabAction,
    },
    /// Make a chat react when its turn ends or its pull request changes
    Trigger {
        #[command(subcommand)]
        action: commands::trigger::Command,
    },
    /// List, switch and run the project's commit checks
    Gate {
        #[command(subcommand)]
        action: GateAction,
    },
    /// Workspace pulse — agents, runtimes, and git stats at a glance
    Pulse {
        /// Seconds to wait for the other machines (1-30, default 1)
        #[arg(long, value_name = "SECS", value_parser = clap::value_parser!(u64).range(1..=30))]
        timeout: Option<u64>,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Show git diffs across agent worktrees
    Diff {
        /// Diff a specific worktree
        #[arg(long)]
        worktree: Option<String>,
        /// Show file summary instead of full diff
        #[arg(long)]
        stat: bool,
        /// Seconds to wait for the other machines (1-30, default 1)
        #[arg(long, value_name = "SECS", value_parser = clap::value_parser!(u64).range(1..=30))]
        timeout: Option<u64>,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Live dashboard showing all agents in real-time
    Watch {
        /// Refresh interval in milliseconds (default: 800)
        #[arg(long)]
        interval: Option<u64>,
        /// Seconds to wait for the other machines (1-30, default 1)
        #[arg(long, value_name = "SECS", value_parser = clap::value_parser!(u64).range(1..=30))]
        timeout: Option<u64>,
    },
    /// Drive the project's tabs in this machine's headless browser (shared with browser
    /// panes in the app; sign-ins are shared by every project)
    Browser {
        /// Tab to act on (an id from `pu browser tabs`; default: the last used)
        #[arg(long, global = true)]
        tab: Option<String>,
        /// Output as JSON
        #[arg(long, global = true)]
        json: bool,
        #[command(subcommand)]
        action: commands::browser::BrowserAction,
    },
    /// Show and drive a phone simulator on this machine (shared with simulator panes in
    /// the app). `pu sim open` first
    Sim {
        /// Which one, by id or name (default: the one this agent opened)
        #[arg(long, global = true)]
        sim: Option<String>,
        /// Output as JSON
        #[arg(long, global = true)]
        json: bool,
        #[command(subcommand)]
        action: commands::sim::SimAction,
    },
    /// Check each agent is installed, signed in and usable as a chat.
    /// Changes nothing
    Doctor {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// The mesh root, joining, grants and revocation (MESH-ROOT)
    Mesh {
        #[command(subcommand)]
        action: commands::mesh::MeshAction,
    },
    /// Remove worktrees, stopping their agents and deleting local and remote branches by default
    Clean {
        /// Remove a specific worktree
        #[arg(long, conflicts_with = "all")]
        worktree: Option<String>,
        /// Remove all the project's worktrees on one machine: this one, or --machine
        #[arg(long)]
        all: bool,
        /// Keep remote branches. Unsaved changes and local-only commits may be lost.
        #[arg(long)]
        local_only: bool,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum PromptAction {
    /// List available prompt templates
    List {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Show a prompt template
    Show {
        /// Template name
        name: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Create a prompt template
    Create {
        /// Template name
        name: String,
        /// Template body
        #[arg(long)]
        body: String,
        /// Description
        #[arg(long, default_value = "")]
        description: String,
        /// Agent type
        #[arg(long, default_value = "claude")]
        agent: String,
        /// Scope: local or global
        #[arg(long, default_value = "local")]
        scope: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Delete a prompt template
    Delete {
        /// Template name
        name: String,
        /// Scope: local or global
        #[arg(long, default_value = "local")]
        scope: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum SkillsAction {
    /// List the skills: PurePoint's, yours and this project's
    List {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Show skills whose copies differed when the harness folders were merged
    Conflicts {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Keep one copy of a conflicting skill and delete the others
    Resolve {
        /// The conflict, as `pu skills conflicts` names it
        id: String,
        /// `current`, a parked copy's source, or `purepoint`
        keep: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum AgentAction {
    /// List agent definitions
    List {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Create an agent definition
    Create {
        /// Agent definition name
        name: String,
        /// Agent type
        #[arg(long, default_value = "claude")]
        agent_type: String,
        /// Prompt template name to use
        #[arg(long)]
        template: Option<String>,
        /// Inline prompt text
        #[arg(long)]
        inline_prompt: Option<String>,
        /// Command to run (for terminal agents)
        #[arg(long)]
        command: Option<String>,
        /// Role its agents start in (`pu role list`)
        #[arg(long, value_name = "NAME")]
        role: Option<String>,
        /// Comma-separated tags
        #[arg(long, default_value = "")]
        tags: String,
        /// Scope: local or global
        #[arg(long, default_value = "local")]
        scope: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Show an agent definition
    Show {
        /// Agent definition name
        name: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Delete an agent definition
    Delete {
        /// Agent definition name
        name: String,
        /// Scope: local or global
        #[arg(long, default_value = "local")]
        scope: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum SwarmAction {
    /// List swarm definitions
    List {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Create a swarm definition
    Create {
        /// Swarm name
        name: String,
        /// Number of worktrees
        #[arg(long, default_value = "1")]
        worktrees: u32,
        /// Worktree template name
        #[arg(long, default_value = "")]
        worktree_template: String,
        /// Roster entry: "agent_def:role:quantity" (repeatable)
        #[arg(long = "roster", value_name = "AGENT:ROLE:QTY")]
        roster: Vec<String>,
        /// Include terminal in swarm
        #[arg(long)]
        include_terminal: bool,
        /// Scope: local or global
        #[arg(long, default_value = "local")]
        scope: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Show a swarm definition
    Show {
        /// Swarm name
        name: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Delete a swarm definition
    Delete {
        /// Swarm name
        name: String,
        /// Scope: local or global
        #[arg(long, default_value = "local")]
        scope: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Run a swarm
    Run {
        /// Swarm name
        name: String,
        /// Variable substitution (KEY=VALUE), repeatable
        #[arg(long = "var", value_name = "KEY=VALUE")]
        vars: Vec<String>,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum InventoryAction {
    /// List every project's on every machine; --project and --machine narrow it
    List {
        /// Filter agent instances by observed state (agents list only)
        #[arg(long, value_parser = ["running", "suspended", "broken", "unknown"])]
        state: Option<String>,
        /// Seconds to wait for the other machines (1-30, default 1)
        #[arg(long, value_name = "SECS", value_parser = clap::value_parser!(u64).range(1..=30))]
        timeout: Option<u64>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum ProjectsAction {
    /// List every machine's projects; --project and --machine narrow it
    List {
        /// Seconds to wait for the other machines (1-30, default 1)
        #[arg(long, value_name = "SECS", value_parser = clap::value_parser!(u64).range(1..=30))]
        timeout: Option<u64>,
        #[arg(long)]
        json: bool,
    },
    /// Add a folder as a project, initializing it if needed (same as `pu init`)
    Add {
        /// Project folder (default: --project, then the current directory)
        path: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Publish a local-only project: add a remote (checked with `git ls-remote`
    /// on that machine) and optionally push the current branch
    Publish {
        /// The remote's URL; credentials in it stay on that machine
        remote: String,
        /// Also push the current branch and track it
        #[arg(long)]
        push: bool,
        /// The remote's name (default: origin)
        #[arg(long = "name", value_name = "REMOTE")]
        remote_name: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Clone a repository onto this machine (or --machine) with that machine's
    /// own git credentials, register it, and print its project ID
    Clone {
        /// The remote's URL
        remote: String,
        /// Destination folder (default: beside the most recent project, else
        /// in Home, named after the repository)
        dir: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Show where this project's new worktrees can go (this machine and
    /// each machine in the mesh, with its checkout there), or set the
    /// default location to `local` or a machine
    Location {
        /// `local`, or a mesh machine's name or ID
        location: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Remove a project from this daemon on every device; its files are kept
    Remove {
        /// Project folder (default: --project, then the current directory)
        path: Option<String>,
        /// Suspend the project's running agents instead of refusing
        #[arg(long)]
        suspend_agents: bool,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum GateAction {
    /// List the project's commit checks and which are on here
    List {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Turn a commit check on, on this machine
    On(commands::gate_checks::Switch),
    /// Turn a commit check off, on this machine
    Off(commands::gate_checks::Switch),
    /// Run the checks that are on for a commit
    PreCommit(commands::gate::Gate),
    /// Run the checks that are on for a push
    PrePush(commands::gate::Gate),
}

/// Let legacy conhost render the ANSI colours `pu` prints. Windows Terminal
/// already does; where the mode cannot be set (output is not a console, e.g.
/// a pipe or file) nothing changes, as with piped output on Unix.
#[cfg(windows)]
fn enable_virtual_terminal() {
    use windows_sys::Win32::System::Console::{
        CONSOLE_MODE, ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle,
        STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetConsoleMode,
    };
    for id in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: GetStdHandle has no preconditions; the Get/SetConsoleMode
        // calls fail harmlessly on a handle that is not a console.
        unsafe {
            let handle = GetStdHandle(id);
            let mut mode: CONSOLE_MODE = 0;
            if GetConsoleMode(handle, &mut mode) != 0 {
                SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
            }
        }
    }
}

fn main() {
    #[cfg(windows)]
    enable_virtual_terminal();
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "__agent-signal")
    {
        signal_helper::run();
        return;
    }
    pu_tools::client::identify_as(identity());
    // Boxed so the command dispatch future, which holds the state of every
    // subcommand, lives on the heap. Windows also needs the larger main-thread
    // stack that build.rs reserves.
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(Box::pin(async_main()));
}

/// Who this command runs for. The credential of a chat's `pu mcp` leaves the
/// environment, so nothing it starts inherits it.
fn identity() -> pu_tools::client::Identity {
    let set = |name| std::env::var(name).ok().filter(|value| !value.is_empty());
    let credential = set(pu_core::config::CREDENTIAL_ENV);
    // SAFETY: no other thread runs yet.
    unsafe { std::env::remove_var(pu_core::config::CREDENTIAL_ENV) };
    pu_tools::client::Identity {
        credential: credential.map(pu_core::protocol::Credential::new),
        run_id: set(pu_core::config::RUN_ID_ENV),
    }
}

/// The ID a command works on, wherever it is.
struct Target<'a> {
    /// `<id>`, or `<machine>:<id>` (C28).
    id: &'a mut String,
    kind: address::IdKind,
    /// It changes something, or could.
    acts: bool,
    json: bool,
}

/// The agent or worktree `command` works on. `spawn --worktree` isn't one: a
/// spawn runs here unless `--at` says where.
fn target(command: &mut Commands) -> Option<Target<'_>> {
    use address::IdKind::{Agent, Worktree};
    let (id, kind, acts, json) = match command {
        Commands::Status {
            agent: Some(id),
            json,
            ..
        } => (id, Agent, false, *json),
        Commands::Read {
            agent_id,
            session_id,
            json,
            ..
        } => (agent_id, Agent, session_id.is_some(), *json),
        Commands::Chat { agent_id, json }
        | Commands::Sessions { agent_id, json }
        | Commands::Wait { agent_id, json, .. }
        | Commands::Logs { agent_id, json, .. } => (agent_id, Agent, false, *json),
        Commands::Effort {
            agent_id,
            level: value,
            json,
        }
        | Commands::Mode {
            agent_id,
            mode: value,
            json,
        }
        | Commands::Setting {
            agent_id,
            value,
            json,
            ..
        } => (agent_id, Agent, value.is_some(), *json),
        Commands::Attach { agent_id } => (agent_id, Agent, true, false),
        Commands::Kill {
            agent: Some(agent_id),
            json,
            ..
        }
        | Commands::Bench {
            agent_id: Some(agent_id),
            json,
            ..
        }
        | Commands::Play { agent_id, json }
        | Commands::Send { agent_id, json, .. }
        | Commands::Stop { agent_id, json }
        | Commands::Approve { agent_id, json, .. }
        | Commands::Deny { agent_id, json, .. }
        | Commands::Answer { agent_id, json, .. }
        | Commands::Fork { agent_id, json, .. }
        | Commands::Rewind { agent_id, json, .. }
        | Commands::Redo { agent_id, json }
        | Commands::Action { agent_id, json, .. }
        | Commands::Recover { agent_id, json, .. } => (agent_id, Agent, true, *json),
        Commands::Trigger { action } => {
            let (id, acts, json) = action.agent()?;
            (id, Agent, acts, json)
        }
        Commands::Diff {
            worktree: Some(id),
            json,
            ..
        }
        | Commands::WorktreeBase {
            worktree: Some(id),
            json,
            ..
        } => (id, Worktree, false, *json),
        Commands::Kill {
            worktree: Some(id),
            json,
            ..
        }
        | Commands::Clean {
            worktree: Some(id),
            json,
            ..
        } => (id, Worktree, true, *json),
        _ => return None,
    };
    Some(Target {
        id,
        kind,
        acts,
        json,
    })
}

/// Find the machine that has the ID the command was given, and run there.
async fn find_target(
    socket: &std::path::Path,
    command: &mut Commands,
) -> Result<(), error::CliError> {
    let any_project = matches!(command, Commands::Diff { .. });
    let recovers = matches!(command, Commands::Recover { .. });
    let Some(target) = target(command) else {
        return Ok(());
    };
    let wanted = commands::locate::Wanted {
        id: target.id,
        kind: target.kind,
        acts: target.acts,
        any_project,
    };
    commands::locate::locate(socket, &wanted)
        .await
        .map_err(|error| output::refused(error, target.json))?;
    if recovers && let Some((_, name)) = address::routed_member() {
        return Err(error::CliError::Other(format!(
            "{} is on {name}. Its runs are recovered there: run `pu recover {}` on {name}",
            target.id, target.id
        )));
    }
    Ok(())
}

/// Arguments that name an agent or a worktree, whatever the command.
const TARGET_ARGS: &[&str] = &[
    "agent_id",
    "agent",
    "worktree",
    "worktree_id",
    "parent_worktree",
];

/// The command (as `pu <name>`) that was given a `<machine>:<id>` address in
/// one of its target arguments ([`TARGET_ARGS`]) although it doesn't take
/// one; `None` when no target argument holds an address.
fn addressed_elsewhere(args: impl IntoIterator<Item = String>) -> Option<String> {
    use clap::CommandFactory as _;
    let matches = Cli::command().try_get_matches_from(args).ok()?;
    let mut names = Vec::new();
    let mut current = &matches;
    while let Some((name, sub)) = current.subcommand() {
        names.push(name.to_string());
        current = sub;
    }
    let addressed = current.ids().any(|id| {
        TARGET_ARGS.contains(&id.as_str())
            && current
                .get_raw(id.as_str())
                .into_iter()
                .flatten()
                .any(|value| value.to_str().and_then(address::parse).is_some())
    });
    addressed.then(|| names.join(" "))
}

/// Resolve `machine` (C28's order): this machine or a roster machine.
/// Outside a mesh (no membership on disk) only `local` resolves, and the
/// local daemon isn't started.
async fn resolve_machine(
    socket_flag: Option<&std::path::PathBuf>,
    machine: &str,
) -> Result<address::Target, error::CliError> {
    use error::CliError;
    if machine == address::LOCAL {
        return Ok(address::Target::Local);
    }
    let socket = match socket_flag {
        Some(socket) => socket.clone(),
        None => pu_core::paths::daemon_socket_path().map_err(|e| CliError::Other(e.to_string()))?,
    };
    let mesh = if address::has_membership(&socket) {
        if socket_flag.is_none() {
            daemon_ctrl::ensure_daemon(&socket).await?;
        }
        address::local_mesh(&socket).await?
    } else {
        None
    };
    let mesh = mesh.as_ref().map(|(mesh, policy)| address::MeshView {
        me: &mesh.member_id,
        roster: &policy.members,
    });
    address::resolve(machine, mesh).map_err(|e| CliError::DaemonError {
        code: e.code.into(),
        message: e.message,
        detail: None,
    })
}

/// `--machine <name>`: resolved and routed as an address's machine is.
async fn route_machine_flag(cli: &mut Cli) -> Result<(), error::CliError> {
    let Some(name) = cli.machine.clone() else {
        return Ok(());
    };
    if let Some(command) = local_only_command(&cli.command) {
        return Err(error::CliError::Other(format!(
            "`pu {command}` works with files on this machine and cannot be used with --machine"
        )));
    }
    let target = resolve_machine(cli.socket.as_ref(), &name).await?;
    cli.machine = None;
    route_to(target);
    Ok(())
}

/// Resolve a `<machine>:<id>` target and choose its route (C28, C29):
/// this machine runs as usual; a mesh machine relays every request through
/// the local daemon. The argument is left as the bare ID.
async fn route_address(cli: &mut Cli) -> Result<(), error::CliError> {
    use error::CliError;
    let Some(Target { id: slot, kind, .. }) = target(&mut cli.command) else {
        // Commands that don't take an address refuse the form rather than
        // send `mini:ag-x` on as an ID.
        // Only target arguments count, never free text such as a name or a
        // prompt (review nit).
        if let Some(name) = addressed_elsewhere(std::env::args()) {
            return Err(CliError::Other(address::not_addressable(&name)));
        }
        return Ok(());
    };
    let Some(parsed) = address::parse(slot) else {
        return Ok(());
    };
    if parsed.kind != kind {
        return Err(CliError::Other(format!(
            "{slot} names a {}, but this takes a {} ID",
            match parsed.kind {
                address::IdKind::Agent => "agent",
                address::IdKind::Worktree => "worktree",
            },
            match kind {
                address::IdKind::Agent => "agent (ag-…)",
                address::IdKind::Worktree => "worktree (wt-…)",
            },
        )));
    }
    let (machine, id) = (parsed.machine.to_string(), parsed.id.to_string());
    if let Some(flag) = cli.machine.as_deref() {
        // Beside an address `--machine` must name the same machine; the
        // flag is then routed as the address would be.
        address::check_machine_flag(flag, &parsed).map_err(CliError::Other)?;
        *slot = id;
        return Ok(());
    }
    let target = resolve_machine(cli.socket.as_ref(), &machine).await?;
    *slot = id;
    route_to(target);
    Ok(())
}

/// Send this invocation to `target`: this machine, or a mesh machine
/// through the local daemon's router (C29).
fn route_to(target: address::Target) {
    address::set_routed(target);
}

async fn async_main() {
    let mut cli = Cli::parse();
    // `pu spawn --at <machine>` (MESH-PLACE): this machine, or a
    // mesh machine (through the router).
    if let Commands::Spawn { at: Some(at), .. } = &cli.command {
        let at = at.clone();
        match resolve_machine(cli.socket.as_ref(), &at).await {
            Ok(target) => route_to(target),
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
    }
    if let Some(root) = &cli.project {
        commands::set_project_override(root.clone());
    }
    // `<machine>:<id>` (C28, C29): resolved before the socket is chosen.
    if let Err(e) = route_address(&mut cli).await {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
    // On this host the CLI migrates in process (a pre-v0.14 daemon may still
    // be running); `--machine` asks that machine's daemon to (below).
    let migrates_here = cli.home
        || (cli.machine.is_none() && cli.socket.is_none())
        || matches!(&cli.command, Commands::MigrateWorktrees { all, parent, .. } if *all || !parent.is_empty());
    if migrates_here
        && let Commands::MigrateWorktrees {
            all,
            apply,
            parent,
            json,
        } = cli.command
    {
        let result = if cli.home {
            Err(error::CliError::Other(
                "worktree migration applies to Git projects on the project host".into(),
            ))
        } else if cli.machine.is_some() || cli.socket.is_some() {
            Err(error::CliError::Other(
                "--all and --parent run on the project host only: there, preview with `pu migrate-worktrees`, then run `pu migrate-worktrees --apply`".into(),
            ))
        } else if all && cli.project.is_some() {
            Err(error::CliError::Other(
                "run migrate-worktrees with either --project or --all".into(),
            ))
        } else {
            commands::worktrees::migrate(all, apply, parent, json)
        };
        if let Err(error) = result {
            eprintln!("error: {error}");
            std::process::exit(1);
        }
        return;
    }
    if let Err(e) = route_machine_flag(&mut cli).await {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
    // Each machine has its own Home: this one's, unless one is named.
    if cli.home && !address::is_remote() {
        address::set_routed(address::Target::Local);
    }
    let custom_socket = cli.socket.is_some();
    let socket = match cli
        .socket
        .map(Ok)
        .unwrap_or_else(pu_core::paths::daemon_socket_path)
    {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    };

    if cli.home {
        match commands::spawn::machine_home_scope(&socket).await {
            Ok(scope) => commands::set_project_override(scope),
            Err(error) => {
                eprintln!("error: {error}");
                std::process::exit(1);
            }
        }
    }

    if let Err(error) = find_target(&socket, &mut cli.command).await {
        eprintln!("error: {error}");
        std::process::exit(1);
    }

    // A command's own exit status (`pu wait`), applied at the end.
    let mut exit_code = 0;
    let result = match cli.command {
        Commands::Init { json } => commands::init::run(&socket, json).await,
        Commands::Mcp { for_agent } => {
            let served = if address::is_remote() {
                Err(error::CliError::Other(
                    "`pu mcp` runs on this machine; its tools take a `machine`".into(),
                ))
            } else {
                commands::mcp::run(&socket, for_agent).await
            };
            // Not a return: that would wait for one more line from stdin.
            if let Err(error) = &served {
                eprintln!("error: {error}");
            }
            std::process::exit(served.is_err().into());
        }
        Commands::MigrateWorktrees { apply, json, .. } => {
            commands::worktrees::migrate_on_daemon(&socket, apply, json).await
        }
        Commands::WorktreeBase {
            worktree,
            verify_pr,
            json,
        } => commands::worktrees::base(&socket, worktree, verify_pr, json).await,
        Commands::Spawn {
            prompt,
            agent,
            name,
            base,
            root,
            worktree,
            parent_worktree,
            top_level,
            fetch,
            allow_local_base,
            at,
            op_id,
            no_publish,
            template,
            file,
            command,
            vars,
            no_auto,
            agent_args,
            plan,
            trigger,
            role,
            chat,
            terminal,
            json,
        } => {
            let mode = if chat {
                Some(pu_core::types::AgentMode::Chat)
            } else if terminal {
                Some(pu_core::types::AgentMode::Terminal)
            } else {
                None
            };
            commands::spawn::run(
                &socket,
                prompt,
                agent,
                name,
                base,
                root,
                worktree,
                parent_worktree,
                top_level,
                template,
                file,
                command,
                vars,
                no_auto,
                agent_args,
                plan,
                trigger,
                role,
                mode,
                cli.home,
                at.is_some(),
                pu_tools::ops::spawn::FetchBase {
                    fetch,
                    allow_local_base,
                    no_publish,
                },
                op_id,
                json,
            )
            .await
        }
        Commands::Bench {
            agent_id,
            all,
            json,
        } => commands::bench::run_bench(&socket, agent_id, all, json).await,
        Commands::Play { agent_id, json } => {
            commands::bench::run_play(&socket, &agent_id, json).await
        }
        Commands::Status {
            agent,
            timeout,
            json,
        } => commands::status::run(&socket, agent, timeout, json).await,
        Commands::Projects { action } => commands::projects::run(&socket, action).await,
        Commands::Agents { action } => {
            commands::inventory::run_list(&socket, pu_core::protocol::InventoryKind::Agents, action)
                .await
        }
        Commands::Worktrees { action } => {
            commands::inventory::run_list(
                &socket,
                pu_core::protocol::InventoryKind::Worktrees,
                action,
            )
            .await
        }
        Commands::Kill {
            agent,
            worktree,
            all,
            include_root,
            json,
        } => commands::kill::run(&socket, agent, worktree, all, include_root, json).await,
        Commands::Attach { agent_id } => commands::attach::run(&socket, &agent_id).await,
        Commands::Read {
            agent_id,
            limit,
            since,
            session_id,
            follow,
            json,
        } => {
            if follow {
                commands::conversation::follow(&socket, &agent_id, limit, json).await
            } else {
                let read = pu_tools::ops::agent::Read {
                    agent_id,
                    limit,
                    since,
                    session_id,
                };
                commands::read::run(&socket, read, json).await
            }
        }
        Commands::Doctor { json } => commands::conversation::doctor(&socket, json).await,
        Commands::Chat { agent_id, json } => {
            commands::conversation::show(&socket, &agent_id, json).await
        }
        Commands::Wait {
            agent_id,
            request_id,
            turn,
            timeout,
            json,
        } => {
            let outcome = match (request_id, turn) {
                (None, None) => commands::wait::run(&socket, &agent_id, timeout, json).await,
                (request_id, turn_id) => {
                    commands::wait::delivery(&socket, &agent_id, request_id, turn_id, timeout, json)
                        .await
                }
            };
            outcome.map(|code| exit_code = code)
        }
        Commands::Stop { agent_id, json } => {
            commands::conversation::stop(&socket, &agent_id, json).await
        }
        Commands::Approve {
            agent_id,
            request,
            session,
            always,
            option,
            json,
        } => {
            let wanted = commands::conversation::approval_kinds(session, always);
            commands::conversation::decide(&socket, &agent_id, request, option, wanted, None, json)
                .await
        }
        Commands::Deny {
            agent_id,
            request,
            reason,
            json,
        } => {
            use pu_core::conversation::OptionKind;
            commands::conversation::decide(
                &socket,
                &agent_id,
                request,
                None,
                &[OptionKind::Deny, OptionKind::Cancel],
                reason,
                json,
            )
            .await
        }
        Commands::Answer {
            agent_id,
            answers,
            request,
            json,
        } => commands::conversation::answer(&socket, &agent_id, request, answers, json).await,
        Commands::Effort {
            agent_id,
            level,
            json,
        } => commands::chat_controls::effort(&socket, &agent_id, level, json).await,
        Commands::Mode {
            agent_id,
            mode,
            json,
        } => commands::chat_controls::mode(&socket, &agent_id, mode, json).await,
        Commands::Setting {
            agent_id,
            setting_id,
            value,
            json,
        } => {
            commands::chat_controls::setting(&socket, &agent_id, setting_id.zip(value), json).await
        }
        Commands::Sessions { agent_id, json } => {
            use pu_core::conversation::ConversationAction;
            commands::chat_controls::action(
                &socket,
                &agent_id,
                ConversationAction::ListSessions,
                json,
            )
            .await
        }
        Commands::Fork { agent_id, at, json } => {
            use pu_core::conversation::ConversationAction;
            let fork = ConversationAction::Fork { at_item_id: at };
            commands::chat_controls::action(&socket, &agent_id, fork, json).await
        }
        Commands::Rewind {
            agent_id,
            item_id,
            option,
            json,
        } => {
            use pu_core::conversation::ConversationAction;
            let rewind = ConversationAction::Rewind {
                item_id,
                option_id: option,
            };
            commands::chat_controls::action(&socket, &agent_id, rewind, json).await
        }
        Commands::Redo { agent_id, json } => {
            use pu_core::conversation::ConversationAction;
            commands::chat_controls::action(&socket, &agent_id, ConversationAction::Redo, json)
                .await
        }
        Commands::Action {
            agent_id,
            action,
            json,
        } => match commands::chat_controls::parse_action(&action) {
            Ok(action) => commands::chat_controls::action(&socket, &agent_id, action, json).await,
            Err(error) => Err(error),
        },
        Commands::Logs {
            agent_id,
            tail,
            json,
        } => commands::logs::run(&socket, &agent_id, tail, json).await,
        Commands::Recover {
            agent_id,
            mark_interrupted,
            json,
        } => commands::recover::run(&socket, &agent_id, mark_interrupted, json).await,
        Commands::Health { json } => commands::health::run(&socket, json).await,
        Commands::Role { action } => commands::role::run(&socket, action).await,
        Commands::Computer { asked, json } => commands::computer::run(&socket, asked, json).await,
        Commands::Whose { not_mine, json } => commands::whose::run(&socket, not_mine, json).await,
        Commands::Tool { action } => commands::tool::run(&socket, action).await,
        Commands::Audit(command) => commands::audit::run(&socket, command).await,
        Commands::Push { action } => commands::push::run(&socket, action).await,
        Commands::Daemon { action } => commands::daemon::run(&socket, custom_socket, action).await,
        Commands::Prompt { action } => match action {
            PromptAction::List { json } => commands::prompt::run_list(&socket, json).await,
            PromptAction::Show { name, json } => {
                commands::prompt::run_show(&socket, &name, json).await
            }
            PromptAction::Create {
                name,
                body,
                description,
                agent,
                scope,
                json,
            } => {
                commands::prompt::run_create(
                    &socket,
                    &name,
                    &body,
                    &description,
                    &agent,
                    &scope,
                    json,
                )
                .await
            }
            PromptAction::Delete { name, scope, json } => {
                commands::prompt::run_delete(&socket, &name, &scope, json).await
            }
        },
        Commands::Skills { action } => match action.unwrap_or(SkillsAction::List { json: false }) {
            SkillsAction::List { json } => commands::skills::run_list(&socket, json).await,
            SkillsAction::Conflicts { json } => {
                commands::skills::run_conflicts(&socket, json).await
            }
            SkillsAction::Resolve { id, keep, json } => {
                commands::skills::run_resolve(&socket, &id, &keep, json).await
            }
        },
        Commands::Agent { action } => match action {
            AgentAction::List { json } => commands::agent_def::run_list(&socket, json).await,
            AgentAction::Create {
                name,
                agent_type,
                template,
                inline_prompt,
                command,
                role,
                tags,
                scope,
                json,
            } => {
                commands::agent_def::run_create(
                    &socket,
                    &name,
                    &agent_type,
                    template,
                    inline_prompt,
                    command,
                    role,
                    &tags,
                    &scope,
                    json,
                )
                .await
            }
            AgentAction::Show { name, json } => {
                commands::agent_def::run_show(&socket, &name, json).await
            }
            AgentAction::Delete { name, scope, json } => {
                commands::agent_def::run_delete(&socket, &name, &scope, json).await
            }
        },
        Commands::Swarm { action } => match action {
            SwarmAction::List { json } => commands::swarm::run_list(&socket, json).await,
            SwarmAction::Create {
                name,
                worktrees,
                worktree_template,
                roster,
                include_terminal,
                scope,
                json,
            } => {
                commands::swarm::run_create(
                    &socket,
                    &name,
                    worktrees,
                    &worktree_template,
                    roster,
                    include_terminal,
                    &scope,
                    json,
                )
                .await
            }
            SwarmAction::Show { name, json } => {
                commands::swarm::run_show(&socket, &name, json).await
            }
            SwarmAction::Delete { name, scope, json } => {
                commands::swarm::run_delete(&socket, &name, &scope, json).await
            }
            SwarmAction::Run { name, vars, json } => {
                commands::swarm::run_run(&socket, &name, vars, json).await
            }
        },
        Commands::Send {
            agent_id,
            text,
            no_enter,
            keys,
            request_id,
            steer,
            queue,
            json,
        } => {
            let message = pu_tools::ops::send::Message {
                text,
                keys,
                no_enter,
                how: commands::send::how(steer, queue),
                request_id,
            };
            commands::send::run(&socket, &agent_id, message, json).await
        }
        Commands::Workspace { all, target } => {
            commands::workspace::run(
                &socket,
                target,
                pu_core::protocol::WorkspaceCommand::Snapshot { all },
            )
            .await
        }
        Commands::Pane { target, action } => {
            commands::workspace::run(&socket, target, commands::workspace::pane_command(action))
                .await
        }
        Commands::Tab { target, action } => {
            commands::workspace::run(&socket, target, commands::workspace::tab_command(action))
                .await
        }
        Commands::Trigger { action } => commands::trigger::run(&socket, action).await,
        Commands::Gate { action } => match action {
            GateAction::List { json } => commands::gate_checks::list(&socket, json).await,
            GateAction::On(check) => check.set(&socket, true).await,
            GateAction::Off(check) => check.set(&socket, false).await,
            GateAction::PreCommit(gate) => gate.run(&socket, "pre-commit").await,
            GateAction::PrePush(gate) => gate.run(&socket, "pre-push").await,
        },
        Commands::Pulse { timeout, json } => commands::pulse::run(&socket, timeout, json).await,
        Commands::Diff {
            worktree,
            stat,
            timeout,
            json,
        } => commands::diff::run(&socket, worktree, stat, timeout, json).await,
        Commands::Watch { interval, timeout } => {
            commands::watch::run(&socket, interval, timeout).await
        }
        Commands::Mesh { action } => commands::mesh::run(&socket, action).await,
        Commands::Sim { sim, json, action } => commands::sim::run(&socket, action, sim, json).await,
        Commands::Browser { tab, json, action } => {
            commands::browser::run(&socket, action, tab, json).await
        }
        Commands::Clean {
            worktree,
            all,
            local_only,
            json,
        } => commands::clean::run(&socket, worktree, all, local_only, json).await,
    };

    if let Err(e) = result {
        if !matches!(e, error::CliError::Reported) {
            let machine = address::routed_member().map(|(_, name)| name);
            eprintln!("error: {}", e.line(machine));
            if let Some(hint) = output::hint::command(&e) {
                eprintln!("  {hint}");
            }
        }
        std::process::exit(1);
    }
    if exit_code != 0 {
        std::process::exit(exit_code);
    }
}

/// Commands that read or write files on this machine cannot run on another.
fn local_only_command(command: &Commands) -> Option<&'static str> {
    match command {
        Commands::Init { .. } => Some("init"),
        Commands::Gate {
            action: GateAction::PreCommit(_),
        } => Some("gate pre-commit"),
        Commands::Gate {
            action: GateAction::PrePush(_),
        } => Some("gate pre-push"),
        Commands::Mesh { .. } => Some("mesh"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run `parse` on the stack build.rs gives `pu`: a debug parse of the
    /// whole command tree needs about the 2 MiB a test thread has, and more
    /// on Windows.
    fn on_pus_stack<T: Send + 'static>(parse: impl FnOnce() -> T + Send + 'static) -> T {
        std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(parse)
            .unwrap()
            .join()
            .unwrap()
    }

    impl Cli {
        /// Every parse here, in place of clap's own.
        fn try_parse_from<T>(args: impl IntoIterator<Item = T>) -> Result<Self, clap::Error>
        where
            T: Into<std::ffi::OsString> + Clone,
        {
            let args: Vec<std::ffi::OsString> = args.into_iter().map(Into::into).collect();
            on_pus_stack(move || <Self as clap::Parser>::try_parse_from(args))
        }
    }

    #[test]
    fn given_an_addressable_command_should_expose_its_target_slot() {
        let slot = |args: &[&str]| {
            let mut cli = Cli::try_parse_from(args).unwrap();
            target(&mut cli.command).map(|target| (target.id.clone(), target.kind))
        };
        use address::IdKind::{Agent, Worktree};
        assert_eq!(
            slot(&["pu", "read", "m:ag-1"]),
            Some(("m:ag-1".into(), Agent))
        );
        assert_eq!(
            slot(&["pu", "logs", "m:ag-1"]),
            Some(("m:ag-1".into(), Agent))
        );
        assert_eq!(
            slot(&["pu", "attach", "m:ag-1"]),
            Some(("m:ag-1".into(), Agent))
        );
        assert_eq!(
            slot(&["pu", "send", "m:ag-1", "hi"]),
            Some(("m:ag-1".into(), Agent))
        );
        assert_eq!(
            slot(&["pu", "wait", "m:ag-1", "--request-id", "r1"]),
            Some(("m:ag-1".into(), Agent))
        );
        assert_eq!(
            slot(&["pu", "status", "--agent", "m:ag-1"]),
            Some(("m:ag-1".into(), Agent))
        );
        assert_eq!(
            slot(&["pu", "kill", "--agent", "m:ag-1"]),
            Some(("m:ag-1".into(), Agent))
        );
        assert_eq!(
            slot(&["pu", "kill", "--worktree", "m:wt-1"]),
            Some(("m:wt-1".into(), Worktree))
        );
        assert_eq!(
            slot(&["pu", "clean", "--worktree", "m:wt-1"]),
            Some(("m:wt-1".into(), Worktree))
        );
        assert_eq!(
            slot(&["pu", "trigger", "pause", "m:ag-1", "tr-1"]),
            Some(("m:ag-1".into(), Agent))
        );
        assert_eq!(slot(&["pu", "status"]), None);
        assert_eq!(slot(&["pu", "spawn", "hello"]), None);
    }

    /// An ID on two machines is only guessed at by a command that reads.
    #[test]
    fn given_an_id_command_should_know_whether_it_changes_something() {
        let acts = |args: &[&str]| {
            let mut cli = Cli::try_parse_from(args).unwrap();
            target(&mut cli.command).unwrap().acts
        };
        for reads in [
            &["pu", "read", "ag-1"][..],
            &["pu", "wait", "ag-1"],
            &["pu", "mode", "ag-1"],
            &["pu", "diff", "--worktree", "wt-1"],
            &["pu", "trigger", "list", "ag-1"],
        ] {
            assert!(!acts(reads), "{reads:?}");
        }
        for changes in [
            &["pu", "send", "ag-1", "hi"][..],
            &["pu", "read", "ag-1", "--session", "s"],
            &["pu", "mode", "ag-1", "plan"],
            &["pu", "setting", "ag-1", "fast", "true"],
            &["pu", "bench", "ag-1"],
            &["pu", "clean", "--worktree", "wt-1"],
            &["pu", "trigger", "remove", "ag-1", "tr-1"],
        ] {
            assert!(acts(changes), "{changes:?}");
        }
    }

    #[test]
    fn given_an_address_only_in_free_text_should_not_refuse_the_command() {
        let elsewhere = |list: &[&str]| {
            let args: Vec<String> = list.iter().map(|s| s.to_string()).collect();
            on_pus_stack(move || addressed_elsewhere(args))
        };
        assert_eq!(
            elsewhere(&["pu", "spawn", "--name", "fix:ag-12", "hi"]),
            None
        );
        assert_eq!(elsewhere(&["pu", "spawn", "look at mini:ag-1"]), None);
        assert_eq!(
            elsewhere(&["pu", "spawn", "--worktree", "mini:wt-1", "hi"]).as_deref(),
            Some("spawn")
        );
        assert_eq!(
            elsewhere(&["pu", "spawn", "--worktree", "wt-1", "hi"]),
            None
        );
    }

    /// C42: a preset stands in for `--ops`; one of them is needed.
    #[test]
    fn given_mesh_grant_should_take_a_preset_or_ops() {
        use commands::mesh::MeshAction;
        let grant = |args: &[&str]| {
            let mut argv = vec!["pu", "mesh", "grant", "--from", "m-a", "--to", "m-b"];
            argv.extend_from_slice(args);
            Cli::try_parse_from(argv)
        };
        let cli = grant(&["--preset", "control"]).unwrap();
        assert!(matches!(
            cli.command,
            Commands::Mesh {
                action: MeshAction::Grant { ref preset, ref ops, .. }
            } if preset.as_deref() == Some("control") && ops.is_empty()
        ));
        assert!(grant(&["--ops", "input"]).is_ok());
        assert!(grant(&[]).is_err(), "neither ops nor a preset");
        assert!(grant(&["--preset", "admin"]).is_err(), "not a preset");
    }

    /// Rev 2.8.4 ruling 16: `--ops` and `--projects` are optional lists.
    #[test]
    fn given_mesh_ungrant_should_take_optional_ops_and_projects() {
        use commands::mesh::MeshAction;
        let ungrant = |args: &[&str]| {
            let mut argv = vec!["pu", "mesh", "ungrant", "--from", "m-a", "--to", "m-b"];
            argv.extend_from_slice(args);
            Cli::try_parse_from(argv)
        };
        assert!(matches!(
            ungrant(&[]).unwrap().command,
            Commands::Mesh {
                action: MeshAction::Ungrant {
                    ops: None,
                    projects: None,
                    ..
                }
            }
        ));
        let cli = ungrant(&["--ops", "spawn,kill", "--projects", "p1"]).unwrap();
        assert!(matches!(
            cli.command,
            Commands::Mesh {
                action: MeshAction::Ungrant { ref ops, ref projects, .. }
            } if ops.as_deref() == Some(&["spawn".to_string(), "kill".to_string()][..])
                && projects.as_deref() == Some(&["p1".to_string()][..])
        ));
        assert!(matches!(
            ungrant(&["--unscoped"]).unwrap().command,
            Commands::Mesh {
                action: MeshAction::Ungrant {
                    unscoped: true,
                    projects: None,
                    ..
                }
            }
        ));
        assert!(ungrant(&["--unscoped", "--projects", "p1"]).is_err());
        assert!(
            Cli::try_parse_from(["pu", "mesh", "ungrant", "--from", "m-a"]).is_err(),
            "--to is required"
        );
    }

    /// C46, V8: `pu mesh approve` takes a preset or ops, not both.
    #[test]
    fn given_mesh_approve_should_take_a_preset_or_ops() {
        use commands::mesh::MeshAction;
        let approve = |args: &[&str]| {
            let mut argv = vec!["pu", "mesh", "approve", "d-x"];
            argv.extend_from_slice(args);
            Cli::try_parse_from(argv)
        };
        assert!(matches!(
            approve(&[]).unwrap().command,
            Commands::Mesh {
                action: MeshAction::Approve {
                    preset: None,
                    ops: None,
                    to: None,
                    ..
                }
            }
        ));
        let cli = approve(&["--ops", "status,attach", "--to", "m-a"]).unwrap();
        assert!(matches!(
            cli.command,
            Commands::Mesh {
                action: MeshAction::Approve { ref ops, ref to, .. }
            } if ops.as_deref() == Some(&["status".to_string(), "attach".to_string()][..])
                && to.as_deref() == Some("m-a")
        ));
        assert!(approve(&["--preset", "control"]).is_ok());
        assert!(approve(&["--preset", "admin"]).is_err(), "not a preset");
        assert!(approve(&["--preset", "view", "--ops", "status"]).is_err());
        for verb in ["invite", "pending"] {
            assert!(Cli::try_parse_from(["pu", "mesh", verb, "--json"]).is_ok());
        }
        assert!(Cli::try_parse_from(["pu", "mesh", "refuse", "m-x"]).is_ok());
    }

    /// V8: a code a terminal or a chat broke over lines still joins.
    #[test]
    fn given_mesh_join_should_take_a_code_in_pieces() {
        use commands::mesh::MeshAction;
        let cli = Cli::try_parse_from(["pu", "mesh", "join", "pu-abc", "def"]).unwrap();
        assert!(matches!(
            cli.command,
            Commands::Mesh { action: MeshAction::Join { ref code, .. } } if code.concat() == "pu-abcdef"
        ));
    }

    #[test]
    fn given_a_view_should_take_a_timeout_and_no_scope_flags() {
        for view in [
            &["status"][..],
            &["agents", "list"],
            &["worktrees", "list"],
            &["projects", "list"],
            &["pulse"],
            &["diff"],
            &["watch"],
        ] {
            let with = |more: &[&str]| {
                let args: Vec<_> = ["pu"].iter().chain(view).chain(more).copied().collect();
                Cli::try_parse_from(args).is_ok()
            };
            assert!(with(&["--timeout", "10"]), "{view:?}");
            for refused in [&["--timeout", "0"][..], &["--mesh"], &["--global"]] {
                assert!(!with(refused), "{view:?} {refused:?}");
            }
        }
    }

    #[tokio::test]
    async fn given_a_local_address_should_run_here_with_the_bare_id() {
        let mut cli = Cli::try_parse_from(["pu", "read", "local:ag-1"]).unwrap();
        route_address(&mut cli).await.unwrap();
        assert!(matches!(&cli.command, Commands::Read { agent_id, .. } if agent_id == "ag-1"));
        assert_eq!(cli.machine, None);
        assert_eq!(client::mesh_member(), None);
    }

    #[tokio::test]
    async fn given_a_plain_id_or_path_should_leave_it_alone() {
        let mut cli = Cli::try_parse_from(["pu", "send", "ag-1", "C:\\x"]).unwrap();
        route_address(&mut cli).await.unwrap();
        assert!(
            matches!(&cli.command, Commands::Send { agent_id, text: Some(t), .. }
                if agent_id == "ag-1" && t == "C:\\x")
        );
    }

    #[tokio::test]
    async fn given_the_wrong_kind_of_id_or_another_machine_flag_should_refuse() {
        let mut cli = Cli::try_parse_from(["pu", "kill", "--worktree", "local:ag-1"]).unwrap();
        let error = route_address(&mut cli).await.unwrap_err().to_string();
        assert!(error.contains("worktree (wt-"), "{error}");
        let mut cli =
            Cli::try_parse_from(["pu", "--machine", "studio", "read", "mini:ag-1"]).unwrap();
        let error = route_address(&mut cli).await.unwrap_err().to_string();
        assert!(error.contains("different machines"), "{error}");
        // The same name on both is that machine, with the bare ID.
        let mut cli =
            Cli::try_parse_from(["pu", "--machine", "studio", "read", "studio:ag-1"]).unwrap();
        route_address(&mut cli).await.unwrap();
        assert!(matches!(&cli.command, Commands::Read { agent_id, .. } if agent_id == "ag-1"));
        assert_eq!(cli.machine.as_deref(), Some("studio"));
    }

    #[test]
    fn given_chat_control_commands_should_parse_their_arguments() {
        for args in [
            vec!["pu", "effort", "ag-1"],
            vec!["pu", "effort", "ag-1", "high", "--json"],
            vec!["pu", "setting", "ag-1"],
            vec!["pu", "setting", "ag-1", "fast_mode", "true"],
            vec!["pu", "sessions", "ag-1", "--json"],
            vec!["pu", "fork", "ag-1"],
            vec!["pu", "fork", "ag-1", "--at", "user-3"],
            vec!["pu", "rewind", "ag-1", "user-3", "--option", "files"],
            vec!["pu", "redo", "ag-1"],
            vec!["pu", "action", "ag-1", r#"{"type":"stats"}"#, "--json"],
        ] {
            assert!(Cli::try_parse_from(&args).is_ok(), "{args:?}");
        }
        for args in [
            vec!["pu", "setting", "ag-1", "fast_mode"],
            vec!["pu", "rewind", "ag-1", "user-3"],
            vec!["pu", "action", "ag-1"],
        ] {
            assert!(Cli::try_parse_from(&args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn given_read_command_should_accept_native_session_and_incremental_cursor() {
        // given / when
        let cli = Cli::try_parse_from([
            "pu",
            "read",
            "ag-one",
            "--session",
            "exact",
            "--since",
            "cursor",
            "--limit",
            "10",
            "--json",
        ]);
        // then
        assert!(cli.is_ok());
    }

    #[test]
    fn given_lists_and_an_explicit_scope_should_parse() {
        for args in [
            vec!["pu", "projects", "list", "--json"],
            vec!["pu", "projects", "add", "--json"],
            vec!["pu", "projects", "add", "/project"],
            vec![
                "pu",
                "projects",
                "remove",
                "/project",
                "--suspend-agents",
                "--json",
            ],
            vec!["pu", "agents", "list", "--state", "running", "--json"],
            vec!["pu", "worktrees", "list", "--json"],
        ] {
            assert!(Cli::try_parse_from(args).is_ok());
        }
        let cli = Cli::try_parse_from([
            "pu",
            "agents",
            "list",
            "--project",
            "/project",
            "--socket",
            "/test.sock",
        ])
        .unwrap();
        assert_eq!(cli.project.as_deref(), Some("/project"));
        assert_eq!(cli.socket, Some(std::path::PathBuf::from("/test.sock")));
        assert!(Cli::try_parse_from(["pu", "agents", "list", "--state", "idle"]).is_err());
    }

    #[test]
    fn given_machine_flag_should_parse_globally_and_conflict_with_socket() {
        let cli = Cli::try_parse_from(["pu", "agents", "list", "--machine", "studio"]).unwrap();
        assert_eq!(cli.machine.as_deref(), Some("studio"));
        assert!(Cli::try_parse_from(["pu", "--machine", "a", "--socket", "/s", "health"]).is_err());
    }

    #[test]
    fn given_spawn_flags_should_accept_the_default_and_each_mode_with_plan() {
        for (flag, expected) in [
            (None, (false, false)),
            (Some("--chat"), (true, false)),
            (Some("--terminal"), (false, true)),
        ] {
            let args = ["pu", "spawn", "--root", "--plan"].into_iter().chain(flag);
            let cli = Cli::try_parse_from(args).unwrap();
            assert!(
                matches!(cli.command, Commands::Spawn { chat, terminal, plan: true, .. }
                if (chat, terminal) == expected)
            );
        }

        assert!(Cli::try_parse_from(["pu", "spawn", "--chat", "--terminal"]).is_err());
        assert!(Cli::try_parse_from(["pu", "spawn", "--root", "--plan-mode"]).is_ok());
    }

    #[test]
    fn given_spawn_fetch_flags_and_at_should_parse_as_c6() {
        let cli = Cli::try_parse_from([
            "pu", "spawn", "--at", "mini", "--fetch", "--name", "x", "--base", "main",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Commands::Spawn { fetch: true, allow_local_base: false, at: Some(ref at), .. } if at == "mini"
        ));
        assert!(
            Cli::try_parse_from(["pu", "spawn", "--at", "a", "--machine", "b"]).is_err(),
            "--at and --machine name one machine"
        );
        let local =
            Cli::try_parse_from(["pu", "spawn", "--allow-local-base", "--name", "x"]).unwrap();
        assert!(matches!(
            local.command,
            Commands::Spawn {
                allow_local_base: true,
                ..
            }
        ));
        assert!(Cli::try_parse_from(["pu", "spawn", "--root", "--fetch"]).is_err());
        assert!(Cli::try_parse_from(["pu", "spawn", "--worktree", "wt-1", "--fetch"]).is_err());
    }

    #[test]
    fn given_doctor_without_a_machine_should_parse_as_the_agent_check() {
        // given / when
        let cli = Cli::try_parse_from(["pu", "doctor", "--json"]).unwrap();

        // then
        assert_eq!(cli.machine, None);
        assert!(matches!(cli.command, Commands::Doctor { json: true }));
    }

    #[test]
    fn given_doctor_should_take_the_global_machine_flag_and_json() {
        // given / when
        let cli = Cli::try_parse_from(["pu", "doctor", "--machine", "studio", "--json"]).unwrap();

        // then
        assert_eq!(cli.machine.as_deref(), Some("studio"));
        assert!(matches!(cli.command, Commands::Doctor { json: true }));
    }

    #[test]
    fn given_local_file_commands_should_be_rejected_for_machines() {
        for (args, name) in [
            (vec!["pu", "init"], "init"),
            (vec!["pu", "gate", "pre-commit"], "gate pre-commit"),
            (vec!["pu", "gate", "pre-push"], "gate pre-push"),
            (vec!["pu", "mesh", "status"], "mesh"),
        ] {
            let cli = Cli::try_parse_from(args).unwrap();
            assert_eq!(local_only_command(&cli.command), Some(name));
        }
        for args in [
            vec!["pu", "status"],
            vec!["pu", "gate", "list"],
            vec!["pu", "gate", "on", "before-push", "make test"],
        ] {
            let cli = Cli::try_parse_from(args).unwrap();
            assert_eq!(local_only_command(&cli.command), None);
        }
    }

    #[test]
    fn given_tab_move_should_require_a_destination() {
        assert!(Cli::try_parse_from(["pu", "tab", "move", "t4"]).is_err());
        assert!(
            Cli::try_parse_from([
                "pu",
                "tab",
                "move",
                "t4",
                "--to",
                "p1",
                "--new-pane",
                "right"
            ])
            .is_err()
        );
        let cli =
            Cli::try_parse_from(["pu", "tab", "move", "t4", "--to", "p1", "--index", "2"]).unwrap();
        assert!(matches!(
            cli.command,
            Commands::Tab {
                action: commands::workspace::TabAction::Move {
                    tab: 4,
                    to: Some(1),
                    index: Some(2),
                    new_pane: None
                },
                ..
            }
        ));
    }

    #[test]
    fn given_bare_ids_should_be_rejected_for_refs() {
        assert!(Cli::try_parse_from(["pu", "tab", "close", "4"]).is_err());
        assert!(Cli::try_parse_from(["pu", "pane", "close", "2"]).is_err());
    }

    #[test]
    fn given_pane_focus_without_target_should_be_rejected() {
        assert!(Cli::try_parse_from(["pu", "pane", "focus"]).is_err());
        assert!(Cli::try_parse_from(["pu", "pane", "focus", "--direction", "left"]).is_ok());
    }

    #[test]
    fn given_workspace_flag_after_subcommand_should_apply_to_tab() {
        let cli = Cli::try_parse_from([
            "pu",
            "tab",
            "close",
            "t3",
            "--workspace",
            "ws-ag-b",
            "--json",
        ])
        .unwrap();
        match cli.command {
            Commands::Tab { target, .. } => {
                assert_eq!(target.workspace.as_deref(), Some("ws-ag-b"));
                assert!(target.json);
            }
            _ => panic!("expected tab"),
        }
    }
}
