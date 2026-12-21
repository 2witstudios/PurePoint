//! `pu skills`: the skills every agent gets, whatever its harness, and the
//! conflicts the merge of the harness folders left for the person.

use std::path::Path;

use crate::client;
use crate::daemon_ctrl;
use crate::error::CliError;
use crate::output;
use pu_core::protocol::{Request, Response};

/// The project whose skills to include: the one here, when there is one.
fn project() -> Option<String> {
    crate::commands::local_project_root_string().ok()
}

async fn list(socket: &Path) -> Result<Response, CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    client::send_request(
        socket,
        &Request::SkillsList {
            project_root: project(),
        },
    )
    .await
}

pub async fn run_list(socket: &Path, json: bool) -> Result<(), CliError> {
    let response = output::check_response(list(socket).await?, json)?;
    output::print_response(&response, json)
}

pub async fn run_conflicts(socket: &Path, json: bool) -> Result<(), CliError> {
    let response = output::check_response(list(socket).await?, json)?;
    let Response::SkillList { conflicts, .. } = response else {
        return output::print_response(&response, json);
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&conflicts)?);
        return Ok(());
    }
    print!("{}", output::skill_conflict_lines(&conflicts));
    Ok(())
}

pub async fn run_resolve(socket: &Path, id: &str, keep: &str, json: bool) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    let response = client::send_request(
        socket,
        &Request::SkillResolveConflict {
            id: id.to_owned(),
            keep: keep.to_owned(),
        },
    )
    .await?;
    let response = output::check_response(response, json)?;
    output::print_response(&response, json)
}
