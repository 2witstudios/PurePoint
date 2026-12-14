use crate::client;
use crate::commands::{self, machine_view};
use crate::daemon_ctrl;
use crate::error::CliError;
use crate::output;
use owo_colors::OwoColorize;
use pu_core::protocol::Request;
use std::collections::HashMap;
use std::path::Path;

pub async fn run(
    socket: &Path,
    worktree: Option<String>,
    stat: bool,
    json: bool,
) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;

    // An explicit --project keeps the single-project diff; plain diff answers
    // for the whole machine, from any directory.
    if commands::explicit_project().is_some() {
        let project_root = commands::project_root_string()?;
        let resp = client::send_request(
            socket,
            &Request::Diff {
                project_root,
                worktree_id: worktree,
                stat,
            },
        )
        .await?;
        let resp = output::check_response(resp, json)?;
        output::print_response(&resp, json)?;
        return Ok(());
    }
    machine_diff(socket, worktree, stat, json).await
}

/// One project's diffs, in registry order.
enum Section {
    Diffs(Vec<pu_core::protocol::WorktreeDiffEntry>),
    Unavailable(String),
}

async fn machine_diff(
    socket: &Path,
    worktree: Option<String>,
    stat: bool,
    json: bool,
) -> Result<(), CliError> {
    let projects = machine_view::registered_projects(socket).await?;
    if projects.is_empty() {
        if json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "type": "machine_diff",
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
    let results = machine_view::fan_out(socket, &fetchable, |root| Request::Diff {
        project_root: root.to_owned(),
        worktree_id: worktree.clone(),
        stat,
    })
    .await;
    let reports: HashMap<String, Result<pu_core::protocol::Response, CliError>> =
        results.into_iter().collect();

    let mut sections = Vec::new();
    let mut nonmatches = 0usize;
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
                Some(Ok(pu_core::protocol::Response::DiffResult { diffs })) => {
                    Section::Diffs(diffs.clone())
                }
                // With an explicit worktree target, a healthy project that
                // does not own it is a nonmatch, not an availability failure.
                Some(Ok(pu_core::protocol::Response::Error { code, .. }))
                    if worktree.is_some() && code == "NOT_FOUND" =>
                {
                    nonmatches += 1;
                    continue;
                }
                Some(Err(error)) => Section::Unavailable(error.to_string()),
                Some(other) => Section::Unavailable(format!("unexpected daemon reply: {other:?}")),
                None => Section::Unavailable("no daemon reply".into()),
            }
        };
        sections.push((project, section));
    }
    if worktree.is_some() && nonmatches > 0 && sections.is_empty() {
        return Err(CliError::Other(format!(
            "worktree '{}' was not found on any registered project",
            worktree.clone().unwrap_or_default()
        )));
    }

    if json {
        let mut list = Vec::new();
        for (project, section) in &sections {
            let mut entry = serde_json::json!({
                "project_root": project.root,
                "name": project.name,
            });
            match section {
                Section::Diffs(diffs) => {
                    entry["diffs"] = serde_json::to_value(diffs)?;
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
                "type": "machine_diff",
                "projects": list,
            }))?
        );
        return Ok(());
    }

    for (project, section) in &sections {
        println!("\n{} {}", project.name.bold(), project.root.dimmed());
        match section {
            Section::Diffs(diffs) if diffs.is_empty() => {
                println!("{}", "no worktree changes".dimmed());
            }
            Section::Diffs(diffs) => output::print_response(
                &pu_core::protocol::Response::DiffResult {
                    diffs: diffs.clone(),
                },
                false,
            )?,
            Section::Unavailable(error) => {
                println!("{} {error}", "unavailable:".red().bold());
            }
        }
    }
    Ok(())
}
