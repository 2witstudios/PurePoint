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
    trigger: Option<String>,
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
    let at_member = client::mesh_member().map(str::to_owned);
    if op_id.is_some() && !at && at_member.is_none() {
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
        && at_member.is_none();
    let from_here = at
        && !home
        && base.is_none()
        && !root
        && worktree.is_none()
        && parent_worktree.is_none()
        && !top_level;
    let (project_root, inferred_parent, start_here) = tokio::task::spawn_blocking(move || {
        // With `--at`, `place()` maps this machine's checkout to that one's.
        let root = if at {
            commands::worktrees::local_project()?
        } else {
            commands::worktrees::project()?
        };
        let parent = if infer_parent {
            commands::worktrees::current_worktree(&root)?
        } else {
            None
        };
        // Run in a worktree, it means that worktree's code, there as here.
        let start = if from_here {
            commands::worktrees::worktree_start(&root, &std::env::current_dir()?)?
        } else {
            None
        };
        Ok::<_, CliError>((root, parent, start))
    })
    .await
    .map_err(std::io::Error::other)??;
    let base = match start_here {
        Some((start, uncommitted)) => {
            if uncommitted {
                eprintln!(
                    "this worktree has uncommitted changes, which stay here: the other machine \
                     starts from your last commit"
                );
            }
            Some(start)
        }
        None => base,
    };
    if crate::commands::machine_view::root_is_cwd_fallback() && at_member.is_none() {
        crate::commands::machine_view::ensure_registered_project(socket, &project_root).await?;
    }
    // At a mesh machine: its checkout of this project, and for a new
    // worktree the exact commit to start from (MESH-BRIDGE).
    let new_worktree = !root && worktree.is_none() && parent_worktree.is_none();
    let remote_root = at_member.is_some() && !at && !home;
    let placed = match &at_member {
        Some(_) if home => None,
        Some(_) if at => Some(
            place(
                socket,
                &project_root,
                base.clone(),
                new_worktree,
                fetch_base,
                json,
            )
            .await?,
        ),
        Some(_) => {
            let (base, commit) = if new_worktree {
                refuse_fetch_flags(fetch_base)?;
                let (base, commit) = remote_start(socket, &project_root, base.clone()).await?;
                (base, Some(commit))
            } else {
                (base.clone(), None)
            };
            Some(Placed {
                root: project_root.clone(),
                base,
                commit,
            })
        }
        None => None,
    };
    let project_root_path = std::path::PathBuf::from(&project_root);

    // Parse --var KEY=VALUE pairs
    let var_map = commands::parse_vars(&vars)?;

    // Home's templates, and a project's given by its root on another
    // machine, live on that machine: ask its daemon.
    let remote_template = match &template_name {
        Some(name) if home || remote_root => {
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

/// Where a spawn at a mesh machine goes there.
struct Placed {
    /// That machine's checkout of this project.
    root: String,
    base: Option<String>,
    /// The exact commit a new worktree starts at.
    commit: Option<String>,
}

/// Find the mesh machine's checkout of the project at `local_root` (by its
/// project ID, C1), cloning it there when it has none, and for a new worktree
/// resolve `base` here to the exact commit it starts at.
async fn place(
    socket: &Path,
    local_root: &str,
    base: Option<String>,
    new_worktree: bool,
    fetch_base: FetchBase,
    json: bool,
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
    let name = crate::address::routed_member().map_or("that machine", |(_, name)| name);
    let (Some(project_id), Some(url)) = (identity.project_id.clone(), identity.remote_url.clone())
    else {
        return Err(CliError::Other(
            "this project has no git remote, so it is only on this machine: publish it \
             first (`pu projects publish <url> --push`)"
                .into(),
        ));
    };
    // Before anything is cloned: a base that can't be used clones nothing.
    let start = if new_worktree {
        // R2: a worktree on another machine starts at an exact commit, never
        // at a branch tip that machine fetches by name.
        refuse_fetch_flags(fetch_base)?;
        // A full commit ID is the start itself (a repeat's `--base <sha>`);
        // anything else names a branch here, pinned to its commit.
        Some(match base.clone() {
            Some(sha) if is_full_commit(&sha) => (None, sha.clone(), sha),
            base => {
                let base = base.or(identity.current_branch);
                let rev = base.clone().unwrap_or_else(|| "HEAD".into());
                let commit = local_commit(local_root, &rev).await?;
                (base, rev, commit)
            }
        })
    } else {
        None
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
    if found.len() > 1 {
        let checkouts: Vec<&str> = found.iter().map(|(root, _)| root.as_str()).collect();
        eprintln!(
            "{name} has this project at {}; using {}",
            checkouts.join(", "),
            checkouts[0]
        );
    }
    let root = match found.into_iter().next() {
        Some((root, tcc_protected)) => {
            // That machine says whether macOS guards the folder (it knows its OS).
            if tcc_protected {
                eprintln!(
                    "{name} keeps this project in {root}, a folder macOS guards: an agent started \
                     remotely there may be refused access until {name}'s daemon is allowed it \
                     (System Settings > Privacy & Security > Files and Folders, or Full Disk Access)"
                );
            }
            root
        }
        None => clone_there(socket, name, url, json).await?,
    };
    let Some((base, rev, commit)) = start else {
        return Ok(Placed {
            root,
            base,
            commit: None,
        });
    };
    eprintln!(
        "starting at {name} from {rev} at {} (this machine's commit; {name} fetches it if it lacks it)",
        &commit[..commit.len().min(12)]
    );
    // A commit this machine doesn't have (a `--base <sha>` from
    // elsewhere) is not this machine's to publish; `--no-publish` keeps
    // it on this machine.
    if !fetch_base.no_publish && on_a_remote_branch(local_root, &commit).await == Some(false) {
        publish_to_mirror(socket, local_root, &commit).await;
    }
    Ok(Placed {
        root,
        base,
        commit: Some(commit),
    })
}

/// Clone the project on the routed machine, with that machine's own git
/// sign-in and in the folder it suggests, and answer its root there. A clone
/// that fails is undone by its daemon, so nothing is left to clean up.
async fn clone_there(
    socket: &Path,
    name: &str,
    url: String,
    json: bool,
) -> Result<String, CliError> {
    eprintln!("{name} doesn't have this project yet: cloning {url} there");
    match crate::commands::projects::clone_project(socket, url, None, json).await? {
        Response::CloneProjectResult { project_root, .. } => {
            eprintln!("cloned to {project_root} on {name}");
            Ok(project_root)
        }
        Response::Error {
            code,
            message,
            detail,
        } => {
            let refused = Response::Error {
                code,
                message: format!("could not clone this project on {name}: {message}"),
                detail,
            };
            output::check_response(refused, json)?;
            Err(CliError::Other("the clone failed".into()))
        }
        other => Err(CliError::Other(format!(
            "unexpected reply to clone_project: {other:?}"
        ))),
    }
}

/// A worktree on another machine starts at an exact commit, so the flags
/// that choose between a fetched and a local branch tip don't apply (R2).
fn refuse_fetch_flags(fetch_base: FetchBase) -> Result<(), CliError> {
    if !fetch_base.fetch && !fetch_base.allow_local_base {
        return Ok(());
    }
    Err(CliError::Other(
        "a worktree on another machine starts at an exact commit: drop --fetch and \
         --allow-local-base"
            .into(),
    ))
}

/// Where a new worktree starts in the project at `root` on the routed
/// machine: the base to record and the exact commit (R2). That is `base`,
/// which must be a full commit ID since its branches can't be read from
/// here, else the commit that machine's checkout is at now.
pub(super) async fn remote_start(
    socket: &Path,
    root: &str,
    base: Option<String>,
) -> Result<(Option<String>, String), CliError> {
    use pu_core::protocol::InventoryKind;
    let name = crate::address::routed_member().map_or("that machine", |(_, name)| name);
    match base {
        Some(sha) if is_full_commit(&sha) => return Ok((None, sha)),
        Some(base) => {
            return Err(CliError::Other(format!(
                "--base {base}: with --machine the base must be a full commit ID; without \
                 --base, the worktree starts where {name}'s checkout is"
            )));
        }
        None => {}
    }
    let there = client::send_request(
        socket,
        &Request::Inventory {
            project_root: Some(root.to_owned()),
            kind: InventoryKind::Projects,
            state: None,
        },
    )
    .await?;
    let identity = match output::check_response(there, false)? {
        Response::Inventory(report) => report.projects.into_iter().next().map(|p| p.identity),
        other => {
            return Err(CliError::Other(format!(
                "unexpected inventory answer: {other:?}"
            )));
        }
    }
    .unwrap_or_default();
    match identity.head {
        Some(head) => Ok((identity.current_branch, head)),
        None => Err(CliError::Other(format!(
            "{name} reports no commit for {root}: name the one to start from with \
             --base <full commit ID>"
        ))),
    }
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
pub(super) const IN_DOUBT: &[&str] = &["PEER_UNREACHABLE", "PEER_BUSY", "ANSWER_LOST"];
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

    /// The one repeat after a lost answer names the same launch, which the
    /// target then answers from its receipt instead of starting another.
    #[tokio::test]
    async fn given_a_lost_answer_should_ask_once_more_for_the_same_launch() {
        let temp = tempfile::tempdir().unwrap();
        let socket = temp.path().join("daemon.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(async move {
            let mut asked = Vec::new();
            for _ in 0..2 {
                let (client, _) = listener.accept().await.unwrap();
                let (read, mut write) = client.into_split();
                let mut line = String::new();
                BufReader::new(read).read_line(&mut line).await.unwrap();
                asked.push(line);
                write
                    .write_all(
                        b"{\"type\":\"error\",\"code\":\"ANSWER_LOST\",\"message\":\"lost\"}\n",
                    )
                    .await
                    .unwrap();
            }
            // A third would wait here.
            let third = listener.accept();
            let third = tokio::time::timeout(std::time::Duration::from_secs(3), third).await;
            (asked, third.is_ok())
        });
        let request: Request = serde_json::from_value(serde_json::json!({
            "type": "spawn", "project_root": "/repo", "prompt": "go", "op_id": "o-one",
        }))
        .unwrap();

        let answer = send_once(&socket, &request, "--op-id o-one").await.unwrap();

        assert!(matches!(answer, Response::Error { code, .. } if code == "ANSWER_LOST"));
        let (asked, third) = server.await.unwrap();
        assert!(asked[0].contains("o-one"), "{asked:?}");
        assert_eq!(asked[0], asked[1]);
        assert!(!third, "asked a third time");
    }
}
