use crate::commands::machines::{self, Checkout, Machine, Pick, Unanswered};
use crate::daemon_ctrl;
use crate::error::CliError;
use chrono::Utc;
use owo_colors::OwoColorize;
use pu_core::protocol::{AgentStatusReport, Response};
use pu_core::types::{AgentStatus, WorktreeEntry};
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const REFRESH_MS: u64 = 800;
/// Machine mode fans out one Status request per project per tick, so it
/// refreshes more slowly by default.
const MACHINE_REFRESH_MS: u64 = 2000;

/// RAII guard that restores the terminal on drop (including panics).
struct TermGuard;

impl TermGuard {
    fn enter() -> Self {
        // Hide cursor + enter alt screen
        print!("\x1b[?1049h\x1b[?25l");
        let _ = std::io::stdout().flush();
        Self
    }
}

impl Drop for TermGuard {
    fn drop(&mut self) {
        // Restore cursor + leave alt screen
        print!("\x1b[?25h\x1b[?1049l");
        let _ = std::io::stdout().flush();
    }
}

/// One machine's rows as last read.
struct Panel {
    machine: Machine,
    /// `None` until it first answers.
    checkouts: Option<Vec<Checkout>>,
    /// Why its last read failed: the rows, if any, are from before that.
    failed: Option<CliError>,
}

pub async fn run(
    socket: &Path,
    interval: Option<u64>,
    timeout: Option<u64>,
) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;

    // An explicit --project keeps the single-project dashboard; plain watch
    // follows every project on every machine.
    let one_project = crate::commands::explicit_project().is_some();
    let refresh_ms = interval.unwrap_or(if one_project {
        REFRESH_MS
    } else {
        MACHINE_REFRESH_MS
    });
    if refresh_ms == 0 {
        return Err(CliError::Other("--interval must be at least 1ms".into()));
    }
    let refresh = std::time::Duration::from_millis(refresh_ms);
    let mut covered = machines::covered(socket).await?;
    let pick = machines::pick(&mut covered).await?;
    let several = covered.several();
    let panels: Vec<_> = covered
        .machines
        .iter()
        .map(|machine| {
            Arc::new(Mutex::new(Panel {
                machine: machine.clone(),
                checkouts: None,
                failed: None,
            }))
        })
        .collect();
    // Each machine is read at its own pace, so a slow one never holds up the
    // others' rows. They stop with the command.
    let mut readers = tokio::task::JoinSet::new();
    for (machine, panel) in covered.machines.iter().zip(&panels) {
        let (machine, panel, pick) = (machine.clone(), panel.clone(), pick.clone());
        readers.spawn(async move {
            loop {
                let asked = if several {
                    machine.within(machines::wait(timeout))
                } else {
                    machine.clone()
                };
                let answer = read(&asked, &pick).await;
                record(&mut lock(&panel), answer);
                tokio::time::sleep(refresh).await;
            }
        });
    }

    let mut tick: usize = 0;
    let mut stdout = std::io::stdout();
    let _guard = TermGuard::enter();
    loop {
        {
            let shown: Vec<_> = panels.iter().map(|panel| lock(panel)).collect();
            render(&mut stdout, &shown, &pick, several, tick)?;
        }
        tick = tick.wrapping_add(1);
        // Drawn soon after the first answers, then at the refresh rate.
        let pause = if tick == 1 {
            refresh.min(std::time::Duration::from_millis(100))
        } else {
            refresh
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = tokio::time::sleep(pause) => {}
        }
    }

    Ok(())
}

fn lock(panel: &Mutex<Panel>) -> MutexGuard<'_, Panel> {
    panel.lock().unwrap_or_else(|e| e.into_inner())
}

/// One machine's projects and their agents.
async fn read(machine: &Machine, pick: &Pick) -> Result<Vec<Checkout>, CliError> {
    let question = super::status::question();
    if let Pick::Only(root) = pick {
        return Ok(machines::only(machine, root, &question).await?.checkouts);
    }
    let projects = super::machine_view::registered_projects(&machine.daemon).await?;
    let mut checkouts = machines::checkouts(machine, projects, pick, &question).await;
    // Cut off by the deadline part-way: the last whole answer says more.
    let late = checkouts.iter().position(
        |c| matches!(&c.answer, Err(CliError::DaemonError { code, .. }) if code == pu_tools::client::TIMEOUT),
    );
    match late.map(|index| checkouts.swap_remove(index).answer) {
        Some(Err(error)) => Err(error),
        _ => Ok(checkouts),
    }
}

