use crate::client;
use crate::commands;
use crate::daemon_ctrl;
use crate::error::CliError;
use crate::output;
use pu_core::protocol::{Request, Response};
use pu_core::template;
use pu_tools::ops::spawn::{self, FetchBase, Place};
use std::collections::HashMap;
use std::path::Path;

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
    trigger: Option<String>,
    role: Option<String>,
    mode: Option<pu_core::types::AgentMode>,
    home: bool,
    // `--at`: the project is this machine's checkout, mapped to that
    // machine's. With `--machine` it is already that machine's root.
    at: bool,
    fetch_base: FetchBase,
    op_id: Option<String>,
    json: bool,
) -> Result<(), CliError> {
    // A mesh machine (`--at`, `--machine`): requests go through the local
    // daemon's router to it.
    let route = crate::address::route(socket);
    let remote = route.is_remote();
    if op_id.is_some() && !at && !remote {
        return Err(CliError::Other(
            "--op-id repeats a spawn on another machine: give its --at or --machine too".into(),
        ));
    }
    daemon_ctrl::ensure_daemon(socket).await?;
    if fetch_base.fetch || fetch_base.allow_local_base {
        daemon_ctrl::ensure_protocol(
            socket,
            daemon_ctrl::PROJECT_PLACEMENT_PROTOCOL,
            "--fetch and --allow-local-base",
        )
        .await?;
    }
    let here = commands::here()?;
    if let Some((_, name)) = route.remote()
        && !at
        && here.named.is_none()
    {
        return Err(commands::remote_project_required(name));
    }
    let place = Place {
        at,
        home,
        base,
        root,
        worktree,
        parent_worktree,
        top_level,
        fetch: fetch_base,
    };
    let cloning = |update: &Response| {
        if !json {
            let _ = output::print_response(update, false);
        }
    };
    let placed = spawn::place(&route, &here, place, &|note| eprintln!("{note}"), &cloning)
        .await
        .map_err(|error| output::refused(error, json))?;

    // Parse --var KEY=VALUE pairs
    let var_map = commands::parse_vars(&vars)?;

    // Home's templates, and a project's given by its root on another
    // machine, live on that machine: ask its daemon.
    let remote_template = match &template_name {
        Some(name) if home || (remote && !at) => {
            Some(fetch_template(socket, &placed.asked, name).await?)
        }
        _ => None,
    };
    let find_template = |name: &str| match remote_template {
        Some(template) => Some(template),
        None => template::find_template(Path::new(&placed.asked), name),
    };

    // Resolve prompt + agent override + command override from template/file/inline
    let (resolved_prompt, agent_override, command_override) =
        resolve_prompt(prompt, template_name, file, &var_map, find_template)?;

    // Unnamed: the daemon starts the `defaultAgent` of the project's config,
    // which for another machine is only readable there.
    let agent = agent.or(agent_override).unwrap_or_default();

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

    let agent = spawn::Agent {
        prompt: final_prompt,
        agent,
        name,
        command: resolved_command,
        no_auto,
        extra_args,
        plan_mode,
        trigger,
        role,
        mode,
        // A launch through the mesh names its operation, so a retry after a
        // dropped connection gets the first answer instead of a second agent.
        op_id: remote.then(|| op_id.unwrap_or_else(|| format!("o-{}", pu_core::id::session_id()))),
    };
    let launched = spawn::launch(&route, &placed, agent).await;
    if let Some(op_id) = launched.unsettled() {
        // The commit it started at, which the branch here may since have left.
        let base = placed
            .commit
            .as_ref()
            .map(|commit| format!(" --base {commit}"))
            .unwrap_or_default();
        eprintln!(
            "the spawn may have started; to get its answer without launching again, \
             repeat it with `--op-id {op_id}{base}`"
        );
    }
    let resp = output::check_response(launched.answer?, json)?;
    if let Response::SpawnResult { missing_env, .. } = &resp
        && !missing_env.is_empty()
    {
        let there = crate::address::routed_member().map_or("this machine", |(_, name)| name);
        eprintln!(
            "{there} has no value for {}, which this project needs: set it once in an env file \
             of the project's checkout there",
            missing_env.join(", ")
        );
    }
    if let Response::SpawnResult {
        env_files_not_copied,
        ..
    }
    | Response::CreateWorktreeResult {
        env_files_not_copied,
        ..
    } = &resp
        && !env_files_not_copied.is_empty()
    {
        eprintln!(
            "not copied to the new worktree: {}",
            env_files_not_copied.join(", ")
        );
    }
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
            scope: None,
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
/// The agent a template or prompt file names, if it names one.
fn template_agent(template: &template::Template) -> Option<String> {
    Some(template.agent.clone()).filter(|agent| !agent.is_empty())
}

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
            let agent_override = template_agent(&tpl);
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
            let agent_override = template_agent(&tpl);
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
