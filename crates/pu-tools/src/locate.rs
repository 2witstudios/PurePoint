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

use pu_core::mesh::machine_address::{IdKind, Target};

use crate::machines::{self, Machine, Reach, Unanswered, registered_projects};
use crate::{Daemon, Error, Notes, Route, route};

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

/// Where to run a call for an ID.
#[derive(Debug, Clone)]
pub struct Located {
    pub route: Route,
    /// Whether the ID was found there. When it wasn't, the call runs on this
    /// machine and gives its own answer.
    pub found: bool,
    /// The project to use there, when the ID says which.
    pub project: Option<String>,
}

/// How a call was told where to run.
pub struct Search<'a> {
    pub socket: &'a Path,
    /// The machine it named, if it did: then no other counts.
    pub reach: &'a Reach,
    /// The project it named.
    pub project: Option<&'a str>,
}

impl Search<'_> {
    fn mesh(&self) -> bool {
        matches!(self.reach, Reach::Every) && route::has_membership(self.socket)
    }

    fn needs_project(&self, wanted: &Wanted<'_>) -> bool {
        wanted.kind == IdKind::Worktree && self.project.is_none() && !wanted.any_project
    }

    /// Whether there is anything to look up. When not, the call alone does as
    /// well: nothing else could have the ID.
    pub fn needed(&self, wanted: &Wanted<'_>) -> bool {
        self.mesh() || self.needs_project(wanted)
    }
}

/// Find the machine that has `wanted`. This machine's daemon has to be
/// running when [`Search::needed`] says there is something to look up.
pub async fn locate(
    search_in: &Search<'_>,
    wanted: &Wanted<'_>,
    notes: Notes<'_>,
) -> Result<Located, Error> {
    let route = match search_in.reach {
        Reach::Every => Route::here(search_in.socket),
        Reach::One(route) => route.clone(),
    };
    let stay = |found: bool, project: Option<String>| {
        Ok(Located {
            route: route.clone(),
            found,
            project,
        })
    };
    if !search_in.needed(wanted) {
        return stay(false, None);
    }
    let (mesh, needs_project) = (search_in.mesh(), search_in.needs_project(wanted));

    let first = route.daemon();
    // A root only another machine has.
    let foreign = search_in
        .project
        .is_some_and(|root| !Path::new(root).is_dir());
    let mut unsure = None;
    match find(&first, wanted, search_in.project).await {
        Ok(Some(place)) => return stay(true, place.root.filter(|_| needs_project)),
        // A machine that was named is the only one that counts.
        Ok(None) => {
            if let Some((_, name)) = route.remote() {
                return Err(Error::DaemonError {
                    code: "WORKTREE_NOT_FOUND".into(),
                    message: format!("no worktree {} on {name}", wanted.id),
                    detail: None,
                });
            }
        }
        Err(error) if route.is_remote() => return Err(error),
        // It may be in a project this machine can't read. The others may
        // still have it; if not, the call reports what is wrong here.
        Err(error) if is_unsure(&error) => unsure = Some(error),
        Err(_) if mesh && foreign => {}
        Err(_) => return stay(false, None),
    }
    if !mesh {
        return stay(false, None);
    }

    let others = machines::everywhere(search_in.socket)
        .await?
        .machines
        .split_off(1);
    let narrowed = match search_in.project {
        None => None,
        Some(root) => Some(Narrowed {
            key: registered_projects(&first)
                .await?
                .into_iter()
                .find(|project| same_dir(&project.root, root))
                .and_then(|project| project.remote_key),
            root: root.to_owned(),
        }),
    };
    let (found, unanswered) = search(&others, wanted, narrowed.as_ref()).await;
    let Some((machine, place)) = choose(wanted, found, &unanswered, notes)? else {
        return stay(false, None);
    };
    if let Some(error) = unsure.filter(|_| wanted.acts) {
        notes(&format!(
            "note: {} is on {}; this machine may have it too: {error}",
            wanted.id, machine.name
        ));
    }
    let target = Target::Mesh {
        member_id: machine.member_id.unwrap_or_default(),
        name: machine.name,
    };
    Ok(Located {
        route: Route::new(search_in.socket, target),
        found: true,
        project: place.root.filter(|_| needs_project || narrowed.is_some()),
    })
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
    let mut answers: Vec<Option<Result<Option<Place>, Error>>> =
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
        match answer.unwrap_or_else(|| Err(Error::Other("the call failed".into()))) {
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
    notes: Notes<'_>,
) -> Result<Option<(Machine, Place)>, Error> {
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
        notes(&format!(
            "note: {} is on {}; not checked: {}",
            wanted.id,
            machine.name,
            silent.line()
        ));
    }
    Ok(Some((machine, place)))
}

/// Where `wanted` is on one machine; `None` when it doesn't have it.
async fn find(
    daemon: &Daemon,
    wanted: &Wanted<'_>,
    project_root: Option<&str>,
) -> Result<Option<Place>, Error> {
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
            None => Err(Error::DaemonError {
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
        Ok(other) => Err(Error::Other(format!(
            "unexpected answer to an agent lookup: {other:?}"
        ))),
        Err(Error::DaemonError { code, .. }) if code == "AGENT_NOT_FOUND" => Ok(None),
        // It has the ID, more than once: the command there says so.
        Err(Error::DaemonError { code, .. })
            if code == "AMBIGUOUS_AGENT" || code == "AGENT_OWNERSHIP_CONFLICT" =>
        {
            Ok(Some(Place { root: None }))
        }
        Err(error) => Err(error),
    }
}

const INCOMPLETE: &str = "INVENTORY_INCOMPLETE";

fn is_unsure(error: &Error) -> bool {
    matches!(error, Error::DaemonError { code, .. } if code == INCOMPLETE)
}

fn ambiguous(id: &str, found: &[(Machine, Place)]) -> Error {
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
    Error::DaemonError {
        code: "AMBIGUOUS_MACHINE".into(),
        message,
        detail: None,
    }
}

fn not_sure(id: &str, unanswered: &[Unanswered]) -> Error {
    let mut message = format!("{id} is on no machine that answered. Not checked:");
    for machine in unanswered {
        message.push_str(&format!("\n  {}", machine.line()));
    }
    Error::DaemonError {
        code: "MACHINES_UNANSWERED".into(),
        message,
        detail: None,
    }
}

#[cfg(test)]
#[path = "locate_tests.rs"]
mod tests;