/// A failed read keeps the rows it could not replace.
fn record(panel: &mut Panel, answer: Result<Vec<Checkout>, CliError>) {
    match answer {
        Ok(checkouts) => {
            panel.checkouts = Some(checkouts);
            panel.failed = None;
        }
        Err(error) => panel.failed = Some(error),
    }
}

fn render(
    stdout: &mut std::io::Stdout,
    panels: &[MutexGuard<'_, Panel>],
    pick: &Pick,
    several: bool,
    tick: usize,
) -> Result<(), CliError> {
    // This machine, or the only one watched, has to answer.
    if let Some(error) = &panels[0].failed {
        return match error {
            CliError::DaemonNotRunning => render_no_daemon(stdout),
            error => render_error(stdout, &error.to_string()),
        };
    }
    let checkouts: Vec<&Checkout> = panels
        .iter()
        .flat_map(|panel| panel.checkouts.iter().flatten())
        .collect();
    if let Pick::Only(_) = pick {
        return match checkouts.first().map(|checkout| &checkout.answer) {
            Some(Ok(Response::StatusReport { worktrees, agents })) => {
                render_dashboard(stdout, worktrees, agents, tick)
            }
            _ => Ok(()),
        };
    }
    let wanted = pick.narrow(checkouts.iter().map(|checkout| &checkout.project));
    let checkouts = checkouts
        .iter()
        .copied()
        .filter(|checkout| wanted(&checkout.project));
    let groups: Vec<MachineGroup> = machines::join(checkouts, several)
        .into_iter()
        .map(|project| group(&project.checkouts, several))
        .collect();
    let notes: Vec<String> = panels.iter().filter_map(|panel| note(panel)).collect();
    render_machine_dashboard(stdout, &groups, &notes, tick)
}

/// What a person has to know about a machine whose rows aren't current.
fn note(panel: &Panel) -> Option<String> {
    match (&panel.failed, &panel.checkouts) {
        (None, Some(_)) => None,
        (None, None) if panel.machine.local => None,
        (None, None) => Some(format!("asking {}…", panel.machine.shown())),
        (Some(error), rows) => {
            let why = Unanswered::new(panel.machine.clone(), error).line();
            Some(match rows {
                Some(_) => format!("{why}; its rows are old, asking again"),
                None => format!("{why}; asking again"),
            })
        }
    }
}

/// One project's slice of the dashboard.
struct MachineGroup<'a> {
    name: &'a str,
    parts: Vec<Part<'a>>,
}

/// One machine's copy of the project.
#[derive(Default)]
struct Part<'a> {
    /// Named when there are several machines.
    machine: Option<&'a str>,
    /// Why this project has no report (unreadable manifest, failed reply).
    unavailable: Option<String>,
    worktrees: &'a [WorktreeEntry],
    agents: &'a [AgentStatusReport],
}

fn group<'a>(checkouts: &[&'a Checkout], several: bool) -> MachineGroup<'a> {
    let part = |checkout: &&'a Checkout| {
        let machine = several.then_some(checkout.machine.name.as_str());
        // An unreadable manifest stays visible as unavailable, so a registry
        // of dead projects never masquerades as an empty machine.
        match &checkout.answer {
            Ok(Response::StatusReport { worktrees, agents }) => Part {
                machine,
                unavailable: None,
                worktrees,
                agents,
            },
            other => Part {
                machine,
                unavailable: Some(match other {
                    Err(error) => error.to_string(),
                    Ok(_) => "unexpected daemon reply".into(),
                }),
                ..Part::default()
            },
        }
    };
    MachineGroup {
        name: &checkouts[0].project.name,
        parts: checkouts.iter().map(part).collect(),
    }
}

fn render_dashboard(
    stdout: &mut std::io::Stdout,
    worktrees: &[WorktreeEntry],
    root_agents: &[AgentStatusReport],
    tick: usize,
) -> Result<(), CliError> {
    let mut buf = String::with_capacity(4096);

    // Move cursor to top-left, clear screen
    buf.push_str("\x1b[H\x1b[2J");

    // Header
    let now = Utc::now().format("%H:%M:%S");
    buf.push_str(&format!(
        " {} {}\n",
        "pu watch".bold(),
        now.to_string().dimmed()
    ));

    // Count agents across all worktrees + root
    let mut running = 0usize;
    let mut done = 0usize;
    let mut broken = 0usize;
    count_all(worktrees, root_agents, &mut running, &mut done, &mut broken);

    render_summary_and_agents(
        &mut buf,
        running,
        done,
        broken,
        worktrees,
        root_agents,
        tick,
    );

    // Footer
    buf.push_str(&format!(" {}\n", "Press Ctrl+C to exit".dimmed()));

    print!("{buf}");
    stdout.flush().map_err(CliError::Io)
}

