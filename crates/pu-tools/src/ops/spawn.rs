//! Start an agent: decide where it goes, then launch it there.

use std::path::Path;
use std::time::Duration;

use pu_core::protocol::{InventoryKind, ProjectGitIdentity, Request, Response};
use pu_core::types::AgentMode;

use crate::error::IN_DOUBT;
use crate::here::{worktree_at, worktree_start};
use crate::machines::{ensure_registered, inventory};
use crate::{Daemon, Error, Here, Notes, Route, client};

/// Which copy of a branch a new worktree starts from: `--fetch` and
/// `--allow-local-base` (plan §9 C6), and `--no-publish` (MESH-MIRROR).
#[derive(Debug, Clone, Copy, Default)]
pub struct FetchBase {
    pub fetch: bool,
    pub allow_local_base: bool,
    /// Don't put an unpushed base commit into the hub's mirror.
    pub no_publish: bool,
}

/// Where a caller wants its agent.
#[derive(Debug, Clone, Default)]
pub struct Place {
    /// On another machine, use that machine's checkout of the caller's own
    /// project. Without it, the caller named the project's root there.
    pub at: bool,
    /// The machine's Home workspace, which is no project.
    pub home: bool,
    pub base: Option<String>,
    /// In the main checkout.
    pub root: bool,
    /// In this worktree, which exists already.
    pub worktree: Option<String>,
    /// In a new worktree under this one.
    pub parent_worktree: Option<String>,
    /// In a new worktree under none, even from inside one.
    pub top_level: bool,
    pub fetch: FetchBase,
}

/// Where the agent will go.
#[derive(Debug, Clone)]
pub struct Placed {
    place: Place,
    /// The project the caller works on: on this machine with [`Place::at`],
    /// else on the machine it starts on.
    pub asked: String,
    /// The project on the machine it starts on.
    pub project: String,
    pub base: Option<String>,
    /// The exact commit a new worktree starts at.
    pub commit: Option<String>,
    parent_worktree: Option<String>,
}

impl Placed {
    /// Whether it makes a new worktree that is under no other, the only kind
    /// a daemon starts at an exact commit.
    pub fn is_new_top_level(&self) -> bool {
        !self.place.root
            && !self.place.home
            && self.place.worktree.is_none()
            && self.parent_worktree.is_none()
    }
}

/// What to start.
#[derive(Debug, Clone, Default)]
pub struct Agent {
    pub prompt: String,
    /// Empty starts the project's `defaultAgent`, which for another machine
    /// is only readable there.
    pub agent: String,
    pub name: Option<String>,
    pub command: Option<String>,
    pub no_auto: bool,
    pub extra_args: Vec<String>,
    pub plan_mode: bool,
    pub trigger: Option<String>,
    pub mode: Option<AgentMode>,
    /// Names this start, so that a repeat gets the first one's answer and
    /// never a second agent.
    pub op_id: Option<String>,
    /// What it may do, by a role's name.
    pub role: Option<String>,
}

/// Receives each [`Response::CloneProgress`] while a project is cloned.
pub type Cloning<'a> = &'a (dyn Fn(&Response) + Send + Sync);

