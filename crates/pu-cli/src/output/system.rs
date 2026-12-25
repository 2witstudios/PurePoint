use owo_colors::OwoColorize;
use pu_core::protocol::AgentConfigInfo;

pub(crate) fn print_health_report(
    pid: u32,
    uptime_seconds: u64,
    protocol_version: u32,
    projects: &[String],
    agent_count: usize,
) {
    println!("{}", "Daemon healthy".green().bold());
    println!("  PID:      {pid}");
    println!("  Uptime:   {uptime_seconds}s");
    println!("  Protocol: v{protocol_version}");
    println!("  Projects: {}", projects.len());
    println!("  Agents:   {agent_count}");
}

pub(crate) fn print_init_result(created: bool) {
    if created {
        println!("{}", "Initialized PurePoint workspace".green());
    } else {
        println!("Already initialized");
    }
}

pub(crate) fn counts_line(c: &pu_core::protocol::InventoryCounts) -> String {
    format!(
        "{} projects, {} worktrees, {} running ({} AI, {} terminals), {} suspended, {} broken, {} unknown",
        c.projects,
        c.worktrees,
        c.running,
        c.running_ai_agents,
        c.running_terminals,
        c.suspended,
        c.broken,
        c.unknown
    )
}

pub(crate) fn agent_line(a: &pu_core::protocol::AgentInventoryEntry) -> String {
    let state = match a.state {
        pu_core::protocol::AgentQueryState::Broken => super::ended_label(a.exit_code),
        state => format!("{state:?}"),
    };
    format!(
        "{}  {}  {}  {}  {}",
        a.id,
        a.name,
        a.agent_type,
        state,
        a.project_root.as_deref().unwrap_or("standalone")
    )
}

pub(crate) fn worktree_line(w: &pu_core::protocol::WorktreeInventoryEntry) -> String {
    format!("{}  {}  {}  {}", w.id, w.name, w.branch, w.project_root)
}

/// One project of an inventory: its root, the repository it belongs to (its
/// remote key; why it could not be read; or "no remote" for a local-only
/// project) and its counts. A daemon older than protocol 23 reports no
/// identity, so nothing is shown.
pub(crate) fn project_line(p: &pu_core::protocol::ProjectInventoryEntry) -> String {
    let identity = &p.identity;
    let repository = match (
        &identity.remote_key,
        &identity.git_identity_error,
        &identity.project_id,
    ) {
        (Some(key), _, _) => format!(" ({key})"),
        (None, Some(error), _) => format!(" ({error})"),
        (None, None, Some(_)) => " (no remote)".to_owned(),
        (None, None, None) => String::new(),
    };
    match &p.error {
        Some(error) => format!("{}{repository}: unavailable ({error})", p.project_root),
        None => format!(
            "{}{repository}: {} running, {} suspended, {} worktrees",
            p.project_root, p.counts.running, p.counts.suspended, p.counts.worktrees
        ),
    }
}

pub(crate) fn print_project_removed(
    project_root: &str,
    removed: bool,
    suspended: &[String],
    killed: &[String],
) {
    if !removed {
        println!("{project_root} was not a registered project");
        return;
    }
    println!("{} {project_root}", "Removed".green());
    if !suspended.is_empty() {
        println!(
            "  Suspended {} agent(s); they can be resumed once the project is added again",
            suspended.len()
        );
    }
    if !killed.is_empty() {
        println!(
            "  Stopped {} session(s) the project did not list",
            killed.len()
        );
    }
    println!("  Project files and .pu/ were kept (suspending agents only updates the manifest)");
}

pub(crate) fn print_config_report(default_agent: &str, agents: &[AgentConfigInfo]) {
    println!("{}", "Agent Configuration".bold());
    println!("  Default agent: {}", default_agent.green());
    for a in agents {
        println!("\n  {} ({})", a.name.bold(), a.command.dimmed());
        println!("    Launch args: {}", launch_args_label(a));
        if let Some(ref command) = a.resolved_command {
            println!("    Resolved:    {command}");
        } else {
            println!("    Resolved:    {:?}", a.resolved_launch_args);
        }
    }
}

/// Effective launch args and where they come from, in precedence order.
fn launch_args_label(a: &AgentConfigInfo) -> String {
    match (&a.project_launch_args, &a.machine_launch_args) {
        (Some(args), _) => format!("{args} (project)"),
        (None, Some(args)) => format!("{args} (all projects)"),
        (None, None) => "none".dimmed().to_string(),
    }
}

pub(crate) fn print_error(code: &str, message: &str) {
    eprintln!("{} [{}]: {}", "error".red().bold(), code, message);
}

pub(crate) fn print_shutting_down() {
    println!("Daemon shutting down");
}

/// `pu projects publish`: where the project now points, and what was pushed.
pub(super) fn print_publish_result(
    project_root: &str,
    identity: &pu_core::protocol::ProjectGitIdentity,
    pushed_branch: Option<&str>,
) {
    let remote = identity.remote_url.as_deref().unwrap_or("(no remote)");
    let id = identity.project_id.as_deref().unwrap_or("-");
    println!("Published {project_root} to {remote} ({id})");
    if let Some(branch) = pushed_branch {
        println!("Pushed {branch}");
    }
}

/// One `CloneProgress` line, on stderr so stdout carries only the project ID.
pub(super) fn print_clone_progress(phase: pu_core::protocol::ClonePhase, percent: Option<u8>) {
    let phase = phase.as_str();
    match percent {
        Some(percent) => eprintln!("{phase} {percent}%"),
        None => eprintln!("{phase}"),
    }
}

/// `pu projects clone` prints the new checkout's project ID.
pub(super) fn print_clone_result(
    project_root: &str,
    identity: &pu_core::protocol::ProjectGitIdentity,
) {
    eprintln!("Cloned into {project_root}");
    println!("{}", identity.project_id.as_deref().unwrap_or("-"));
}

/// A fetch-first worktree whose base could not be fetched: nothing was made.
pub(super) fn print_worktree_fetch_failed(base: &str, reason: &str, local_tip: Option<&str>) {
    eprintln!("Could not fetch {base}: {reason}");
    if let Some(tip) = local_tip {
        eprintln!("Retry with --allow-local-base to use local {base} at {tip}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(project: Option<&str>, machine: Option<&str>) -> AgentConfigInfo {
        AgentConfigInfo {
            id: None,
            available: None,
            name: "codex".into(),
            command: "codex".into(),
            launch_args: None,
            resolved_launch_args: vec![],
            interactive: true,
            project_launch_args: project.map(str::to_owned),
            machine_launch_args: machine.map(str::to_owned),
            resolved_command: None,
            project_command: None,
            inherited_command: None,
            origin: None,
        }
    }

    #[test]
    fn given_project_or_machine_args_should_label_their_source() {
        assert_eq!(
            launch_args_label(&info(Some("--model o3"), Some("--search"))),
            "--model o3 (project)"
        );
        assert_eq!(
            launch_args_label(&info(None, Some("--search"))),
            "--search (all projects)"
        );
    }
}