fn render_machine_dashboard(
    stdout: &mut std::io::Stdout,
    groups: &[MachineGroup<'_>],
    notes: &[String],
    tick: usize,
) -> Result<(), CliError> {
    let mut buf = String::with_capacity(8192);
    buf.push_str("\x1b[H\x1b[2J");

    let now = Utc::now().format("%H:%M:%S");
    buf.push_str(&format!(
        " {} {} {}\n",
        "pu watch".bold(),
        "machine".dimmed(),
        now.to_string().dimmed()
    ));

    let mut running = 0usize;
    let mut done = 0usize;
    let mut broken = 0usize;
    let parts = || groups.iter().flat_map(|group| &group.parts);
    for part in parts() {
        count_all(
            part.worktrees,
            part.agents,
            &mut running,
            &mut done,
            &mut broken,
        );
    }
    let unavailable = parts().filter(|part| part.unavailable.is_some()).count();

    // Summary bar across every project; partial when some could not report.
    let scope = if unavailable > 0 {
        format!(
            "{} projects, {} unavailable — totals partial",
            groups.len(),
            unavailable
        )
    } else {
        format!("{} projects", groups.len())
    };
    buf.push_str(&format!(
        " {} agents  {}  {}  {}  {}\n\n",
        (running + done + broken).to_string().bold(),
        if running > 0 {
            format!("{running} running").green().to_string()
        } else {
            format!("{running} running").dimmed().to_string()
        },
        format!("{done} done").dimmed(),
        if broken > 0 {
            format!("{broken} broken").red().to_string()
        } else {
            format!("{broken} broken").dimmed().to_string()
        },
        scope.dimmed(),
    ));
    for note in notes {
        buf.push_str(&format!(" {}\n", note.yellow()));
    }
    if !notes.is_empty() {
        buf.push('\n');
    }

    if running + done + broken == 0 && unavailable == 0 && notes.is_empty() {
        buf.push_str(&format!(
            " {}\n",
            "No agents in registered projects. Use `pu spawn` to start one.".dimmed()
        ));
    }

    for group in groups {
        let (group_running, group_done, group_broken) = {
            let (mut r, mut d, mut b) = (0, 0, 0);
            for part in &group.parts {
                count_all(part.worktrees, part.agents, &mut r, &mut d, &mut b);
            }
            (r, d, b)
        };
        buf.push_str(&format!(
            " {} {} {} {}\n",
            group.name.bold().underline(),
            format!("{} agents", group_running + group_done + group_broken).dimmed(),
            if group_running > 0 {
                format!("{group_running} running").green().to_string()
            } else {
                format!("{group_running} running").dimmed().to_string()
            },
            if group_broken > 0 {
                format!("{group_broken} broken").red().to_string()
            } else {
                String::new()
            },
        ));
        for part in &group.parts {
            if let Some(machine) = part.machine {
                buf.push_str(&format!(
                    " {}\n",
                    format!("on {}", pu_core::mesh::store::printable(machine)).dimmed()
                ));
            }
            if let Some(error) = &part.unavailable {
                buf.push_str(&format!("   {} {error}\n", "unavailable:".red().bold()));
            }

            if !part.agents.is_empty() {
                buf.push_str(&format!(" {}\n", "Root agents".bold().underline()));
                render_agent_table(
                    &mut buf,
                    part.agents.iter().map(|a| AgentView {
                        id: &a.id,
                        name: &a.name,
                        status: a.status,
                        exit_code: a.exit_code,
                        started_at: a.started_at,
                        prompt: a.prompt.as_deref(),
                        suspended: a.suspended,
                    }),
                    tick,
                );
            }
            for wt in part.worktrees {
                buf.push_str(&format!(
                    " {} {} {}\n",
                    wt.name.bold().underline(),
                    wt.branch.dimmed(),
                    format!("{:?}", wt.status).dimmed()
                ));
                if wt.agents.is_empty() {
                    buf.push_str(&format!("   {}\n", "(no agents)".dimmed()));
                } else {
                    render_agent_table(
                        &mut buf,
                        wt.agents.values().map(|a| AgentView {
                            id: &a.id,
                            name: &a.name,
                            status: a.status,
                            exit_code: a.exit_code,
                            started_at: a.started_at,
                            prompt: a.prompt.as_deref(),
                            suspended: a.suspended,
                        }),
                        tick,
                    );
                }
            }
        }
        buf.push('\n');
    }

    buf.push_str(&format!(" {}\n", "Press Ctrl+C to exit".dimmed()));
    print!("{buf}");
    stdout.flush().map_err(CliError::Io)
}

/// Summary bar, root agents and worktree sections shared by both dashboards.
fn render_summary_and_agents(
    buf: &mut String,
    running: usize,
    done: usize,
    broken: usize,
    worktrees: &[WorktreeEntry],
    root_agents: &[AgentStatusReport],
    tick: usize,
) {
    let total = running + done + broken;

    buf.push_str(&format!(
        " {} agents  {}  {}  {}\n\n",
        total.to_string().bold(),
        if running > 0 {
            format!("{running} running").green().to_string()
        } else {
            format!("{running} running").dimmed().to_string()
        },
        format!("{done} done").dimmed(),
        if broken > 0 {
            format!("{broken} broken").red().to_string()
        } else {
            format!("{broken} broken").dimmed().to_string()
        },
    ));

    if total == 0 {
        buf.push_str(&format!(
            " {}\n",
            "No agents running. Use `pu spawn` to start one.".dimmed()
        ));
    }

    if !root_agents.is_empty() {
        buf.push_str(&format!(" {}\n", "Root agents".bold().underline()));
        render_agent_table(
            buf,
            root_agents.iter().map(|a| AgentView {
                id: &a.id,
                name: &a.name,
                status: a.status,
                exit_code: a.exit_code,
                started_at: a.started_at,
                prompt: a.prompt.as_deref(),
                suspended: a.suspended,
            }),
            tick,
        );
        buf.push('\n');
    }

    for wt in worktrees {
        let wt_status = format!("{:?}", wt.status);
        buf.push_str(&format!(
            " {} {} {}\n",
            wt.name.bold().underline(),
            wt.branch.dimmed(),
            wt_status.dimmed()
        ));

        if wt.agents.is_empty() {
            buf.push_str(&format!("   {}\n", "(no agents)".dimmed()));
        } else {
            render_agent_table(
                buf,
                wt.agents.values().map(|a| AgentView {
                    id: &a.id,
                    name: &a.name,
                    status: a.status,
                    exit_code: a.exit_code,
                    started_at: a.started_at,
                    prompt: a.prompt.as_deref(),
                    suspended: a.suspended,
                }),
                tick,
            );
        }
        buf.push('\n');
    }
}

fn count_all(
    worktrees: &[WorktreeEntry],
    root_agents: &[AgentStatusReport],
    running: &mut usize,
    done: &mut usize,
    broken: &mut usize,
) {
    for a in root_agents {
        count_agent(a.status, a.exit_code, running, done, broken);
    }
    for wt in worktrees {
        for a in wt.agents.values() {
            count_agent(a.status, a.exit_code, running, done, broken);
        }
    }
}

struct AgentView<'a> {
    id: &'a str,
    name: &'a str,
    status: AgentStatus,
    exit_code: Option<i32>,
    started_at: chrono::DateTime<Utc>,
    prompt: Option<&'a str>,
    suspended: bool,
}

