use std::path::Path;

use pu_core::protocol::{Request, Response};

use crate::commands::machines::{self, Question};
use crate::error::CliError;
use crate::{daemon_ctrl, output};

pub async fn run(
    socket: &Path,
    worktree: Option<String>,
    stat: bool,
    timeout: Option<u64>,
    json: bool,
) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    let worktree_id = worktree.clone();
    let question = Question {
        request: move |root: &str| Request::Diff {
            project_root: root.to_owned(),
            worktree_id: worktree_id.clone(),
            stat,
        },
        nothing: Response::DiffResult { diffs: Vec::new() },
    };
    let mut view = machines::view(socket, timeout, question)
        .await
        .map_err(|error| output::refused(error, json))?;

    // An explicit --project keeps the single-project diff; plain diff answers
    // for every project, from any directory.
    if crate::commands::explicit_project().is_some() {
        let rows = view.one_project()?;
        if json {
            let mut value = rows.into();
            view.add_json(&mut value);
            println!("{}", serde_json::to_string_pretty(&value)?);
            return Ok(());
        }
        if !view.several {
            for answer in view.checkouts.iter().flat_map(|c| &c.answer) {
                output::print_response(answer, false)?;
            }
            return Ok(());
        }
    }
    if let Some(worktree) = &worktree {
        // With an explicit worktree target, a healthy project that does not
        // own it is a nonmatch, not an availability failure.
        let before = view.checkouts.len();
        view.checkouts.retain(|checkout| {
            !matches!(&checkout.answer, Err(CliError::DaemonError { code, .. }) if code == "NOT_FOUND")
        });
        if before > 0 && view.checkouts.is_empty() {
            return Err(CliError::Other(format!(
                "worktree '{worktree}' was not found on any registered project"
            )));
        }
    }
    let projects = view.projects();
    if json {
        let list: Vec<_> = projects
            .iter()
            .map(|project| {
                let mut entry = project.json();
                if let Some(mut rows) = project.rows() {
                    entry["diffs"] = rows.remove("diffs").unwrap_or_default();
                }
                entry
            })
            .collect();
        let value = serde_json::json!({
            "type": "machine_diff",
            "projects": list,
            "unanswered": machines::unanswered_json(&view.unanswered),
        });
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(());
    }
    if projects.is_empty() {
        println!("No registered projects — add one with `pu projects add` or `pu init`");
    }
    let diffs = |answer: &Response| {
        if matches!(answer, Response::DiffResult { diffs } if diffs.is_empty()) {
            return Ok(false);
        }
        output::print_response(answer, false)?;
        Ok(true)
    };
    view.print(diffs, "no worktree changes", |_| {})?;
    machines::print_unanswered(&view.unanswered);
    Ok(())
}
