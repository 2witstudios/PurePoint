//! `project_change`: which repositories PurePoint works in.

use pu_core::protocol::{Request, Response};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::json;

use super::{Failure, Outcome, PATIENCE, Session};
use crate::ops::agent::unexpected;
use crate::ops::{project, spawn};
use crate::{Error, Route, route};

/// Change projects.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Change {
    action: Action,
    /// The project's full path. For `add` a folder that is there, for `clone`
    /// a new one. Default: for `clone` one PurePoint picks, for `publish` and
    /// `new_worktrees_on` your project.
    project: Option<String>,
    /// Name of the machine it is on. Default: the one you are on.
    machine: Option<String>,
    /// For `clone` and `publish`: address of the Git repository, which
    /// has to exist.
    remote: Option<String>,
    /// For `publish`: also push the current branch.
    #[serde(default)]
    push: bool,
    /// For `publish`: what Git calls it. Default: origin.
    remote_name: Option<String>,
    /// For `remove`: suspend its running agents. Without it, a project with
    /// running agents isn't removed.
    #[serde(default)]
    suspend_agents: bool,
    /// For `new_worktrees_on`: a machine's name, or `local`.
    location: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Have PurePoint work in the folder of a Git repository.
    Add,
    Clone,
    /// Give a project that is only on this machine a Git host.
    Publish,
    /// Take it off the list. Its files, agents and worktrees stay, and `add`
    /// brings it back.
    Remove,
    /// Choose the machine that new worktrees go to by default.
    NewWorktreesOn,
}

fn missing(field: &str) -> Failure {
    Failure::new(
        "INVALID_ARGUMENT",
        format!("this action takes `{field}`"),
        "Add it and call again.",
    )
}

/// Absolute on Unix (`/…`) or on Windows (`C:\…`, `C:/…`, `\\server\share`):
/// the machine it is on judges the rest.
fn is_absolute(path: &str) -> bool {
    let bytes = path.as_bytes();
    let drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    path.starts_with('/') || drive || path.starts_with(r"\\")
}

pub async fn change(session: Session, args: Change) -> Outcome {
    if let Some(path) = args.project.as_ref().filter(|path| !is_absolute(path)) {
        return Err(Failure::new(
            "INVALID_ARGUMENT",
            format!("{path} is not a full path"),
            "Give the whole path, from the root of the disk.",
        ));
    }
    let socket = &session.shared.socket;
    let route = match &args.machine {
        Some(name) => Route::new(socket, route::resolve(socket, name).await?),
        None => Route::here(socket),
    };
    let request = match args.action {
        Action::Clone => {
            let remote = args.remote.ok_or_else(|| missing("remote"))?;
            return clone(route, remote, args.project).await;
        }
        Action::NewWorktreesOn => {
            if route.is_remote() {
                return Err(Failure::new(
                    "INVALID_ARGUMENT",
                    "`machine` says where the project is, not where its worktrees go",
                    "Leave it out, and give `location`.",
                ));
            }
            let location = args.location.ok_or_else(|| missing("location"))?;
            let root = match args.project {
                Some(root) => root,
                None => session.project().await?,
            };
            project::set_location(socket, &root, &location).await?;
            let report = project::locations(socket, &root).await?;
            let names = report.locations.iter().filter(|one| one.can_spawn);
            return Ok(json!({
                "project": root,
                "new_worktrees_on": report.locations.iter()
                    .find(|one| one.key == report.default_location)
                    .map_or(&report.default_location, |one| &one.name),
                "can_be": names.map(|one| &one.name).collect::<Vec<_>>(),
            }));
        }
        Action::Add => Request::ReopenProject {
            project_root: args.project.ok_or_else(|| missing("project"))?,
        },
        Action::Remove => {
            let project_root = args.project.ok_or_else(|| missing("project"))?;
            let own = session.agent().is_some() && !route.is_remote();
            if own
                && session
                    .project()
                    .await
                    .is_ok_and(|own| pu_core::canon::same_path(own, &project_root))
            {
                return Err(Failure::new(
                    "INVALID_ARGUMENT",
                    "you work in that project yourself",
                    "Ask the person to remove it in PurePoint, if they want that.",
                ));
            }
            Request::RemoveProject {
                project_root,
                suspend_agents: args.suspend_agents,
            }
        }
        Action::Publish => {
            let remote_url = args.remote.ok_or_else(|| missing("remote"))?;
            let project_root = match args.project {
                Some(root) => root,
                None => session.place(args.machine.as_deref()).await?.project,
            };
            Request::PublishProject {
                project_root,
                remote_url,
                remote_name: args.remote_name,
                push: args.push,
            }
        }
    };
    let added = match &request {
        Request::ReopenProject { project_root } => Some(project_root.clone()),
        _ => None,
    };
    match route.daemon().ask(&request).await? {
        Response::InitResult { created } => Ok(json!({
            "project": added,
            "state": if created { "added" } else { "already_there" },
        })),
        Response::ProjectRemoved { removed: false, .. } => Err(Failure::new(
            "NOT_FOUND",
            "PurePoint has no project there",
            "project_list shows the projects.",
        )),
        Response::ProjectRemoved {
            project_root,
            suspended,
            killed,
            ..
        } => {
            let mut value = json!({"project": project_root, "state": "removed"});
            for (name, agents) in [("suspended", suspended), ("ended", killed)] {
                if !agents.is_empty() {
                    let agents = agents.iter().map(|id| route.label(id));
                    value[name] = agents.collect();
                }
            }
            Ok(value)
        }
        Response::PublishProjectResult {
            project_root,
            identity,
            pushed_branch,
        } => {
            let mut value = json!({
                "project": project_root,
                "state": "published",
                "remote": identity.remote_url,
            });
            if let Some(branch) = pushed_branch {
                value["pushed"] = json!(branch);
            }
            Ok(value)
        }
        other => Err(unexpected("changing a project", &other).into()),
    }
}

/// A large one takes longer than a call may, and goes on without it.
async fn clone(route: Route, remote: String, dest_dir: Option<String>) -> Outcome {
    let daemon = route.daemon();
    let cloning = crate::client::same_call(async move {
        spawn::clone_project(&daemon, remote, dest_dir, |_| {}).await
    });
    match tokio::time::timeout(PATIENCE, tokio::spawn(cloning)).await {
        Ok(Ok(answer)) => match crate::client::accepted(answer?)? {
            Response::CloneProjectResult { project_root, .. } => {
                Ok(json!({"project": project_root, "state": "cloned"}))
            }
            other => Err(unexpected("cloning", &other).into()),
        },
        Ok(Err(error)) => Err(Error::Other(error.to_string()).into()),
        Err(_) => Ok(json!({
            "state": "cloning",
            "next": "It goes on without this call. project_list shows the project once it is there.",
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::is_absolute;

    #[test]
    fn given_a_path_should_take_one_that_is_whole_on_any_machine() {
        for path in [
            "/home/x/dev",
            r"C:\Users\x",
            "C:/Users/x",
            r"\\server\share",
        ] {
            assert!(is_absolute(path), "{path}");
        }
        for path in ["dev/y", r"Dev\y", "C:Dev", "~/dev", ""] {
            assert!(!is_absolute(path), "{path}");
        }
    }
}
