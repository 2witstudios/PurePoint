use std::path::Path;

use crate::client;
use crate::commands::{self, machine_view};
use crate::daemon_ctrl;
use crate::error::CliError;
use crate::output;
use pu_core::protocol::{Request, Response};

/// Parse comma-separated tags string into a `Vec<String>`.
/// Empty string returns empty vec. Whitespace around each tag is trimmed.
fn parse_tags(tags: &str) -> Vec<String> {
    if tags.is_empty() {
        return Vec::new();
    }
    tags.split(',')
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect()
}

fn render_agent_def_rows(entries: &[serde_json::Value]) {
    if let Ok(agent_defs) = serde_json::from_value::<Vec<pu_core::protocol::AgentDefInfo>>(
        serde_json::Value::Array(entries.to_vec()),
    ) {
        let _ = output::print_response(&Response::AgentDefList { agent_defs }, false);
    }
}

pub async fn run_list(socket: &Path, json: bool) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    if commands::explicit_project().is_none() {
        return machine_view::print_machine_definitions(
            socket,
            "agent_defs",
            |root| Request::ListAgentDefs {
                project_root: root.to_owned(),
            },
            |response| match response {
                Response::AgentDefList { agent_defs } => serde_json::to_value(agent_defs).ok(),
                _ => None,
            },
            "scope",
            render_agent_def_rows,
            "no agent definitions",
            json,
        )
        .await;
    }
    let project_root = commands::project_root_string()?;
    let resp = client::send_request(socket, &Request::ListAgentDefs { project_root }).await?;
    let resp = output::check_response(resp, json)?;
    output::print_response(&resp, json)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn run_create(
    socket: &Path,
    name: &str,
    agent_type: &str,
    template: Option<String>,
    inline_prompt: Option<String>,
    command: Option<String>,
    tags: &str,
    scope: &str,
    json: bool,
) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    // An explicit --project keeps its root even for global scope; only a
    // global write with no selected project borrows a served root, which the
    // daemon ignores for global storage.
    let project_root = if scope == "global" && commands::explicit_project().is_none() {
        machine_view::global_scope_root(socket).await?
    } else {
        commands::project_root_string()?
    };
    let tags_vec = parse_tags(tags);
    let resp = client::send_request(
        socket,
        &Request::SaveAgentDef {
            project_root,
            name: name.to_string(),
            agent_type: agent_type.to_string(),
            template,
            inline_prompt,
            tags: tags_vec,
            scope: scope.to_string(),
            available_in_command_dialog: true,
            icon: None,
            command,
        },
    )
    .await?;
    let resp = output::check_response(resp, json)?;
    output::print_response(&resp, json)?;
    Ok(())
}

pub async fn run_show(socket: &Path, name: &str, json: bool) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    let project_root = commands::project_root_string()?;
    let resp = client::send_request(
        socket,
        &Request::GetAgentDef {
            project_root,
            name: name.to_string(),
        },
    )
    .await?;
    let resp = output::check_response(resp, json)?;
    output::print_response(&resp, json)?;
    Ok(())
}

pub async fn run_delete(
    socket: &Path,
    name: &str,
    scope: &str,
    json: bool,
) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    // An explicit --project keeps its root even for global scope; only a
    // global write with no selected project borrows a served root, which the
    // daemon ignores for global storage.
    let project_root = if scope == "global" && commands::explicit_project().is_none() {
        machine_view::global_scope_root(socket).await?
    } else {
        commands::project_root_string()?
    };
    let resp = client::send_request(
        socket,
        &Request::DeleteAgentDef {
            project_root,
            name: name.to_string(),
            scope: scope.to_string(),
        },
    )
    .await?;
    let resp = output::check_response(resp, json)?;
    output::print_response(&resp, json)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- parse_tags ---

    #[test]
    fn given_empty_string_should_return_empty_vec() {
        let result = parse_tags("");
        assert!(result.is_empty());
    }

    #[test]
    fn given_single_tag_should_return_one_element() {
        let result = parse_tags("review");
        assert_eq!(result, vec!["review"]);
    }

    #[test]
    fn given_comma_separated_tags_should_split() {
        let result = parse_tags("review,test,deploy");
        assert_eq!(result, vec!["review", "test", "deploy"]);
    }

    #[test]
    fn given_tags_with_whitespace_should_trim() {
        let result = parse_tags(" review , test , deploy ");
        assert_eq!(result, vec!["review", "test", "deploy"]);
    }

    #[test]
    fn given_trailing_comma_should_ignore_empty_entries() {
        let result = parse_tags("review,test,");
        assert_eq!(result, vec!["review", "test"]);
    }

    #[test]
    fn given_only_commas_should_return_empty_vec() {
        let result = parse_tags(",,,");
        assert!(result.is_empty());
    }
}
