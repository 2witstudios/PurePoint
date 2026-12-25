use std::path::Path;

use owo_colors::OwoColorize;
use pu_core::protocol::{Request, Response};

use crate::commands::machines::{self, Question};
use crate::error::CliError;
use crate::{daemon_ctrl, output};

pub async fn run(socket: &Path, timeout: Option<u64>, json: bool) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    let question = Question {
        request: |root: &str| Request::Pulse {
            project_root: root.to_owned(),
        },
        nothing: Response::PulseReport {
            worktrees: Vec::new(),
            root_agents: Vec::new(),
        },
    };
    let mut view = machines::view(socket, timeout, question)
        .await
        .map_err(|error| output::refused(error, json))?;

    // An explicit --project keeps the single-project pulse; plain pulse
    // answers for every project, from any directory.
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
    let projects = view.projects();
    if json {
        let list: Vec<_> = projects
            .iter()
            .map(|project| {
                let mut entry = project.json();
                if let Some(rows) = project.rows() {
                    entry["pulse"] = rows.into();
                }
                entry
            })
            .collect();
        let value = serde_json::json!({
            "type": "machine_pulse",
            "projects": list,
            "unanswered": machines::unanswered_json(&view.unanswered),
        });
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(());
    }
    if projects.is_empty() {
        println!("No registered projects — add one with `pu projects add` or `pu init`");
    } else {
        println!("{}", format!("{} projects", projects.len()).bold());
    }
    let report = |answer: &Response| {
        if matches!(answer, Response::PulseReport { worktrees, root_agents }
            if worktrees.is_empty() && root_agents.is_empty())
        {
            return Ok(false);
        }
        output::print_response(answer, false)?;
        Ok(true)
    };
    view.print(report, "no agents", |_| {})?;
    machines::print_unanswered(&view.unanswered);
    Ok(())
}
