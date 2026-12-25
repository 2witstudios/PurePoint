//! Find the machine an agent or worktree ID is on, before the command runs,
//! so an ID works with no machine or folder.
//!
//! - This machine is asked first, and an ID it has is acted on here at once.
//! - A command that only reads runs on the first other machine that has it.
//! - One that acts waits for every machine: an ID on two is refused.
//! - Then the command runs on that one machine and nowhere else, whatever
//!   comes of it.

use std::path::Path;
use std::time::Duration;

use pu_core::protocol::{InventoryKind, Request, Response};
use pu_core::worktree_layout::same_dir;

use super::machine_view::registered_projects;
use super::machines::{self, Machine, Unanswered};
use crate::address::{self, IdKind, Target};
use crate::client::Daemon;
use crate::error::CliError;

/// How long the other machines have to say whether they have an ID.
const WAIT: Duration = Duration::from_secs(3);

/// The ID a command was given, and what it means to do with it.
pub struct Wanted<'a> {
    pub id: &'a str,
    pub kind: IdKind,
    /// It changes something, so it must not reach the wrong one of two.
    pub acts: bool,
    /// The command itself looks through every project for the worktree.
    pub any_project: bool,
}

/// Where an ID is.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Place {
    /// `None` for an agent in no project.
    root: Option<String>,
}

/// The project a lookup is narrowed to with `--project`: the root, and the
/// repository it is on this machine.
struct Narrowed {
    root: String,
    key: Option<String>,
}

/// Route this invocation to the machine that has `wanted`. Without one, or
/// when it's here, the command runs here and gives its own answer.
pub async fn locate(socket: &Path, wanted: &Wanted<'_>) -> Result<(), CliError> {
    let explicit = super::explicit_project();
    let named = address::is_remote() || address::names_this_machine();
    let mesh = !named && address::has_membership(socket);
    let needs_project =
        wanted.kind == IdKind::Worktree && explicit.is_none() && !wanted.any_project;
    // The command alone does as well: nothing else could have the ID.
    if !mesh && !needs_project {
        return Ok(());
    }
    crate::daemon_ctrl::ensure_daemon(socket).await?;

    let first = Daemon::selected(socket);
    // A root only another machine has.
    let foreign = explicit
        .as_deref()
        .is_some_and(|root| !Path::new(root).is_dir());
    let mut unsure = None;
    match find(&first, wanted, explicit.as_deref()).await {
        Ok(Some(place)) => {
            if !named {
                address::set_routed(Target::Local);
            }
            if needs_project && let Some(root) = place.root {
                super::set_project_override(root);
            }
            return Ok(());
        }
        // A machine that was named is the only one that counts.
        Ok(None) => {
            if let Some((_, name)) = address::routed_member() {
                return Err(CliError::DaemonError {
                    code: "WORKTREE_NOT_FOUND".into(),
                    message: format!("no worktree {} on {name}", wanted.id),
                    detail: None,
                });
            }
        }
        Err(error) if address::is_remote() => return Err(error),
        // It may be in a project this machine can't read. The others may
        // still have it; if not, the command reports what is wrong here.
        Err(error) if is_unsure(&error) => unsure = Some(error),
        Err(_) if mesh && foreign => {}
        Err(_) => return Ok(()),
    }
    if !mesh {
        return Ok(());
    }

    let others = machines::everywhere(socket).await?.machines.split_off(1);
    let narrowed = match explicit {
        None => None,
        Some(root) => Some(Narrowed {
            key: registered_projects(&first)
                .await?
                .into_iter()
                .find(|project| same_dir(&project.root, &root))
                .and_then(|project| project.remote_key),
            root,
        }),
    };
    let (found, unanswered) = search(&others, wanted, narrowed.as_ref()).await;
    let Some((machine, place)) = choose(wanted, found, &unanswered)? else {
        address::set_routed(Target::Local);
        return Ok(());
    };
    if let Some(error) = unsure.filter(|_| wanted.acts) {
        eprintln!(
            "note: {} is on {}; this machine may have it too: {error}",
            wanted.id, machine.name
        );
    }
    if (needs_project || narrowed.is_some())
        && let Some(root) = place.root
    {
        super::set_project_override(root);
    }
    crate::route_to(Target::Mesh {
        member_id: machine.member_id.unwrap_or_default(),
        name: machine.name,
    });
    Ok(())
}

