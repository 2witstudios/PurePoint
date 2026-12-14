use crate::client;
use crate::commands::machine_view;
use crate::daemon_ctrl;
use crate::error::CliError;
use crate::output;
use owo_colors::OwoColorize;
use pu_core::protocol::{Request, Response};
use std::collections::HashMap;
use std::path::Path;

pub async fn run(socket: &Path, json: bool) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;

    // An explicit --project keeps the single-project pulse; plain pulse
    // answers for the whole machine, from any directory.
    if crate::commands::explicit_project().is_some() {
        let project_root = crate::commands::project_root_string()?;
        let resp = client::send_request(socket, &Request::Pulse { project_root }).await?;
        let resp = output::check_response(resp, json)?;
        output::print_response(&resp, json)?;
        return Ok(());
    }
    machine_pulse(socket, json).await
}

/// One project's pulse, in registry order.
enum Section {
    Report(Box<Response>),
    Empty,
    Unavailable(String),
}

async fn machine_pulse(socket: &Path, json: bool) -> Result<(), CliError> {
    let projects = machine_view::registered_projects(socket).await?;
    if projects.is_empty() {
        if json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "type": "machine_pulse",
                    "projects": [],
                }))?
            );
        } else {
            println!("No registered projects — add one with `pu projects add` or `pu init`");
        }
        return Ok(());
    }
    let fetchable: Vec<machine_view::MachineProject> =
        projects.iter().filter(|p| p.available).cloned().collect();
    let results = machine_view::fan_out(socket, &fetchable, |root| Request::Pulse {
        project_root: root.to_owned(),
    })
    .await;
    let reports: HashMap<String, Result<Response, CliError>> = results.into_iter().collect();

    let mut sections = Vec::new();
    for project in &projects {
        let section = if !project.available {
            Section::Unavailable(
                project
                    .error
                    .clone()
                    .unwrap_or_else(|| "project unavailable".into()),
            )
        } else {
            match reports.get(&project.root) {
                Some(Ok(report @ Response::PulseReport { .. })) => {
                    if let Response::PulseReport {
                        worktrees,
                        root_agents,
                    } = report
                        && worktrees.is_empty()
                        && root_agents.is_empty()
                    {
                        Section::Empty
                    } else {
                        Section::Report(Box::new(report.clone()))
                    }
                }
                Some(Err(error)) => Section::Unavailable(error.to_string()),
                Some(other) => Section::Unavailable(format!("unexpected daemon reply: {other:?}")),
                None => Section::Unavailable("no daemon reply".into()),
            }
        };
        sections.push((project, section));
    }

    if json {
        let mut list = Vec::new();
        for (project, section) in &sections {
            let mut entry = serde_json::json!({
                "project_root": project.root,
                "name": project.name,
            });
            match section {
                Section::Report(report) => {
                    entry["pulse"] = serde_json::to_value(report)?;
                }
                Section::Empty => {
                    entry["pulse"] = serde_json::json!({ "worktrees": [], "root_agents": [] });
                }
                Section::Unavailable(error) => {
                    entry["error"] = serde_json::Value::String(error.clone());
                }
            }
            list.push(entry);
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "type": "machine_pulse",
                "projects": list,
            }))?
        );
        return Ok(());
    }

    println!("{}", format!("{} projects", projects.len()).bold());
    for (project, section) in &sections {
        println!("\n{} {}", project.name.bold(), project.root.dimmed());
        match section {
            Section::Report(report) => output::print_response(report, false)?,
            Section::Empty => println!("{}", "no agents".dimmed()),
            Section::Unavailable(error) => {
                println!("{} {error}", "unavailable:".red().bold());
            }
        }
    }
    Ok(())
}