/// Decide where an agent goes. On another machine this may clone the project
/// there; nothing else is started or changed.
pub async fn place(
    route: &Route,
    here: &Here,
    place: Place,
    notes: Notes<'_>,
    cloning: Cloning<'_>,
) -> Result<Placed, Error> {
    let remote = route.is_remote();
    if remote && !place.at && here.named.is_none() {
        return Err(Error::Other(format!(
            "name the project by its path on {}",
            route.there()
        )));
    }
    let new_worktree = !place.root && place.worktree.is_none() && place.parent_worktree.is_none();
    let from_folder = new_worktree && !place.home && !place.top_level && place.base.is_none();
    // A fetched base starts a top-level worktree: never nest under the
    // worktree the caller is in.
    let infer_parent =
        from_folder && !place.fetch.fetch && !place.fetch.allow_local_base && !remote;
    let start_from_here = from_folder && place.at;
    let stands = here.clone();
    let (asked, inferred_parent, start_here) = tokio::task::spawn_blocking(move || {
        let root = stands.project()?;
        let parent = if infer_parent {
            worktree_at(Path::new(&root), &stands.cwd)?
        } else {
            None
        };
        // In a worktree, it means that worktree's code, there as here.
        let start = if start_from_here {
            worktree_start(&root, &stands.cwd)?
        } else {
            None
        };
        Ok::<_, Error>((root, parent, start))
    })
    .await
    .map_err(std::io::Error::other)??;
    let base = match start_here {
        Some((start, uncommitted)) => {
            if uncommitted {
                notes(
                    "this worktree has uncommitted changes, which stay here: the other machine \
                     starts from your last commit",
                );
            }
            Some(start)
        }
        None => place.base.clone(),
    };
    if here.is_only_a_folder() && !remote {
        ensure_registered(&route.daemon(), &asked).await?;
    }
    let start = if !remote || place.home {
        Start {
            root: asked.clone(),
            base,
            commit: None,
        }
    } else if place.at {
        // Its checkout of this project, and for a new worktree the exact
        // commit to start from (MESH-BRIDGE).
        start_at_checkout(
            route,
            &asked,
            base,
            new_worktree,
            place.fetch,
            notes,
            cloning,
        )
        .await?
    } else if new_worktree {
        refuse_fetch_flags(place.fetch)?;
        let (base, commit) = remote_start(route, &asked, base).await?;
        Start {
            root: asked.clone(),
            base,
            commit: Some(commit),
        }
    } else {
        Start {
            root: asked.clone(),
            base,
            commit: None,
        }
    };
    Ok(Placed {
        parent_worktree: place.parent_worktree.clone().or(inferred_parent),
        place,
        asked,
        project: start.root,
        base: start.base,
        commit: start.commit,
    })
}

/// Pin a new top-level worktree on this machine to the commit its base is at
/// now. A repeat of the start then matches it, even when the branch has moved
/// since.
pub async fn pin(route: &Route, placed: &mut Placed) -> Result<(), Error> {
    let fetches = placed.place.fetch.fetch;
    if route.is_remote() || !placed.is_new_top_level() || fetches || placed.commit.is_some() {
        return Ok(());
    }
    let base = placed.base.as_deref().unwrap_or("HEAD");
    placed.commit = Some(local_commit(&placed.project, base).await?);
    Ok(())
}

/// The answer to a launch, a refusal included.
pub struct Launched {
    pub answer: Result<Response, Error>,
    op_id: Option<String>,
    /// The agent may have started, but no answer says so.
    unsettled: bool,
}

impl Launched {
    /// The operation ID to repeat with, when the agent may have started but
    /// no answer says so.
    pub fn unsettled(&self) -> Option<&str> {
        self.op_id.as_deref().filter(|_| self.unsettled)
    }
}

/// Start `agent` where it was `placed`. One with an operation ID is asked
/// about again until its answer is known, and starts once.
pub async fn launch(route: &Route, placed: &Placed, agent: Agent) -> Launched {
    let op_id = agent.op_id.clone();
    let request = request(placed, agent);
    let daemon = route.daemon();
    let (answer, unsettled) = match &op_id {
        Some(_) => send_once(&daemon, &request).await,
        None => (daemon.send(&request).await, false),
    };
    let nested = matches!(&request, Request::NestedWorktree { .. });
    let answer = answer.map(|answer| match answer {
        Response::Error { code, .. } if nested && code == "PARSE_ERROR" => Response::Error {
            code: "NOT_SUPPORTED".into(),
            message: "Update the owning daemon to create nested worktrees.".into(),
            detail: None,
        },
        answer => answer,
    });
    Launched {
        answer,
        op_id,
        unsettled,
    }
}

fn request(placed: &Placed, agent: Agent) -> Request {
    let place = &placed.place;
    let spawn = Request::Spawn {
        prefer_chat: Default::default(),
        mode: agent.mode,
        project_root: if place.home {
            String::new()
        } else {
            placed.project.clone()
        },
        prompt: agent.prompt,
        agent: agent.agent,
        name: agent.name,
        base: placed.base.clone(),
        root: place.root,
        worktree: place.worktree.clone(),
        command: agent.command,
        no_auto: agent.no_auto,
        extra_args: agent.extra_args,
        plan_mode: agent.plan_mode,
        trigger: agent.trigger,
        placement: None,
        // Rev 2.1: the local base overrides fetching.
        fetch_base: place.fetch.fetch && !place.fetch.allow_local_base,
        allow_local_base: place.fetch.allow_local_base,
        base_commit: placed.commit.clone(),
        op_id: agent.op_id,
        role: agent.role,
    };
    if place.home {
        return Request::SpawnMachineHome {
            scope: placed.project.clone(),
            request_id: pu_core::id::session_id(),
            launch: Box::new(spawn),
        };
    }
    match &placed.parent_worktree {
        Some(parent) => Request::NestedWorktree {
            project_root: placed.project.clone(),
            parent_worktree_id: parent.clone(),
            request: Box::new(spawn),
        },
        None => spawn,
    }
}

