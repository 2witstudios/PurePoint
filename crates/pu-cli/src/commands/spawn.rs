use crate::client;
use crate::commands;
use crate::daemon_ctrl;
use crate::error::CliError;
use crate::output;
use pu_core::protocol::{Request, Response};
use pu_core::template;
use std::collections::HashMap;
use std::path::Path;

/// `--fetch` and `--allow-local-base` (plan §9 C6).
#[derive(Clone, Copy, Default)]
pub struct FetchBase {
    pub fetch: bool,
    pub allow_local_base: bool,
}

#[allow(clippy::too_many_arguments)]
pub async fn run(
    socket: &Path,
    prompt: Option<String>,
    agent: Option<String>,
    name: Option<String>,
    base: Option<String>,
    root: bool,
    worktree: Option<String>,
    parent_worktree: Option<String>,
    top_level: bool,
    template_name: Option<String>,
    file: Option<String>,
    command: Option<String>,
    vars: Vec<String>,
    no_auto: bool,
    agent_args: Option<String>,
    plan_mode: bool,
    no_trigger: bool,
    trigger: Option<String>,
    mode: Option<pu_core::types::AgentMode>,
    home: bool,
    fetch_base: FetchBase,
    json: bool,
) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    if fetch_base.fetch || fetch_base.allow_local_base {
        daemon_ctrl::ensure_protocol(
            socket,
            daemon_ctrl::PROJECT_PLACEMENT_PROTOCOL,
            "--fetch and --allow-local-base",
        )
        .await?;
    }

    // A fetched base starts a top-level worktree: never nest under the
    // worktree the command runs in.
    let infer_parent = !home
        && !fetch_base.fetch
        && !fetch_base.allow_local_base
        && parent_worktree.is_none()
        && !root
        && worktree.is_none()
        && !top_level
        && base.is_none()
        && !crate::machine_target::is_remote();
    let (project_root, inferred_parent) = tokio::task::spawn_blocking(move || {
        let root = commands::worktrees::project()?;
        let parent = if infer_parent {
            commands::worktrees::current_worktree(&root)?
        } else {
            None
        };
        Ok::<_, CliError>((root, parent))
    })
    .await
    .map_err(std::io::Error::other)??;
    if crate::commands::machine_view::root_is_cwd_fallback() {
        crate::commands::machine_view::ensure_registered_project(socket, &project_root).await?;
    }
    let project_root_path = std::path::PathBuf::from(&project_root);

    // Parse --var KEY=VALUE pairs
    let var_map = commands::parse_vars(&vars)?;

    // A machine's templates live on that machine, so ask its daemon.
    let remote_template = match &template_name {
        Some(name) if home || crate::machine_target::is_remote() => {
            Some(fetch_template(socket, &project_root, name).await?)
        }
        _ => None,
    };
    let find_template = |name: &str| match remote_template {
        Some(template) => Some(template),
        None => template::find_template(&project_root_path, name),
    };

    // Resolve prompt + agent override + command override from template/file/inline
    let (resolved_prompt, agent_override, command_override) =
        resolve_prompt(prompt, template_name, file, &var_map, find_template)?;

    let agent = agent.or(agent_override).unwrap_or_else(|| "claude".into());

    // --command flag takes precedence, then template command
    let resolved_command = command.or(command_override);

    // Terminal agents with a command don't require a prompt
    let final_prompt = if resolved_prompt.is_none() && resolved_command.is_some() {
        String::new()
    } else {
        resolved_prompt.unwrap_or_default()
    };

    // Split --agent-args string into individual args (supports quoted values)
    let extra_args: Vec<String> = match agent_args {
        Some(s) => shell_words::split(&s)
            .map_err(|e| CliError::Other(format!("failed to parse --agent-args: {e}")))?,
        None => vec![],
    };

    let spawn = Request::Spawn {
        prefer_chat: Default::default(),
        mode,
        project_root: if home {
            String::new()
        } else {
            project_root.clone()
        },
        prompt: final_prompt,
        agent,
        name,
        base,
        root,
        worktree,
        command: resolved_command,
        no_auto,
        extra_args,
        plan_mode,
        no_trigger,
        trigger,
        placement: None,
        // Rev 2.1: the local base overrides fetching.
        fetch_base: fetch_base.fetch && !fetch_base.allow_local_base,
        allow_local_base: fetch_base.allow_local_base,
    };
    let request = if home {
        Request::SpawnMachineHome {
            scope: project_root,
            request_id: pu_core::id::session_id(),
            launch: Box::new(spawn),
        }
    } else {
        match parent_worktree.or(inferred_parent) {
            Some(parent_worktree_id) => Request::NestedWorktree {
                project_root,
                parent_worktree_id,
                request: Box::new(spawn),
            },
            None => spawn,
        }
    };
    let resp = match client::send_request(socket, &request).await? {
        Response::Error { code, .. }
            if code == "PARSE_ERROR" && matches!(&request, Request::NestedWorktree { .. }) =>
        {
            Response::Error {
                code: "NOT_SUPPORTED".into(),
                message: "Update the owning daemon to create nested worktrees.".into(),
                detail: None,
            }
        }
        response => response,
    };
    let resp = output::check_response(resp, json)?;
    output::print_response(&resp, json)?;
    Ok(())
}