/// Ask every machine for the ID. A read stops at the first that has it.
async fn search(
    others: &[Machine],
    wanted: &Wanted<'_>,
    narrowed: Option<&Narrowed>,
) -> (Vec<(Machine, Place)>, Vec<Unanswered>) {
    let mut asked = machines::ask_each(others, WAIT, |machine| {
        let wanted = (wanted.id.to_owned(), wanted.kind);
        let narrowed = narrowed.map(|n| (n.root.clone(), n.key.clone()));
        async move {
            // Also when it is the only other one.
            let daemon = machine.within(WAIT).daemon;
            let wanted = Wanted {
                id: &wanted.0,
                kind: wanted.1,
                acts: false,
                any_project: false,
            };
            let place = find(&daemon, &wanted, None).await?;
            let (Some(place), Some((root, key))) = (&place, narrowed) else {
                return Ok(place);
            };
            // `--project` names a repository: this machine's root for it, or
            // the root it has there.
            let theirs = place.root.as_deref();
            let same = theirs == Some(root.as_str())
                || (key.is_some()
                    && registered_projects(&daemon)
                        .await?
                        .iter()
                        .any(|p| Some(p.root.as_str()) == theirs && p.remote_key == key));
            Ok(same.then(|| place.clone()))
        }
    });
    let mut answers: Vec<Option<Result<Option<Place>, CliError>>> =
        others.iter().map(|_| None).collect();
    while let Some(done) = asked.join_next().await {
        let Ok((index, answer)) = done else { continue };
        let first = !wanted.acts && matches!(answer, Ok(Some(_)));
        answers[index] = Some(answer);
        if first {
            // The rest are hung up on when `asked` is dropped.
            let place = answers.swap_remove(index).and_then(Result::ok).flatten();
            return (
                place
                    .map(|place| (others[index].clone(), place))
                    .into_iter()
                    .collect(),
                Vec::new(),
            );
        }
    }
    let (mut found, mut unanswered) = (Vec::new(), Vec::new());
    for (machine, answer) in others.iter().zip(answers) {
        match answer.unwrap_or_else(|| Err(CliError::Other("the call failed".into()))) {
            Ok(Some(place)) => found.push((machine.clone(), place)),
            Ok(None) => {}
            Err(error) => unanswered.push(Unanswered::new(machine.clone(), &error)),
        }
    }
    (found, unanswered)
}

/// The one place to run; `None` when every machine said it has no such ID.
fn choose(
    wanted: &Wanted<'_>,
    found: Vec<(Machine, Place)>,
    unanswered: &[Unanswered],
) -> Result<Option<(Machine, Place)>, CliError> {
    if wanted.acts && found.len() > 1 {
        return Err(ambiguous(wanted.id, &found));
    }
    let Some((machine, place)) = found.into_iter().next() else {
        return if unanswered.is_empty() {
            Ok(None)
        } else {
            Err(not_sure(wanted.id, unanswered))
        };
    };
    for silent in unanswered.iter().filter(|_| wanted.acts) {
        eprintln!(
            "note: {} is on {}; not checked: {}",
            wanted.id,
            machine.name,
            silent.line()
        );
    }
    Ok(Some((machine, place)))
}

/// Where `wanted` is on one machine; `None` when it doesn't have it.
async fn find(
    daemon: &Daemon,
    wanted: &Wanted<'_>,
    project_root: Option<&str>,
) -> Result<Option<Place>, CliError> {
    let project_root = project_root.map(str::to_owned);
    if wanted.kind == IdKind::Worktree {
        let report =
            machines::inventory(daemon, project_root, InventoryKind::Worktrees, None).await?;
        let worktree = report.worktrees.into_iter().find(|w| w.id == wanted.id);
        return match worktree {
            Some(worktree) => Ok(Some(Place {
                root: Some(worktree.project_root),
            })),
            None if report.complete => Ok(None),
            None => Err(CliError::DaemonError {
                code: INCOMPLETE.into(),
                message: "it couldn't read all its projects".into(),
                detail: None,
            }),
        };
    }
    let request = Request::ResolveAgent {
        agent_id: wanted.id.into(),
        project_root,
    };
    match daemon.ask(&request).await {
        Ok(Response::AgentResolved { project_root, .. }) => Ok(Some(Place { root: project_root })),
        Ok(other) => Err(CliError::Other(format!(
            "unexpected answer to an agent lookup: {other:?}"
        ))),
        Err(CliError::DaemonError { code, .. }) if code == "AGENT_NOT_FOUND" => Ok(None),
        // It has the ID, more than once: the command there says so.
        Err(CliError::DaemonError { code, .. })
            if code == "AMBIGUOUS_AGENT" || code == "AGENT_OWNERSHIP_CONFLICT" =>
        {
            Ok(Some(Place { root: None }))
        }
        Err(error) => Err(error),
    }
}

const INCOMPLETE: &str = "INVENTORY_INCOMPLETE";

fn is_unsure(error: &CliError) -> bool {
    matches!(error, CliError::DaemonError { code, .. } if code == INCOMPLETE)
}

fn ambiguous(id: &str, found: &[(Machine, Place)]) -> CliError {
    let mut message = format!(
        "{id} is on {} machines, so nothing was done. Name one of them:",
        found.len()
    );
    for (machine, place) in found {
        message.push_str(&format!("\n  {}:{id}", machine.name));
        if let Some(root) = &place.root {
            message.push_str(&format!("  in {root}"));
        }
    }
    CliError::DaemonError {
        code: "AMBIGUOUS_MACHINE".into(),
        message,
        detail: None,
    }
}

fn not_sure(id: &str, unanswered: &[Unanswered]) -> CliError {
    let mut message = format!("{id} is on no machine that answered. Not checked:");
    for machine in unanswered {
        message.push_str(&format!("\n  {}", machine.line()));
    }
    CliError::DaemonError {
        code: "MACHINES_UNANSWERED".into(),
        message,
        detail: None,
    }
}

#[cfg(test)]
#[path = "locate_tests.rs"]
mod tests;