fn render_agent_table<'a>(
    buf: &mut String,
    agents: impl Iterator<Item = AgentView<'a>>,
    tick: usize,
) {
    for agent in agents {
        let spinner = SPINNER_FRAMES[tick % SPINNER_FRAMES.len()];

        let (indicator, status_str) = match agent.status {
            AgentStatus::Running if agent.suspended => {
                ("⏸".to_string(), "suspended".yellow().to_string())
            }
            AgentStatus::Running => (spinner.green().to_string(), "running".green().to_string()),
            AgentStatus::Broken => {
                let indicator = match agent.exit_code {
                    Some(0) => "✓".dimmed().to_string(),
                    _ => "✗".red().to_string(),
                };
                (indicator, crate::output::ended_colored(agent.exit_code))
            }
        };

        let elapsed = format_elapsed(agent.started_at);

        let prompt_preview = agent
            .prompt
            .map(|p| {
                let sanitized = sanitize_prompt(p);
                if sanitized.chars().count() > 50 {
                    let truncated: String = sanitized.chars().take(49).collect();
                    format!("{truncated}…")
                } else {
                    sanitized
                }
            })
            .unwrap_or_default();

        buf.push_str(&format!(
            "   {} {:<12} {:<12} {:<10} {:<8} {}\n",
            indicator,
            agent.id.dimmed(),
            agent.name,
            status_str,
            elapsed.dimmed(),
            prompt_preview.dimmed(),
        ));
    }
}

