//! The machines `pu status` covers, one row each: whether it answered, its
//! system, its load, and whether it has the project the command was run in.
//!
//! Load never decides a row's state: a machine whose daemon doesn't know
//! `MachineStats` (an older one answers `PARSE_ERROR`) shows "—" and no
//! `stats` in JSON (MESH-LOAD.4).

use std::path::Path;

use pu_core::mesh::reach::State;
use pu_core::mesh::store::printable;
use pu_core::protocol::{InventoryReport, MachineStats, Response};
use serde_json::{Value, json};

use super::machines::{Machine, Unanswered};

/// Whether a machine has the project the command was run in (MESH-RUN.6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checkout {
    /// Not run in a project other machines could have, or the machine
    /// couldn't say.
    Unknown,
    /// `pu spawn --at` would clone it there first.
    Missing,
    /// Cloned, at this path there.
    At(String),
}

/// One machine's row.
#[derive(Debug, Clone)]
pub struct Row {
    pub machine: Machine,
    pub state: State,
    pub health: Option<Response>,
    /// Its projects and agents; `None` when it didn't answer.
    pub report: Option<InventoryReport>,
    /// Its load (MESH-LOAD.4); `None` when it didn't say.
    pub stats: Option<MachineStats>,
    pub error: Option<(String, String)>,
    pub ms: u64,
    /// How this machine's session to it runs: `direct` or `hub` (C38).
    pub route: Option<String>,
    pub checkout: Checkout,
}

impl Row {
    pub fn new(machine: Machine) -> Self {
        Self {
            state: if machine.local {
                State::SelfLocal
            } else {
                State::Ok
            },
            machine,
            health: None,
            report: None,
            stats: None,
            error: None,
            ms: 0,
            route: None,
            checkout: Checkout::Unknown,
        }
    }

    pub fn unanswered(unanswered: &Unanswered) -> Self {
        Self {
            state: unanswered.state,
            error: Some((unanswered.code.clone(), unanswered.message.clone())),
            ..Self::new(unanswered.machine.clone())
        }
    }
}

/// Which machines have the project that holds `here`, by its git identity.
/// The first row is this machine.
pub fn find_checkouts(rows: &mut [Row], here: &Path) {
    use pu_core::canon::CanonicalPath as _;
    let here = here.canonical().unwrap_or_else(|_| here.to_path_buf());
    let project = rows
        .first()
        .and_then(|row| row.report.as_ref())
        .and_then(|report| {
            report
                .projects
                .iter()
                .filter(|project| here.starts_with(&project.project_root))
                .max_by_key(|project| project.project_root.len())
        })
        // With no remote it is only here, and can't be cloned elsewhere.
        .filter(|project| project.identity.remote_url.is_some())
        .and_then(|project| project.identity.project_id.clone());
    let Some(project) = project else { return };
    for row in rows {
        let Some(report) = &row.report else {
            continue;
        };
        let found = report
            .projects
            .iter()
            .find(|p| p.identity.project_id.as_deref() == Some(project.as_str()));
        row.checkout = match found {
            Some(found) => Checkout::At(found.project_root.clone()),
            // A project it couldn't read or identify might be this one.
            None if report.complete
                && report
                    .projects
                    .iter()
                    .all(|p| p.identity.project_id.is_some()) =>
            {
                Checkout::Missing
            }
            None => Checkout::Unknown,
        };
    }
}

fn protocol_of(row: &Row) -> Option<u32> {
    match &row.health {
        Some(Response::HealthReport {
            protocol_version, ..
        }) => Some(*protocol_version),
        _ => None,
    }
}

pub fn row_json(row: &Row) -> Value {
    let mut value = json!({
        "machine": row.machine.json(),
        "state": row.state.as_str(),
        "ms": row.ms,
    });
    let object = value.as_object_mut().expect("an object");
    if let Some(health) = &row.health {
        object.insert(
            "health".into(),
            serde_json::to_value(health).unwrap_or(Value::Null),
        );
    }
    if let Some(stats) = &row.stats {
        object.insert(
            "stats".into(),
            serde_json::to_value(stats).unwrap_or(Value::Null),
        );
    }
    match &row.checkout {
        Checkout::Unknown => {}
        Checkout::Missing => {
            object.insert("project_root".into(), Value::Null);
        }
        Checkout::At(root) => {
            object.insert("project_root".into(), json!(root));
        }
    }
    if let Some((code, message)) = &row.error {
        object.insert("error".into(), json!({"code": code, "message": message}));
    }
    if let Some(route) = &row.route {
        object.insert("route".into(), json!(route));
    }
    value
}

