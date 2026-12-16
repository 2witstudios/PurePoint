use crate::client;
use crate::commands;
use crate::daemon_ctrl;
use crate::error::CliError;
use crate::output;
use pu_core::protocol::{Request, Response};
use pu_core::template;
use std::collections::HashMap;
use std::path::Path;

/// `--fetch` and `--allow-local-base` (plan §9 C6), and `--no-publish`
/// (MESH-MIRROR).
#[derive(Clone, Copy, Default)]
pub struct FetchBase {
    pub fetch: bool,
    pub allow_local_base: bool,
    /// Don't put an unpushed base commit into the hub's mirror.
    pub no_publish: bool,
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
    op_id: Option<String>,
    json: bool,
) -> Result<(), CliError> {
    // `--at <computer>` in the mesh (MESH-PLACE): requests go through the
    // local daemon's router to it.
    let at_member = client::mesh_member().map(str::to_owned);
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
        && !crate::machine_target::is_remote()
        && at_member.is_none();
    let mesh = at_member.is_some();
    let (project_root, inferred_parent) = tokio::task::spawn_blocking(move || {
        // At a mesh computer, `place()` maps this computer's checkout to
        // that one's.
        let root = if mesh {
            commands::worktrees::local_project()?
        } else {
            commands::worktrees::project()?
        };
        let parent = if infer_parent {
            commands::worktrees::current_worktree(&root)?
        } else {
            None
        };
        Ok::<_, CliError>((root, parent))
    })
    .await
    .map_err(std::io::Error::other)??;
    if crate::commands::machine_view::root_is_cwd_fallback() && at_member.is_none() {
        crate::commands::machine_view::ensure_registered_project(socket, &project_root).await?;
    }
    // At a mesh computer: its checkout of this project, and for a new
    // worktree the exact commit to start from (MESH-BRIDGE).
    let placed = match &at_member {
        Some(_) if !home => Some(
            place(
                socket,
                &project_root,
                base.clone(),
                !root && worktree.is_none() && parent_worktree.is_none(),
                fetch_base,
            )
            .await?,
        ),
        _ => None,
    };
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

    let (project_root, base, base_commit) = match placed {
        Some(placed) => (placed.root, placed.base, placed.commit),
        None => (project_root, base, None),
    };
    // A launch through the mesh names its operation, so a retry after a
    // dropped connection gets the first answer instead of a second agent.
    let op_id = at_member
        .as_ref()
        .map(|_| op_id.unwrap_or_else(|| format!("o-{}", pu_core::id::session_id())));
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
        base_commit,
        op_id: op_id.clone(),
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
    let sent = match &op_id {
        Some(op_id) => send_once(socket, &request, &repeat_flags(op_id, &request)).await?,
        None => client::send_request(socket, &request).await?,
    };
    let resp = match sent {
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

/// Where a spawn at a mesh computer goes there.
struct Placed {
    /// That computer's checkout of this project.
    root: String,
    base: Option<String>,
    /// The exact commit a new worktree starts at.
    commit: Option<String>,
}

/// Find the mesh computer's checkout of the project at `local_root` (by its
/// project ID, C1), and for a new worktree resolve `base` here to the exact
/// commit it starts at. With `--fetch` that computer fetches the base from
/// its remote instead and pins what it fetched.
async fn place(
    socket: &Path,
    local_root: &str,
    base: Option<String>,
    new_worktree: bool,
    fetch_base: FetchBase,
) -> Result<Placed, CliError> {
    use pu_core::protocol::InventoryKind;
    let here = client::send_local_request(
        socket,
        &Request::Inventory {
            project_root: Some(local_root.to_owned()),
            kind: InventoryKind::Projects,
            state: None,
        },
    )
    .await?;
    let identity = match output::check_response(here, false)? {
        Response::Inventory(report) => report.projects.into_iter().next().map(|p| p.identity),
        other => {
            return Err(CliError::Other(format!(
                "unexpected inventory answer: {other:?}"
            )));
        }
    }
    .unwrap_or_default();
    let name = crate::address::routed_member().map_or("that computer", |(_, name)| name);
    let Some(project_id) = identity.project_id.clone() else {
        return Err(CliError::Other(
            "this project has no git remote, so it is only on this computer: publish it \
             first (`pu projects publish <url> --push`)"
                .into(),
        ));
    };
    let there = client::send_request(
        socket,
        &Request::Inventory {
            project_root: None,
            kind: InventoryKind::Projects,
            state: None,
        },
    )
    .await?;
    let found: Vec<(String, bool)> = match output::check_response(there, false)? {
        Response::Inventory(report) => report
            .projects
            .into_iter()
            .filter(|p| p.identity.project_id.as_deref() == Some(project_id.as_str()))
            .map(|p| (p.project_root, p.tcc_protected))
            .collect(),
        other => {
            return Err(CliError::Other(format!(
                "unexpected inventory answer: {other:?}"
            )));
        }
    };
    let checkouts: Vec<String> = found.iter().map(|(root, _)| root.clone()).collect();
    let Some((root, tcc_protected)) = found.first().cloned() else {
        let url = identity.remote_url.as_deref().unwrap_or("<remote>");
        return Err(CliError::Other(format!(
            "{name} has no checkout of this project ({project_id}): clone it there first \
             (`pu projects clone {url}` on {name}, or Open at {name} in the app)"
        )));
    };
    if checkouts.len() > 1 {
        eprintln!(
            "{name} has this project at {}; using {root}",
            checkouts.join(", ")
        );
    }
    // That computer says whether macOS guards the folder (it knows its OS).
    if tcc_protected {
        eprintln!(
            "{name} keeps this project in {root}, a folder macOS guards: an agent started \
             remotely there may be refused access until {name}'s daemon is allowed it \
             (System Settings > Privacy & Security > Files and Folders, or Full Disk Access)"
        );
    }
    if !new_worktree {
        return Ok(Placed {
            root,
            base,
            commit: None,
        });
    }
    // R2: a worktree on another computer starts at an exact commit, never
    // at a branch tip that computer fetches by name.
    if fetch_base.fetch || fetch_base.allow_local_base {
        return Err(CliError::Other(format!(
            "a worktree at {name} starts at the exact commit named here: drop --fetch and \
             --allow-local-base"
        )));
    }
    // A full commit ID is the start itself (a repeat's `--base <sha>`);
    // anything else names a branch here, pinned to its commit.
    let (base, rev, commit) = match base {
        Some(sha) if is_full_commit(&sha) => (None, sha.clone(), sha),
        base => {
            let base = base.or(identity.current_branch);
            let rev = base.clone().unwrap_or_else(|| "HEAD".into());
            let commit = local_commit(local_root, &rev).await?;
            (base, rev, commit)
        }
    };
    eprintln!(
        "starting at {name} from {rev} at {} (this computer's commit; {name} fetches it if it lacks it)",
        &commit[..commit.len().min(12)]
    );
    // A commit this computer doesn't have (a `--base <sha>` from
    // elsewhere) is not this computer's to publish; `--no-publish` keeps
    // it on this computer.
    if !fetch_base.no_publish && on_a_remote_branch(local_root, &commit).await == Some(false) {
        publish_to_mirror(socket, local_root, &commit).await;
    }
    Ok(Placed {
        root,
        base,
        commit: Some(commit),
    })
}

/// The flags that repeat `request` exactly: its operation ID, and the
/// commit it started at, which the branch here may since have left.
fn repeat_flags(op_id: &str, request: &Request) -> String {
    let spawn = match request {
        Request::NestedWorktree { request, .. } => request.as_ref(),
        other => other,
    };
    match spawn {
        Request::Spawn {
            base_commit: Some(commit),
            ..
        } => format!("`--op-id {op_id} --base {commit}`"),
        _ => format!("`--op-id {op_id}`"),
    }
}

/// A full commit ID (SHA-1 or SHA-256, lowercase hex).
fn is_full_commit(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether a remote-tracking branch here contains `commit` (so the
/// project's origin likely has it); `None` when this checkout lacks it.
async fn on_a_remote_branch(root: &str, commit: &str) -> Option<bool> {
    let output = tokio::process::Command::from(pu_core::git_env::git())
        .arg("-C")
        .arg(root)
        .args([
            "branch",
            "--remotes",
            "--format=%(refname)",
            "--contains",
            commit,
        ])
        .output()
        .await;
    match output {
        Ok(o) if o.status.success() => Some(!o.stdout.trim_ascii().is_empty()),
        _ => None,
    }
}

/// A commit no remote branch here holds: put it in the hub's mirror
/// (MESH-MIRROR), so the target can start from it without the origin.
/// Without a hub the target says what it lacks.
async fn publish_to_mirror(socket: &Path, root: &str, commit: &str) {
    let short = &commit[..commit.len().min(12)];
    let request = Request::MirrorPublish {
        project_root: root.to_owned(),
        commit: commit.to_owned(),
    };
    match client::send_local_request(socket, &request).await {
        Ok(Response::Ok) => eprintln!("{short} is on no remote branch: put it in the hub's mirror"),
        Ok(Response::Error { code, .. }) if code == pu_core::protocol::MIRROR_UNAVAILABLE => {}
        Ok(Response::Error { message, .. }) => {
            eprintln!("{short} is on no remote branch and the hub's mirror refused it: {message}")
        }
        Ok(_) => {}
        Err(error) => eprintln!("{short} could not be put in the hub's mirror: {error}"),
    }
}

/// The full commit `rev` names in the repository at `root`.
async fn local_commit(root: &str, rev: &str) -> Result<String, CliError> {
    let output = tokio::process::Command::from(pu_core::git_env::git())
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "--verify", "--quiet", "--end-of-options"])
        .arg(format!("{rev}^{{commit}}"))
        .output()
        .await?;
    let commit = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() || commit.is_empty() {
        return Err(CliError::Other(format!("{rev} names no commit in {root}")));
    }
    Ok(commit)
}

/// Codes after which a mesh call may or may not have reached its target.
const IN_DOUBT: &[&str] = &["PEER_UNREACHABLE", "PEER_BUSY"];
/// How long a repeat waits for a launch the target is still carrying out.
const SETTLE_WITHIN: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// Whether `sent` leaves it unknown if the launch started: the connection
/// failed, timed out or closed before the answer.
fn in_doubt(sent: &Result<Response, CliError>) -> bool {
    match sent {
        Ok(Response::Error { code, .. }) => IN_DOUBT.contains(&code.as_str()),
        Ok(_) => false,
        Err(CliError::Io(_) | CliError::RequestTimeout(_) | CliError::Json(_)) => true,
        Err(_) => false,
    }
}

fn in_progress(sent: &Result<Response, CliError>) -> bool {
    matches!(sent, Ok(Response::Error { code, .. }) if code == pu_core::protocol::OP_IN_PROGRESS)
}

/// Send a launch that carries an operation ID. When the connection fails,
/// ask once more with the same ID; while the target is still carrying the
/// launch out, ask again (backing off, up to [`SETTLE_WITHIN`]) until it
/// answers. A repeat is answered from the target's receipt, so this never
/// launches twice. When the answer is still unknown, `repeat` says how to
/// ask for it later.
async fn send_once(socket: &Path, request: &Request, repeat: &str) -> Result<Response, CliError> {
    let started = std::time::Instant::now();
    let mut answer = client::send_request(socket, request).await;
    let (mut retried, mut wait) = (false, std::time::Duration::from_secs(1));
    loop {
        let again = if in_progress(&answer) && started.elapsed() < SETTLE_WITHIN {
            true
        } else if in_doubt(&answer) && !retried {
            retried = true;
            true
        } else {
            false
        };
        if !again {
            break;
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(std::time::Duration::from_secs(15));
        answer = client::send_request(socket, request).await;
    }
    if in_doubt(&answer) || in_progress(&answer) {
        eprintln!(
            "the spawn may have started; to get its answer without launching again, \
             repeat it with {repeat}"
        );
    }
    answer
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
