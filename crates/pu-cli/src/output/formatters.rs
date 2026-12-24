use owo_colors::OwoColorize;
use pu_core::types::{AgentStatus, TriggerSummary};

/// Return a colored status string for display (delegates with `suspended = false`).
pub(crate) fn status_colored(status: AgentStatus, exit_code: Option<i32>) -> String {
    status_colored_with_suspended(status, exit_code, false)
}

/// Return a colored status string, showing "benched" (yellow) for suspended alive agents.
pub(crate) fn status_colored_with_suspended(
    status: AgentStatus,
    exit_code: Option<i32>,
    suspended: bool,
) -> String {
    if suspended && status.is_alive() {
        return "benched".yellow().to_string();
    }
    match status {
        AgentStatus::Running => "running".green().to_string(),
        AgentStatus::Broken => ended_colored(exit_code),
    }
}

/// How an agent whose process has ended is shown: `done` when it exited 0,
/// `failed (exit N)` with another code, and `broken` when it ended with
/// none (lost with a daemon, or its exit never seen). The daemon reports
/// all three as `broken` with the exit code beside it.
pub(crate) fn ended_label(exit_code: Option<i32>) -> String {
    match exit_code {
        Some(0) => "done".into(),
        Some(code) => format!("failed (exit {code})"),
        None => "broken".into(),
    }
}

pub(crate) fn ended_colored(exit_code: Option<i32>) -> String {
    let label = ended_label(exit_code);
    match exit_code {
        Some(0) => label.dimmed().to_string(),
        _ => label.red().to_string(),
    }
}

/// ` (2 triggers, 1 paused)` after a chat that has any on.
pub(crate) fn trigger_label(triggers: Option<&TriggerSummary>) -> String {
    let (on, paused) = triggers.map_or((0, 0), |summary| (summary.on, summary.paused));
    let on = match on {
        0 => None,
        1 => Some("1 trigger".to_owned()),
        on => Some(format!("{on} triggers")),
    };
    let paused = (paused > 0).then(|| format!("{paused} paused").yellow().to_string());
    let words: Vec<String> = on.into_iter().chain(paused).collect();
    if words.is_empty() {
        return String::new();
    }
    format!(" ({})", words.join(", "))
}

pub(crate) fn format_duration(seconds: i64) -> String {
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3600 {
        format!("{}m {}s", seconds / 60, seconds % 60)
    } else {
        let h = seconds / 3600;
        let m = (seconds % 3600) / 60;
        format!("{h}h {m}m")
    }
}