/// The text table.
pub fn table(mesh_name: &str, rows: &[Row]) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    if !mesh_name.is_empty() {
        let _ = writeln!(out, "mesh {}", printable(mesh_name));
    }
    let width = rows
        .iter()
        .map(|row| row.machine.shown().chars().count())
        .max()
        .unwrap_or(8)
        .max(8);
    let loads: Vec<String> = rows
        .iter()
        .map(|row| row.stats.as_ref().map_or("—".into(), load_summary))
        .collect();
    let load_width = loads
        .iter()
        .map(|load| load.chars().count())
        .max()
        .unwrap_or(4)
        .max(4);
    // Only in a project that other machines could have.
    let in_project = rows.iter().any(|row| row.checkout != Checkout::Unknown);
    let project_column = |text: &str| {
        if in_project {
            format!("{text:<10}  ")
        } else {
            String::new()
        }
    };
    let _ = writeln!(
        out,
        "{:<width$}  {:<12} {:<7}  {:>6}  {:>8}  {}{:<load_width$}  MEMBER",
        "MACHINE",
        "STATE",
        "OS",
        "AGENTS",
        "PROTOCOL",
        project_column("PROJECT"),
        "LOAD"
    );
    for (row, load) in rows.iter().zip(&loads) {
        let agents = row
            .report
            .as_ref()
            .map_or("-".into(), |report| report.agents.len().to_string());
        let protocol = protocol_of(row).map_or("-".into(), |v| v.to_string());
        // `{:<}` pads by chars, so "—" lines up with the summaries.
        let _ = writeln!(
            out,
            "{:<width$}  {:<12} {:<7}  {:>6}  {:>8}  {}{:<load_width$}  {}",
            row.machine.shown(),
            row.state.as_str(),
            row.stats
                .as_ref()
                .and_then(|stats| stats.os.as_deref())
                .unwrap_or("-"),
            agents,
            protocol,
            project_column(match row.checkout {
                Checkout::At(_) => "cloned",
                Checkout::Missing => "not cloned",
                Checkout::Unknown => "-",
            }),
            load,
            match (&row.machine.member_id, &row.route) {
                (Some(id), Some(route)) => format!("{id}  {route}"),
                (Some(id), None) => id.clone(),
                (None, _) => "-".into(),
            },
        );
    }
    out
}

/// One machine's load at a glance: `load 2.1/10 · mem 61% · 212 GB free
/// · 3 agents`, then `on battery` and `building` when they hold.
pub fn load_summary(stats: &MachineStats) -> String {
    let memory = if stats.mem_total_bytes == 0 {
        "mem ?".to_string()
    } else {
        format!(
            "mem {:.0}%",
            stats.mem_used_bytes as f64 * 100.0 / stats.mem_total_bytes as f64
        )
    };
    let free = stats.disk_free_bytes as f64 / 1e9;
    let disk = if stats.disk_total_bytes == 0 {
        "disk ?".to_string()
    } else if free >= 10.0 {
        format!("{free:.0} GB free")
    } else {
        format!("{free:.1} GB free")
    };
    let agents = match stats.agents_running {
        1 => "1 agent".to_string(),
        n => format!("{n} agents"),
    };
    let mut parts = vec![
        format!("load {:.1}/{}", stats.load_1m, stats.cpu_count),
        memory,
        disk,
        agents,
    ];
    if stats.on_battery == Some(true) {
        parts.push("on battery".into());
    }
    if stats.heavy_builds_running > 0 {
        parts.push("building".into());
    }
    parts.join(" · ")
}

#[cfg(test)]
#[path = "machine_rows_tests.rs"]
mod tests;
