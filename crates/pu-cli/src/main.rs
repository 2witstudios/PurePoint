#![cfg_attr(all(windows, not(test)), deny(clippy::disallowed_methods))]
#![cfg_attr(any(not(windows), test), allow(clippy::disallowed_methods))]

mod address;
mod client;
mod commands;
mod daemon_ctrl;
mod error;
mod machine_identity;
mod machine_target;
mod output;
mod phone;
#[cfg(windows)]
mod phone_windows;
mod service;
mod signal_helper;
mod skill;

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
    /// Run on a registered machine's daemon over SSH (see `pu machine`)
    #[arg(long, global = true, value_name = "NAME", conflicts_with = "socket")]
    machine: Option<String>,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Read and post to the shared project channel (does not wake agents)
    Channel {
        #[arg(long, global = true)]
        project_root: Option<String>,
        #[command(subcommand)]
        action: commands::channel::ChannelAction,
    },
    /// Initialize a PurePoint workspace
    Init {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Spawn an agent (chat by default when supported)
    Spawn {
        /// The prompt for the agent (optional if --template or --file provided)
        prompt: Option<String>,
        /// Agent type (default: claude)
        #[arg(short, long)]
        agent: Option<String>,
        /// Worktree name
        #[arg(short, long)]
        name: Option<String>,
        /// Base branch; with `--at` a mesh computer, also a full commit ID to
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
        /// Where to run: `local`, a computer in the mesh (its name or ID), or
        /// a registered SSH machine. In the mesh the new worktree starts at
        /// exactly the base's commit here, which that computer fetches from
        /// its own sources
        #[arg(long = "at", value_name = "LOCATION", conflicts_with_all = ["machine"])]
        at: Option<String>,
        /// Repeat an earlier spawn by its operation ID: its answer comes back
        /// and nothing is launched twice (printed when a remote spawn's
        /// connection drops)
        #[arg(long, value_name = "ID", requires = "at")]
        op_id: Option<String>,
        /// With --at <computer>: don't put a base commit no remote branch
        /// holds into the hub's project mirror first (that computer then has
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
        /// Disable event triggers for this agent
        #[arg(long)]
        no_trigger: bool,
        /// Bind an idle trigger to this agent (name of trigger in .pu/triggers/)
        #[arg(long, conflicts_with_all = ["no_trigger", "home"])]
        trigger: Option<String>,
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
        For a project on another computer, run `pu migrate-worktrees --machine <computer> --project <root there>`, then add `--apply`: that computer's daemon migrates it."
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
    /// Show the machine board: every project's agents and worktrees
    /// (deprecated alias: --global). Use --project for one project's view
    /// and --agent for a single agent
    Status {
        /// Deprecated: machine scope is the default; use --project to narrow
        #[arg(long, hide = true, conflicts_with_all = ["agent", "project", "home"])]
        global: bool,
        /// Show single agent status (`<computer>:<agent-id>` for another computer)
        #[arg(long)]
        agent: Option<String>,
        /// Every computer in the mesh at once: its health and its agents
        #[arg(long, conflicts_with_all = ["agent", "global", "project", "home"])]
        mesh: bool,
        /// With --mesh: seconds to wait for each computer (1-30, default 3)
        #[arg(long, requires = "mesh", value_name = "SECS")]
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
    /// List worktrees known to the daemon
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
        /// Bench all active agents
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
        /// Kill all agents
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
    /// Wait for a chat turn or receipt. Exit code: 0 finished, 1 failed,
    /// 2 stopped or withdrawn, 3 waiting on you, 4 uncertain, 124 timed out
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
    /// Run Point Guard on this Linux or Windows host so mesh devices get its chat
    Phone {
        #[command(subcommand)]
        action: commands::phone::PhoneAction,
    },
    /// The phones and iPads this machine sends push notifications to
    Push {
        #[command(subcommand)]
        action: commands::push::PushAction,
    },
    /// Release an agent's runs left `unknown` by a daemon that died (C12)
    ///
    /// Sweeps each run again and marks the ones confirmed gone `interrupted`,
    /// freeing their capacity. Local only.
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
    /// Manage scheduled tasks
    Schedule {
        #[command(subcommand)]
        action: ScheduleAction,
    },
    /// Manage event-driven triggers
    Trigger {
        #[command(subcommand)]
        action: TriggerAction,
    },
    /// Evaluate git hook gates
    Gate {
        /// Event type: pre-commit or pre-push
        event: String,
        /// Project root path
        #[arg(long)]
        project_root: Option<String>,
        #[arg(long, hide = true, requires = "project_root")]
        git_hook: bool,
        #[arg(long, hide = true, requires = "git_hook")]
        remote_name: Option<String>,
    },
    /// Workspace pulse — agents, runtimes, and git stats at a glance
    Pulse {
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
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Live dashboard showing all agents in real-time
    Watch {
        /// Refresh interval in milliseconds (default: 800)
        #[arg(long)]
        interval: Option<u64>,
    },
    /// Drive the project's headless browser (shared with browser panes in the app)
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
    /// Check each agent is installed, signed in and usable as a chat; with
    /// `--machine <name>`, check that machine for settings that drop connections.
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
    /// Manage machines reachable over SSH (use with --machine)
    Machine {
        #[command(subcommand)]
        action: commands::machine::MachineAction,
    },
    /// Remove worktrees, stopping their agents and deleting local and remote branches by default
    Clean {
        /// Remove a specific worktree
        #[arg(long, conflicts_with = "all")]
        worktree: Option<String>,
        /// Remove all worktrees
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
    /// List across all registered projects by default; --project narrows the scope
    List {
        #[arg(long, conflicts_with = "project")]
        global: bool,
        /// Filter agent instances by observed state (agents list only)
        #[arg(long, value_parser = ["running", "suspended", "broken", "unknown"])]
        state: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum ProjectsAction {
    /// List all registered projects by default; --project narrows the scope
    List {
        #[arg(long, conflicts_with = "project")]
        global: bool,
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
    /// Show where this project's new worktrees can go (this computer and
    /// each computer in the mesh, with its checkout there), or set the
    /// default location to `local` or a computer
    Location {
        /// `local`, or a mesh computer's name or ID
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
enum ScheduleAction {
    /// List schedules
    List {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Create a schedule
    Create {
        /// Schedule name
        name: String,
        /// Recurrence: none, hourly, daily, weekdays, weekly, monthly
        #[arg(long, default_value = "none")]
        recurrence: String,
        /// Start time (RFC 3339 or YYYY-MM-DDTHH:MM:SS)
        #[arg(long)]
        start_at: String,
        /// Trigger type: agent-def, swarm-def, inline-prompt
        #[arg(long = "trigger")]
        trigger_type: String,
        /// Trigger name (for agent-def or swarm-def triggers)
        #[arg(long)]
        trigger_name: Option<String>,
        /// Trigger prompt (for inline-prompt trigger)
        #[arg(long)]
        trigger_prompt: Option<String>,
        /// Agent type for inline-prompt trigger
        #[arg(long, default_value = "claude")]
        agent: String,
        /// Variable substitution (KEY=VALUE), repeatable
        #[arg(long = "var", value_name = "KEY=VALUE")]
        vars: Vec<String>,
        /// Scope: local or global
        #[arg(long, default_value = "local")]
        scope: String,
        /// Spawn as root agent (in project root, not a worktree)
        #[arg(long)]
        root: bool,
        /// Worktree/branch name (required when not --root)
        #[arg(long = "name")]
        agent_name: Option<String>,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Show a schedule
    Show {
        /// Schedule name
        name: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Delete a schedule
    Delete {
        /// Schedule name
        name: String,
        /// Scope: local or global
        #[arg(long, default_value = "local")]
        scope: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Enable a schedule
    Enable {
        /// Schedule name
        name: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Disable a schedule
    Disable {
        /// Schedule name
        name: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum TriggerAction {
    /// List triggers
    List {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Show a trigger
    Show {
        /// Trigger name
        name: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Create a trigger
    Create {
        /// Trigger name
        name: String,
        /// Event type: agent_idle, pre_commit, pre_push
        #[arg(long = "on")]
        event: String,
        /// Description
        #[arg(long)]
        description: Option<String>,
        /// Inject text (repeatable, creates sequence steps)
        #[arg(long)]
        inject: Vec<String>,
        /// Gate command (repeatable, creates gate-only sequence steps)
        #[arg(long)]
        gate: Vec<String>,
        /// Scope: local or global
        #[arg(long, default_value = "local")]
        scope: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Delete a trigger
    Delete {
        /// Trigger name
        name: String,
        /// Scope: local or global
        #[arg(long, default_value = "local")]
        scope: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Assign a trigger to an idle agent
    Assign {
        /// Agent ID
        agent_id: String,
        /// Trigger name
        trigger_name: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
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
    // Boxed so the command dispatch future, which holds the state of every
    // subcommand, lives on the heap. Windows also needs the larger main-thread
    // stack that build.rs reserves.
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(Box::pin(async_main()));
}

/// `pu status --mesh` runs on this computer only (C31): never with
/// `--machine`, whichever side of the subcommand it is given on.
fn check_mesh_status_target(cli: &Cli) -> Result<(), error::CliError> {
    if matches!(cli.command, Commands::Status { mesh: true, .. }) && cli.machine.is_some() {
        return Err(error::CliError::Other(
            "`pu status --mesh` runs on this computer and asks every other one; it can't be used with --machine".into(),
        ));
    }
    Ok(())
}

/// The argument a command addresses with `<machine>:<id>` (C28), and the
/// kind of ID it takes there.
fn address_slot(command: &mut Commands) -> Option<(&mut String, address::IdKind)> {
    use address::IdKind;
    match command {
        Commands::Status {
            agent: Some(id), ..
        }
        | Commands::Kill {
            agent: Some(id), ..
        }
        | Commands::Attach { agent_id: id }
        | Commands::Read { agent_id: id, .. }
        | Commands::Logs { agent_id: id, .. }
        | Commands::Send { agent_id: id, .. }
        | Commands::Wait { agent_id: id, .. }
        | Commands::Play { agent_id: id, .. } => Some((id, IdKind::Agent)),
        Commands::Kill {
            worktree: Some(id), ..
        } => Some((id, IdKind::Worktree)),
        _ => None,
    }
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

/// Resolve `machine` (C28's order, MESH-SSH): this computer, a roster
/// computer, or a trusted SSH machine. Outside a mesh (no membership on
/// disk) only SSH names resolve, and the local daemon isn't started.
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
    let registry = machine_target::load_registry().unwrap_or_default();
    let places = address::Places {
        mesh: mesh
            .as_ref()
            .map(|(me, roster)| address::MeshView { me, roster }),
        ssh: &registry.machines,
    };
    address::resolve(machine, places).map_err(|e| CliError::DaemonError {
        code: e.code.into(),
        message: e.message,
        detail: None,
    })
}

/// `--machine <name>` (MESH-SSH): resolved as an address's machine is. A
/// mesh computer, an enrolled SSH machine included, is reached through the
/// local daemon's router; only a trusted SSH machine keeps `--machine` for
/// its raw forward; this computer drops the flag.
async fn route_machine_flag(cli: &mut Cli) -> Result<(), error::CliError> {
    use address::Target;
    let Some(name) = cli.machine.clone() else {
        return Ok(());
    };
    if let Some(command) = local_only_command(&cli.command) {
        return Err(error::CliError::Other(format!(
            "`pu {command}` works with files on this computer and cannot be used with --machine"
        )));
    }
    let target = resolve_machine(cli.socket.as_ref(), &name).await?;
    match &target {
        Target::Ssh { .. } => return Ok(()),
        Target::Local => cli.machine = None,
        Target::Mesh { member_id, .. } => {
            if cli.socket.is_some() {
                return Err(error::CliError::Other(format!(
                    "{name} is a mesh computer; --socket can't be used with --machine for it"
                )));
            }
            if let Some(note) = target.note() {
                eprintln!("{note}");
            }
            cli.machine = None;
            client::set_mesh_member(member_id.clone());
        }
    }
    address::set_routed(target);
    Ok(())
}

/// Resolve a `<machine>:<id>` target and choose its route (C28, C29):
/// this computer runs as usual; an SSH machine is `--machine <name>`; a
/// mesh computer relays every request through the local daemon. The
/// argument is left as the bare ID.
async fn route_address(cli: &mut Cli) -> Result<(), error::CliError> {
    use error::CliError;
    let Some((slot, kind)) = address_slot(&mut cli.command) else {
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
        // Beside an address `--machine` must name the same computer; the
        // flag is then routed as the address would be.
        address::check_machine_flag(flag, &parsed).map_err(CliError::Other)?;
        *slot = id;
        return Ok(());
    }
    let target = resolve_machine(cli.socket.as_ref(), &machine).await?;
    *slot = id;
    route_to(cli, target)
}

/// Send this invocation to `target`: SSH through `--machine`, a mesh
/// computer through the local daemon's router (C29).
fn route_to(cli: &mut Cli, target: address::Target) -> Result<(), error::CliError> {
    use address::Target;
    use error::CliError;
    match &target {
        Target::Local => {}
        Target::Ssh { name } => {
            if cli.socket.is_some() {
                return Err(CliError::Other(format!(
                    "{name} is an SSH machine; --socket can't be used with it"
                )));
            }
            cli.machine = Some(name.clone());
        }
        Target::Mesh { member_id, .. } => {
            if let Some(note) = target.note() {
                eprintln!("{note}");
            }
            client::set_mesh_member(member_id.clone());
        }
    }
    address::set_routed(target);
    Ok(())
}

async fn async_main() {
    let mut cli = Cli::parse();
    // `pu spawn --at <location>` (MESH-PLACE): this computer, a mesh
    // computer (through the router), or an SSH machine (`--machine`).
    if let Commands::Spawn { at: Some(at), .. } = &cli.command {
        let at = at.clone();
        let routed = match resolve_machine(cli.socket.as_ref(), &at).await {
            Ok(target) => route_to(&mut cli, target),
            Err(e) => Err(e),
        };
        if let Err(e) = routed {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
    if let Some(root) = &cli.project {
        commands::set_project_override(root.clone());
    }
    // `pu status --mesh` asks this computer's daemon about every other one.
    if let Err(e) = check_mesh_status_target(&cli) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
    // `<machine>:<id>` (C28, C29): resolved before the socket is chosen.
    if let Err(e) = route_address(&mut cli).await {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
    // On this host the CLI migrates in process (a pre-v0.14 daemon may still
    // be running); `--machine` asks that computer's daemon to (below).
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
    // `pu doctor --machine` checks the ssh path itself, so it needs no daemon
    // endpoint: it must run (and explain) even when the forward cannot open.
    // Without `--machine` it asks the local daemon about each agent instead.
    if let (Commands::Doctor { json }, Some(machine)) = (&cli.command, cli.machine.as_deref()) {
        if let Err(e) = commands::doctor::run(Some(machine), *json).await {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        return;
    }
    // `--machine <name>`: a mesh computer or a trusted SSH machine (MESH-SSH).
    if let Err(e) = route_machine_flag(&mut cli).await {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
    let custom_socket = cli.socket.is_some() || cli.machine.is_some();
    // Held until the command finishes: dropping it closes a private ssh forward.
    let mut endpoint = None;
    let socket = if let Some(name) = cli.machine.as_deref() {
        match connect_machine(name).await {
            Ok(connected) => {
                #[cfg(unix)]
                if matches!(connected, machine_target::Endpoint::Private(_)) {
                    machine_target::close_forwards_on_signal();
                }
                let socket = connected.socket().to_path_buf();
                endpoint = Some(connected);
                socket
            }
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
    } else {
        match cli
            .socket
            .map(Ok)
            .unwrap_or_else(pu_core::paths::daemon_socket_path)
        {
            Ok(p) => p,
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
    };

    // The proxy's stdout is a daemon byte stream and its stdin read never
    // returns on its own; skip side work and exit as soon as it finishes.
    let proxy = matches!(
        cli.command,
        Commands::Daemon {
            action: commands::daemon::DaemonAction::Proxy { .. }
                | commands::daemon::DaemonAction::Supervise { .. }
        } | Commands::Mesh {
            action: commands::mesh::MeshAction::Relay
        }
    );

    // Background plugin freshness check (non-blocking)
    if !custom_socket && !proxy {
        std::thread::spawn(skill::ensure_plugin_current);
    }

    if cli.home {
        match commands::spawn::machine_home_scope(&socket).await {
            Ok(scope) => commands::set_project_override(scope),
            Err(error) => {
                eprintln!("error: {error}");
                std::process::exit(1);
            }
        }
    }

    // A command's own exit status (`pu wait`), applied after the forward closes.
    let mut exit_code = 0;
    let result = match cli.command {
        Commands::Init { json } => commands::init::run(&socket, json).await,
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
            at: _,
            op_id,
            no_publish,
            template,
            file,
            command,
            vars,
            no_auto,
            agent_args,
            plan,
            no_trigger,
            trigger,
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
                no_trigger,
                trigger,
                mode,
                cli.home,
                commands::spawn::FetchBase {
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
            global: _,
            mesh,
            timeout,
            json,
        } => {
            if mesh {
                commands::mesh_status::run(&socket, timeout, json).await
            } else {
                // `--global` is a deprecated alias: machine scope is the default,
                // and `--project` narrows to one project.
                commands::status::run(&socket, agent, json).await
            }
        }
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
                commands::read::run(&socket, &agent_id, limit, since, session_id, json).await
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
                (None, None) => {
                    commands::conversation::wait(&socket, &agent_id, timeout, json).await
                }
                (request_id, turn_id) => {
                    commands::conversation::wait_delivery(
                        &socket, &agent_id, request_id, turn_id, timeout, json,
                    )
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
        Commands::Push { action } => commands::push::run(&socket, action).await,
        Commands::Daemon { action } => commands::daemon::run(&socket, custom_socket, action).await,
        Commands::Phone { action } => commands::phone::run(action).await,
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
        Commands::Agent { action } => match action {
            AgentAction::List { json } => commands::agent_def::run_list(&socket, json).await,
            AgentAction::Create {
                name,
                agent_type,
                template,
                inline_prompt,
                command,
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
            commands::send::run(
                &socket,
                &agent_id,
                text,
                commands::send::SendOptions {
                    no_enter,
                    keys,
                    request_id,
                    steer,
                    queue,
                    json,
                },
            )
            .await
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
        Commands::Trigger { action } => match action {
            TriggerAction::List { json } => commands::trigger::run_list(&socket, json).await,
            TriggerAction::Show { name, json } => {
                commands::trigger::run_show(&socket, &name, json).await
            }
            TriggerAction::Create {
                name,
                event,
                description,
                inject,
                gate,
                scope,
                json,
            } => {
                commands::trigger::run_create(
                    &socket,
                    commands::trigger::CreateTriggerParams {
                        name,
                        event,
                        description,
                        injects: inject,
                        gates: gate,
                        scope,
                        json,
                    },
                )
                .await
            }
            TriggerAction::Delete { name, scope, json } => {
                commands::trigger::run_delete(&socket, &name, &scope, json).await
            }
            TriggerAction::Assign {
                agent_id,
                trigger_name,
                json,
            } => commands::trigger::run_assign(&socket, &agent_id, &trigger_name, json).await,
        },
        Commands::Gate {
            event,
            project_root,
            git_hook,
            remote_name,
        } => commands::gate::run(&socket, &event, project_root, git_hook, remote_name).await,
        Commands::Channel {
            project_root,
            action,
        } => commands::channel::run(&socket, project_root, action).await,
        Commands::Pulse { json } => commands::pulse::run(&socket, json).await,
        Commands::Diff {
            worktree,
            stat,
            json,
        } => commands::diff::run(&socket, worktree, stat, json).await,
        Commands::Watch { interval } => commands::watch::run(&socket, interval).await,
        Commands::Mesh { action } => commands::mesh::run(&socket, action).await,
        Commands::Machine { action } => commands::machine::run(action).await,
        Commands::Browser { tab, json, action } => {
            commands::browser::run(&socket, action, tab, json).await
        }
        Commands::Clean {
            worktree,
            all,
            local_only,
            json,
        } => commands::clean::run(&socket, worktree, all, local_only, json).await,
        Commands::Schedule { action } => match action {
            ScheduleAction::List { json } => commands::schedule::run_list(&socket, json).await,
            ScheduleAction::Create {
                name,
                recurrence,
                start_at,
                trigger_type,
                trigger_name,
                trigger_prompt,
                agent,
                vars,
                scope,
                root,
                agent_name,
                json,
            } => {
                commands::schedule::run_create(
                    &socket,
                    &name,
                    &recurrence,
                    &start_at,
                    &trigger_type,
                    trigger_name.as_deref(),
                    trigger_prompt.as_deref(),
                    &agent,
                    vars,
                    &scope,
                    root,
                    agent_name,
                    json,
                )
                .await
            }
            ScheduleAction::Show { name, json } => {
                commands::schedule::run_show(&socket, &name, json).await
            }
            ScheduleAction::Delete { name, scope, json } => {
                commands::schedule::run_delete(&socket, &name, &scope, json).await
            }
            ScheduleAction::Enable { name, json } => {
                commands::schedule::run_enable(&socket, &name, json).await
            }
            ScheduleAction::Disable { name, json } => {
                commands::schedule::run_disable(&socket, &name, json).await
            }
        },
    };

    // process::exit skips destructors, so close the forward first.
    drop(endpoint);
    if let Err(e) = result {
        if !matches!(e, error::CliError::Reported) {
            // An error from the remote call names the computer it came from
            // (C29); one raised here doesn't (review nit).
            match (address::routed_member(), &e) {
                (Some((_, name)), error::CliError::DaemonError { .. }) => {
                    eprintln!("error: {name}: {e}")
                }
                _ => eprintln!("error: {e}"),
            }
        }
        std::process::exit(1);
    }
    if exit_code != 0 {
        std::process::exit(exit_code);
    }
    if proxy {
        // A pending blocking stdin read would hold up runtime shutdown.
        std::process::exit(0);
    }
}

/// Commands that read or write files on this computer cannot run on a machine.
fn local_only_command(command: &Commands) -> Option<&'static str> {
    match command {
        Commands::Init { .. } => Some("init"),
        Commands::Channel { .. } => Some("channel"),
        Commands::Gate { .. } => Some("gate"),
        Commands::Machine { .. } => Some("machine"),
        Commands::Mesh { .. } => Some("mesh"),
        _ => None,
    }
}

/// A trusted SSH machine's raw forward (`route_machine_flag` let it through).
async fn connect_machine(name: &str) -> Result<machine_target::Endpoint, error::CliError> {
    let machine = machine_target::find_machine(name)?;
    machine_target::set_remote_machine(machine.name.clone());
    machine_target::connect(&machine).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_an_addressable_command_should_expose_its_target_slot() {
        let slot = |args: &[&str]| {
            let mut cli = Cli::try_parse_from(args).unwrap();
            address_slot(&mut cli.command).map(|(id, kind)| (id.clone(), kind))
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
        assert_eq!(slot(&["pu", "status"]), None);
        assert_eq!(slot(&["pu", "spawn", "hello"]), None);
    }

    #[test]
    fn given_an_address_only_in_free_text_should_not_refuse_the_command() {
        let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            addressed_elsewhere(args(&["pu", "spawn", "--name", "fix:ag-12", "hi"])),
            None
        );
        assert_eq!(
            addressed_elsewhere(args(&["pu", "spawn", "look at mini:ag-1"])),
            None
        );
        assert_eq!(
            addressed_elsewhere(args(&["pu", "stop", "mini:ag-1"])).as_deref(),
            Some("stop")
        );
        assert_eq!(addressed_elsewhere(args(&["pu", "stop", "ag-1"])), None);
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

    /// C46: `pu mesh device approve` takes a preset or ops, not both.
    #[test]
    fn given_mesh_device_approve_should_take_a_preset_or_ops() {
        use commands::mesh::{DeviceAction, MeshAction};
        let approve = |args: &[&str]| {
            let mut argv = vec!["pu", "mesh", "device", "approve", "d-x"];
            argv.extend_from_slice(args);
            Cli::try_parse_from(argv)
        };
        assert!(matches!(
            approve(&[]).unwrap().command,
            Commands::Mesh {
                action: MeshAction::Device {
                    action: DeviceAction::Approve {
                        preset: None,
                        ops: None,
                        to: None,
                        ..
                    }
                }
            }
        ));
        let cli = approve(&["--ops", "status,attach", "--to", "m-a"]).unwrap();
        assert!(matches!(
            cli.command,
            Commands::Mesh {
                action: MeshAction::Device {
                    action: DeviceAction::Approve { ref ops, ref to, .. }
                }
            } if ops.as_deref() == Some(&["status".to_string(), "attach".to_string()][..])
                && to.as_deref() == Some("m-a")
        ));
        assert!(approve(&["--preset", "control"]).is_ok());
        assert!(approve(&["--preset", "admin"]).is_err(), "not a preset");
        assert!(approve(&["--preset", "view", "--ops", "status"]).is_err());
        for verb in ["invite", "pending"] {
            assert!(Cli::try_parse_from(["pu", "mesh", "device", verb, "--json"]).is_ok());
        }
        assert!(Cli::try_parse_from(["pu", "mesh", "device", "refuse", "d-x"]).is_ok());
    }

    #[test]
    fn given_status_mesh_should_take_a_timeout_and_refuse_other_targets() {
        let cli =
            Cli::try_parse_from(["pu", "status", "--mesh", "--timeout", "10", "--json"]).unwrap();
        assert!(matches!(
            cli.command,
            Commands::Status {
                mesh: true,
                timeout: Some(10),
                json: true,
                ..
            }
        ));
        assert!(Cli::try_parse_from(["pu", "status", "--timeout", "10"]).is_err());
        for conflict in [
            &["pu", "status", "--mesh", "--agent", "ag-1"][..],
            &["pu", "status", "--mesh", "--global"],
        ] {
            assert!(Cli::try_parse_from(conflict).is_err(), "{conflict:?}");
        }
        for order in [
            &["pu", "--machine", "studio", "status", "--mesh"][..],
            &["pu", "status", "--mesh", "--machine", "studio"],
        ] {
            let cli = Cli::try_parse_from(order).unwrap();
            assert!(check_mesh_status_target(&cli).is_err(), "{order:?}");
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
        assert!(error.contains("different computers"), "{error}");
        // The same name on both is the SSH machine, with the bare ID.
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
    fn given_global_queries_and_explicit_scope_should_parse_without_ambiguous_scope() {
        for args in [
            vec!["pu", "status", "--global", "--json"],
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
            vec!["pu", "worktrees", "list", "--global", "--json"],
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
        for args in [
            vec!["pu", "status", "--global", "--agent", "ag-1"],
            vec!["pu", "status", "--global", "--project", "/project"],
            vec!["pu", "agents", "list", "--global", "--project", "/project"],
            vec!["pu", "agents", "list", "--state", "idle"],
        ] {
            assert!(Cli::try_parse_from(args).is_err());
        }
    }

    #[test]
    fn given_channel_commands_should_parse_routing_and_reject_invalid_cursors() {
        let cli = Cli::try_parse_from([
            "pu",
            "channel",
            "send",
            "hello",
            "--reply-to",
            "msg-1",
            "--commit",
            "abcdef0",
            "--pr",
            "42",
            "--project-root",
            "/project",
            "--json",
        ])
        .unwrap();
        assert!(
            matches!(cli.command, Commands::Channel { project_root: Some(root), action: commands::channel::ChannelAction::Send { json: true, .. } } if root == "/project")
        );
        for args in [
            vec!["pu", "channel", "read", "--since", "1", "--before", "5"],
            vec!["pu", "channel", "read", "--limit", "201"],
            vec!["pu", "channel", "read", "--limit", "0"],
        ] {
            assert!(Cli::try_parse_from(args).is_err());
        }
        for args in [
            vec![
                "pu", "channel", "read", "--search", "hello", "--thread", "msg-1",
            ],
            vec!["pu", "channel", "edit", "msg-1", "changed"],
            vec!["pu", "channel", "react", "msg-1", "--remove"],
        ] {
            assert!(Cli::try_parse_from(args).is_ok());
        }
    }

    #[test]
    fn given_machine_flag_should_parse_globally_and_conflict_with_socket() {
        let cli = Cli::try_parse_from(["pu", "agents", "list", "--machine", "studio"]).unwrap();
        assert_eq!(cli.machine.as_deref(), Some("studio"));
        assert!(Cli::try_parse_from(["pu", "--machine", "a", "--socket", "/s", "health"]).is_err());
        for args in [
            vec!["pu", "machine", "list", "--json"],
            vec!["pu", "machine", "add", "studio", "me@host:2222"],
            vec!["pu", "machine", "remove", "studio"],
            vec!["pu", "machine", "status"],
            vec!["pu", "machine", "status", "studio", "--json"],
            vec!["pu", "machine", "start", "studio"],
        ] {
            assert!(Cli::try_parse_from(&args).is_ok(), "{args:?}");
        }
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
            "--at and --machine name one computer"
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
            (vec!["pu", "gate", "pre-commit"], "gate"),
            (vec!["pu", "channel", "read"], "channel"),
            (vec!["pu", "machine", "list"], "machine"),
        ] {
            let cli = Cli::try_parse_from(args).unwrap();
            assert_eq!(local_only_command(&cli.command), Some(name));
        }
        let cli = Cli::try_parse_from(["pu", "status"]).unwrap();
        assert_eq!(local_only_command(&cli.command), None);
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