pub async fn machine_home_scope(socket: &Path) -> Result<String, CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    match client::send_request(socket, &Request::OpenMachineHome).await? {
        Response::MachineHome { scope, .. } => Ok(scope),
        Response::Error { code, .. } if code == "PARSE_ERROR" => Err(CliError::Other(
            "Update PurePoint on the selected machine to use its Home workspace.".into(),
        )),
        Response::Error { message, .. } => Err(CliError::Other(message)),
        other => Err(CliError::Other(format!(
            "unexpected machine Home response: {other:?}"
        ))),
    }
}

async fn fetch_template(
    socket: &Path,
    project_root: &str,
    name: &str,
) -> Result<template::Template, CliError> {
    let response = client::send_request(
        socket,
        &Request::GetTemplate {
            project_root: project_root.to_string(),
            name: name.to_string(),
        },
    )
    .await?;
    match output::check_response(response, false)? {
        Response::TemplateDetail {
            name,
            description,
            agent,
            body,
            source,
            command,
            ..
        } => Ok(template::Template {
            name,
            description,
            agent,
            body,
            source,
            command,
        }),
        other => Err(CliError::Other(format!(
            "unexpected response to template request: {other:?}"
        ))),
    }
}

/// Resolve the prompt from one of: --template, --file, or inline positional arg.
/// Returns (optional_prompt, optional_agent_override, optional_command_override).
#[allow(clippy::type_complexity)]
fn resolve_prompt(
    inline: Option<String>,
    template_name: Option<String>,
    file: Option<String>,
    vars: &HashMap<String, String>,
    find_template: impl FnOnce(&str) -> Option<template::Template>,
) -> Result<(Option<String>, Option<String>, Option<String>), CliError> {
    match (inline, template_name, file) {
        (Some(prompt), None, None) => Ok((Some(prompt), None, None)),
        (None, Some(name), None) => {
            let tpl = find_template(&name)
                .ok_or_else(|| CliError::Other(format!("template not found: {name}")))?;
            let agent_override = Some(tpl.agent.clone());
            let rendered = template::render(&tpl, vars);
            let command_override = template::render_command(&tpl, vars);
            Ok((Some(rendered), agent_override, command_override))
        }
        (None, None, Some(path)) => {
            let content = std::fs::read_to_string(&path)
                .map_err(|e| CliError::Other(format!("failed to read prompt file {path}: {e}")))?;
            // Parse as template (may have frontmatter)
            let file_name = Path::new(&path)
                .file_name()
                .map(|f| f.to_string_lossy().to_string())
                .unwrap_or_else(|| "prompt.md".into());
            let tpl = template::parse_template(&content, &file_name);
            let agent_override = if tpl.agent != "claude" {
                Some(tpl.agent.clone())
            } else {
                None
            };
            let rendered = template::render(&tpl, vars);
            let command_override = template::render_command(&tpl, vars);
            Ok((Some(rendered), agent_override, command_override))
        }
        // No prompt source — allowed when --command is set (terminal agent)
        (None, None, None) => Ok((None, None, None)),
        _ => Err(CliError::Other(
            "provide only one of: inline prompt, --template, or --file".into(),
        )),
    }
}

#[cfg(test)]
mod tests {}