fn format_elapsed(started_at: chrono::DateTime<Utc>) -> String {
    let elapsed = Utc::now().signed_duration_since(started_at);
    let secs = elapsed.num_seconds().max(0);

    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m{}s", secs / 60, secs % 60)
    } else {
        format!("{}h{}m", secs / 3600, (secs % 3600) / 60)
    }
}

fn count_agent(
    status: AgentStatus,
    exit_code: Option<i32>,
    running: &mut usize,
    done: &mut usize,
    broken: &mut usize,
) {
    match status {
        AgentStatus::Running => *running += 1,
        AgentStatus::Broken => match exit_code {
            Some(0) => *done += 1,
            _ => *broken += 1,
        },
    }
}

/// Strip ANSI escape sequences and control characters, collapse whitespace.
fn sanitize_prompt(s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // Skip CSI sequences: ESC [ <params> <letter>
            if chars.peek() == Some(&'[') {
                chars.next();
                while let Some(&next) = chars.peek() {
                    chars.next();
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            result.push(' ');
        } else if c.is_control() {
            result.push(' ');
        } else {
            result.push(c);
        }
    }
    result.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn render_no_daemon(stdout: &mut std::io::Stdout) -> Result<(), CliError> {
    print!("\x1b[H\x1b[2J");
    print!(
        " {} {}\n\n {}\n",
        "pu watch".bold(),
        Utc::now().format("%H:%M:%S").to_string().dimmed(),
        "Daemon not running. Waiting...".yellow(),
    );
    stdout.flush().map_err(CliError::Io)
}

fn render_error(stdout: &mut std::io::Stdout, err: &str) -> Result<(), CliError> {
    print!("\x1b[H\x1b[2J");
    print!(
        " {} {}\n\n {} {}\n",
        "pu watch".bold(),
        Utc::now().format("%H:%M:%S").to_string().dimmed(),
        "Error:".red().bold(),
        err,
    );
    stdout.flush().map_err(CliError::Io)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_recent_start_time_format_elapsed_should_show_seconds() {
        let started = Utc::now() - chrono::Duration::seconds(42);
        let result = format_elapsed(started);
        assert_eq!(result, "42s");
    }

    #[test]
    fn given_minutes_elapsed_should_show_minutes_and_seconds() {
        let started = Utc::now() - chrono::Duration::seconds(125);
        let result = format_elapsed(started);
        assert_eq!(result, "2m5s");
    }

    #[test]
    fn given_hours_elapsed_should_show_hours_and_minutes() {
        let started = Utc::now() - chrono::Duration::seconds(7380);
        let result = format_elapsed(started);
        assert_eq!(result, "2h3m");
    }

    #[test]
    fn given_zero_seconds_should_show_0s() {
        let started = Utc::now();
        let result = format_elapsed(started);
        assert_eq!(result, "0s");
    }

    #[test]
    fn given_running_status_should_count_as_running() {
        let (mut r, mut d, mut b) = (0, 0, 0);
        count_agent(AgentStatus::Running, None, &mut r, &mut d, &mut b);
        assert_eq!((r, d, b), (1, 0, 0));
    }

    #[test]
    fn given_broken_with_exit_0_should_count_as_done() {
        let (mut r, mut d, mut b) = (0, 0, 0);
        count_agent(AgentStatus::Broken, Some(0), &mut r, &mut d, &mut b);
        assert_eq!((r, d, b), (0, 1, 0));
    }

    #[test]
    fn given_broken_with_nonzero_exit_should_count_as_broken() {
        let (mut r, mut d, mut b) = (0, 0, 0);
        count_agent(AgentStatus::Broken, Some(1), &mut r, &mut d, &mut b);
        assert_eq!((r, d, b), (0, 0, 1));
    }

    #[test]
    fn given_broken_with_no_exit_code_should_count_as_broken() {
        let (mut r, mut d, mut b) = (0, 0, 0);
        count_agent(AgentStatus::Broken, None, &mut r, &mut d, &mut b);
        assert_eq!((r, d, b), (0, 0, 1));
    }

    #[test]
    fn given_prompt_with_control_chars_sanitize_should_strip_them() {
        let input = "hello\x1b[31mworld\rfoo\nbar";
        let result = sanitize_prompt(input);
        assert_eq!(result, "hello world foo bar");
    }

    #[test]
    fn given_prompt_with_only_whitespace_sanitize_should_return_empty() {
        assert_eq!(sanitize_prompt("  \n\t\r  "), "");
    }

    #[test]
    fn given_clean_prompt_sanitize_should_preserve_content() {
        assert_eq!(sanitize_prompt("fix the auth bug"), "fix the auth bug");
    }
}