/// Where a start goes on its machine.
struct Start {
    root: String,
    base: Option<String>,
    commit: Option<String>,
}

/// The Git identity of the project at `root`.
async fn identity(daemon: &Daemon, root: &str) -> Result<ProjectGitIdentity, Error> {
    let report = inventory(daemon, Some(root.to_owned()), InventoryKind::Projects, None).await?;
    let project = report.projects.into_iter().next();
    Ok(project.map(|project| project.identity).unwrap_or_default())
}

/// Find the mesh machine's checkout of the project at `local_root` (by its
/// project ID, C1), cloning it there when it has none, and for a new worktree
/// resolve `base` here to the exact commit it starts at.
async fn start_at_checkout(
    route: &Route,
    local_root: &str,
    base: Option<String>,
    new_worktree: bool,
    fetch_base: FetchBase,
    notes: Notes<'_>,
    cloning: Cloning<'_>,
) -> Result<Start, Error> {
    let here = Daemon::new(route.socket(), None);
    let identity = identity(&here, local_root).await?;
    let name = route.there();
    let (Some(project_id), Some(url)) = (identity.project_id.clone(), identity.remote_url.clone())
    else {
        return Err(Error::Refused {
            code: NOT_PUBLISHED,
            message: "this project has no git remote, so it is only on this machine".into(),
            command_hint: ": publish it first (`pu projects publish <url> --push`)",
        });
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
    let found: Vec<(String, bool)> =
        inventory(&route.daemon(), None, InventoryKind::Projects, None)
            .await?
            .projects
            .into_iter()
            .filter(|p| p.identity.project_id.as_deref() == Some(project_id.as_str()))
            .map(|p| (p.project_root, p.tcc_protected))
            .collect();
    if found.len() > 1 {
        let checkouts: Vec<&str> = found.iter().map(|(root, _)| root.as_str()).collect();
        notes(&format!(
            "{name} has this project at {}; using {}",
            checkouts.join(", "),
            checkouts[0]
        ));
    }
    let root = match found.into_iter().next() {
        Some((root, tcc_protected)) => {
            // That machine says whether macOS guards the folder (it knows its OS).
            if tcc_protected {
                notes(&format!(
                    "{name} keeps this project in {root}, a folder macOS guards: an agent started \
                     remotely there may be refused access until {name}'s daemon is allowed it \
                     (System Settings > Privacy & Security > Files and Folders, or Full Disk Access)"
                ));
            }
            root
        }
        None => clone_there(route, url, notes, cloning).await?,
    };
    let Some((base, rev, commit)) = start else {
        return Ok(Start {
            root,
            base,
            commit: None,
        });
    };
    notes(&format!(
        "starting at {name} from {rev} at {} (this machine's commit; {name} fetches it if it lacks it)",
        &commit[..commit.len().min(12)]
    ));
    // A commit this machine doesn't have (a `--base <sha>` from
    // elsewhere) is not this machine's to publish; `--no-publish` keeps
    // it on this machine.
    if !fetch_base.no_publish && on_a_remote_branch(local_root, &commit).await == Some(false) {
        publish_to_mirror(route.socket(), local_root, &commit, notes).await;
    }
    Ok(Start {
        root,
        base,
        commit: Some(commit),
    })
}

/// Clone the project on the machine `route` leads to, with that machine's own
/// git sign-in and in the folder it suggests, and answer its root there. A
/// clone that fails is undone by its daemon, so nothing is left to clean up.
async fn clone_there(
    route: &Route,
    url: String,
    notes: Notes<'_>,
    cloning: Cloning<'_>,
) -> Result<String, Error> {
    let name = route.there();
    notes(&format!(
        "{name} doesn't have this project yet: cloning {url} there"
    ));
    let answer = clone_project(&route.daemon(), url, None, cloning).await?;
    match client::accepted(answer) {
        Ok(Response::CloneProjectResult { project_root, .. }) => {
            notes(&format!("cloned to {project_root} on {name}"));
            Ok(project_root)
        }
        Ok(other) => Err(super::agent::unexpected("clone_project", &other)),
        Err(Error::DaemonError {
            code,
            message,
            detail,
        }) => Err(Error::DaemonError {
            code,
            message: format!("could not clone this project on {name}: {message}"),
            detail,
        }),
        Err(error) => Err(error),
    }
}

/// Clone `remote` on `daemon`'s machine, in `dest_dir` or the folder it
/// suggests, and answer what it did, a refusal included. Closing the
/// connection cancels it.
pub async fn clone_project(
    daemon: &Daemon,
    remote: String,
    dest_dir: Option<String>,
    on_progress: impl FnMut(&Response),
) -> Result<Response, Error> {
    let dest_dir = match dest_dir {
        Some(dir) => dir,
        None => {
            let suggest = Request::SuggestCloneDir {
                remote_url: remote.clone(),
            };
            match daemon.send(&suggest).await? {
                Response::SuggestedCloneDir { path } => path,
                refused @ Response::Error { .. } => return Ok(refused),
                other => return Err(super::agent::unexpected("suggest_clone_dir", &other)),
            }
        }
    };
    let request = Request::CloneProject {
        request_id: pu_core::id::session_id(),
        remote_url: remote,
        dest_dir,
    };
    let is_progress = |response: &Response| matches!(response, Response::CloneProgress { .. });
    daemon.stream(&request, is_progress, on_progress).await
}

/// A worktree on another machine starts at an exact commit, so the flags
/// that choose between a fetched and a local branch tip don't apply (R2).
fn refuse_fetch_flags(fetch_base: FetchBase) -> Result<(), Error> {
    if !fetch_base.fetch && !fetch_base.allow_local_base {
        return Ok(());
    }
    Err(Error::Other(
        "a worktree on another machine starts at an exact commit: drop --fetch and \
         --allow-local-base"
            .into(),
    ))
}

/// Where a new worktree starts in the project at `root` on the routed
/// machine: the base to record and the exact commit (R2). That is `base`,
/// which must be a full commit ID since its branches can't be read from
/// here, else the commit that machine's checkout is at now.
pub async fn remote_start(
    route: &Route,
    root: &str,
    base: Option<String>,
) -> Result<(Option<String>, String), Error> {
    let name = route.there();
    match base {
        Some(sha) if is_full_commit(&sha) => return Ok((None, sha)),
        Some(base) => {
            return Err(Error::Refused {
                code: COMMIT_NEEDED,
                message: format!(
                    "{base} can't be the base: this machine can't read {name}'s branches, so the \
                     base must be a full commit ID"
                ),
                command_hint: ". Without --base, the worktree starts where the checkout there is",
            });
        }
        None => {}
    }
    let identity = identity(&route.daemon(), root).await?;
    match identity.head {
        Some(head) => Ok((identity.current_branch, head)),
        None => Err(Error::Refused {
            code: COMMIT_NEEDED,
            message: format!("{name} reports no commit for {root}, so the start needs one"),
            command_hint: ": --base <full commit ID>",
        }),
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
        .stdin(std::process::Stdio::null())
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
async fn publish_to_mirror(socket: &Path, root: &str, commit: &str, notes: Notes<'_>) {
    let short = &commit[..commit.len().min(12)];
    let request = Request::MirrorPublish {
        project_root: root.to_owned(),
        commit: commit.to_owned(),
    };
    match client::send_local_request(socket, &request).await {
        Ok(Response::Ok) => notes(&format!(
            "{short} is on no remote branch: put it in the hub's mirror"
        )),
        Ok(Response::Error { code, .. }) if code == pu_core::protocol::MIRROR_UNAVAILABLE => {}
        Ok(Response::Error { message, .. }) => notes(&format!(
            "{short} is on no remote branch and the hub's mirror refused it: {message}"
        )),
        Ok(_) => {}
        Err(error) => notes(&format!(
            "{short} could not be put in the hub's mirror: {error}"
        )),
    }
}

/// The full commit `rev` names in the repository at `root`: a branch, tag or
/// commit there, else a branch that is only on origin.
async fn local_commit(root: &str, rev: &str) -> Result<String, Error> {
    let on_origin = format!("refs/remotes/origin/{rev}");
    for rev in [rev, &on_origin] {
        let output = tokio::process::Command::from(pu_core::git_env::git())
            .arg("-C")
            .arg(root)
            .args(["rev-parse", "--verify", "--quiet", "--end-of-options"])
            .arg(format!("{rev}^{{commit}}"))
            // Else it would share the pipe a harness talks to this program on.
            .stdin(std::process::Stdio::null())
            .output()
            .await?;
        let commit = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if output.status.success() && !commit.is_empty() {
            return Ok(commit);
        }
    }
    Err(Error::Refused {
        code: BASE_NOT_FOUND,
        message: format!("{rev} names no commit in {root}"),
        command_hint: "",
    })
}

/// A new worktree's base is no branch or commit of the repository.
pub const BASE_NOT_FOUND: &str = "BASE_NOT_FOUND";
/// Only a full commit ID can be the base there.
pub const COMMIT_NEEDED: &str = "COMMIT_NEEDED";
/// The project is on this machine alone.
pub const NOT_PUBLISHED: &str = "NOT_PUBLISHED";

/// How long a repeat waits for a launch the target is still carrying out.
const SETTLE_WITHIN: Duration = Duration::from_secs(10 * 60);

/// Whether `sent` leaves it unknown if the launch started: the connection
/// failed, timed out or closed before the answer.
fn in_doubt(sent: &Result<Response, Error>) -> bool {
    match sent {
        Ok(Response::Error { code, .. }) => IN_DOUBT.contains(&code.as_str()),
        Ok(_) => false,
        Err(Error::Io(_) | Error::RequestTimeout(_) | Error::Json(_)) => true,
        Err(_) => false,
    }
}

fn in_progress(sent: &Result<Response, Error>) -> bool {
    matches!(sent, Ok(Response::Error { code, .. }) if code == pu_core::protocol::OP_IN_PROGRESS)
}

/// Send a launch that carries an operation ID. When the connection fails,
/// ask once more with the same ID; while the target is still carrying the
/// launch out, ask again (backing off, up to [`SETTLE_WITHIN`]) until it
/// answers. A repeat is answered from the target's receipt, so this never
/// launches twice. The answer may still be unknown: see
/// [`Launched::unsettled`].
async fn send_once(daemon: &Daemon, request: &Request) -> (Result<Response, Error>, bool) {
    let started = std::time::Instant::now();
    let mut answer = daemon.send(request).await;
    let (mut doubted, mut wait) = (false, Duration::from_secs(1));
    loop {
        let again = if in_progress(&answer) && started.elapsed() < SETTLE_WITHIN {
            true
        } else if in_doubt(&answer) && !doubted {
            doubted = true;
            true
        } else {
            false
        };
        if !again {
            break;
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(Duration::from_secs(15));
        answer = daemon.send(request).await;
    }
    // A daemon that is gone by the second time, or too busy to read it, says
    // nothing about the first.
    let silent = matches!(&answer, Err(Error::DaemonNotRunning))
        || matches!(&answer, Ok(Response::Error { code, .. }) if code == "BUSY");
    let unsettled = (doubted && silent) || in_doubt(&answer) || in_progress(&answer);
    (answer, unsettled)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

    /// The one repeat after a lost answer names the same launch, which the
    /// target then answers from its receipt instead of starting another. When
    /// it doesn't, the first may still have started.
    #[tokio::test]
    async fn given_a_lost_answer_should_ask_once_more_for_the_same_launch() {
        for second in ["ANSWER_LOST", "BUSY"] {
            lost_then(second).await;
        }
    }

    async fn lost_then(second: &'static str) {
        let temp = tempfile::tempdir().unwrap();
        let socket = temp.path().join("daemon.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(async move {
            let mut asked = Vec::new();
            for code in ["ANSWER_LOST", second] {
                let (client, _) = listener.accept().await.unwrap();
                let (read, mut write) = client.into_split();
                let mut line = String::new();
                BufReader::new(read).read_line(&mut line).await.unwrap();
                asked.push(line);
                write
                    .write_all(
                        format!("{{\"type\":\"error\",\"code\":\"{code}\",\"message\":\"\"}}\n")
                            .as_bytes(),
                    )
                    .await
                    .unwrap();
            }
            // A third would wait here.
            let third = listener.accept();
            let third = tokio::time::timeout(Duration::from_secs(3), third).await;
            (asked, third.is_ok())
        });
        let request: Request = serde_json::from_value(serde_json::json!({
            "type": "spawn", "project_root": "/repo", "prompt": "go", "op_id": "o-one",
        }))
        .unwrap();

        let (answer, unsettled) = send_once(&Daemon::new(&socket, None), &request).await;

        assert!(matches!(answer, Ok(Response::Error { code, .. }) if code == second));
        assert!(unsettled, "{second}");
        let (asked, third) = server.await.unwrap();
        assert!(asked[0].contains("o-one"), "{asked:?}");
        assert_eq!(asked[0], asked[1]);
        assert!(!third, "asked a third time");
    }
}
