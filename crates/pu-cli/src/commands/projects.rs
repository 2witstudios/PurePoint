use std::path::Path;

use pu_core::protocol::{InventoryKind, Request, Response};

use crate::error::CliError;
use crate::{ProjectsAction, client, daemon_ctrl, output};
use pu_tools::ops::spawn::clone_project as clone_on;

pub async fn run(socket: &Path, action: ProjectsAction) -> Result<(), CliError> {
    match action {
        ProjectsAction::List { timeout, json } => {
            crate::commands::inventory::run(socket, InventoryKind::Projects, None, timeout, json)
                .await
        }
        ProjectsAction::Add { path, json } => {
            let root = resolve(path, RootDefault::Init)?;
            if !crate::address::is_remote() {
                // Locally, adding is `pu init`: it also writes the agent context file.
                return crate::commands::init::run_at(socket, root, json).await;
            }
            send(socket, Request::ReopenProject { project_root: root }, json).await
        }
        ProjectsAction::Publish {
            remote,
            push,
            remote_name,
            json,
        } => {
            let project_root = resolve(None, RootDefault::Init)?;
            daemon_ctrl::ensure_daemon(socket).await?;
            daemon_ctrl::ensure_protocol(
                socket,
                daemon_ctrl::PROJECT_PLACEMENT_PROTOCOL,
                "publishing a project",
            )
            .await?;
            send(
                socket,
                Request::PublishProject {
                    project_root,
                    remote_url: remote,
                    remote_name,
                    push,
                },
                json,
            )
            .await
        }
        ProjectsAction::Clone { remote, dir, json } => clone(socket, remote, dir, json).await,
        ProjectsAction::Location { location, json } => {
            let project_root = resolve(None, RootDefault::Explicit)?;
            daemon_ctrl::ensure_daemon(socket).await?;
            if let Some(location) = location {
                pu_tools::ops::project::set_location(socket, &project_root, &location).await?;
            }
            send(socket, Request::ProjectLocations { project_root }, json).await
        }
        ProjectsAction::Remove {
            path,
            suspend_agents,
            json,
        } => {
            let project_root = resolve(path, RootDefault::Explicit)?;
            send(
                socket,
                Request::RemoveProject {
                    project_root,
                    suspend_agents,
                },
                json,
            )
            .await
        }
    }
}

/// `pu projects clone`: ask for the default folder when none is given, then
/// clone with progress on stderr; stdout gets the project ID (or the JSON
/// result).
async fn clone(
    socket: &Path,
    remote: String,
    dir: Option<String>,
    json: bool,
) -> Result<(), CliError> {
    let response = clone_project(socket, remote, dir, json).await?;
    let response = output::check_response(response, json)?;
    output::print_response(&response, json)
}

/// Clone `remote` on the machine this command talks to, and answer what its
/// daemon did, a refusal included. `quiet` leaves out the progress.
async fn clone_project(
    socket: &Path,
    remote: String,
    dir: Option<String>,
    quiet: bool,
) -> Result<Response, CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    daemon_ctrl::ensure_protocol(
        socket,
        daemon_ctrl::PROJECT_PLACEMENT_PROTOCOL,
        "cloning a project",
    )
    .await?;
    let dest_dir = dir
        .map(|dir| resolve(Some(dir), RootDefault::Explicit))
        .transpose()?;
    clone_on(&client::selected(socket), remote, dest_dir, |update| {
        if !quiet {
            let _ = output::print_response(update, false);
        }
    })
    .await
}

async fn send(socket: &Path, request: Request, json: bool) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    let response = client::send_request(socket, &request).await?;
    let response = output::check_response(response, json)?;
    output::print_response(&response, json)
}

/// Where a command without a path argument looks for its project.
enum RootDefault {
    /// As `pu init`: --project, then PU_PROJECT_ROOT (set for agents), then cwd.
    Init,
    /// --project, then cwd. Removal ignores an inherited PU_PROJECT_ROOT, so it
    /// never removes a project for every device that the caller did not name.
    Explicit,
}

/// A path argument wins over --project and the current directory. On another
/// machine the root must be absolute: a local relative path means nothing there.
fn resolve(path: Option<String>, default: RootDefault) -> Result<String, CliError> {
    let path = match (path, default) {
        (Some(path), _) => path,
        (None, RootDefault::Init) => crate::commands::project_root_string()?,
        (None, RootDefault::Explicit) => match crate::commands::explicit_project() {
            Some(root) => root,
            None => match crate::address::routed_member() {
                Some((_, machine)) => {
                    return Err(crate::commands::remote_project_required(machine));
                }
                None => crate::commands::cwd_string()?,
            },
        },
    };
    if crate::address::is_remote() {
        return remote_root(path);
    }
    Ok(std::path::absolute(&path)?.to_string_lossy().into_owned())
}

/// A root for another machine, which judges it: this machine's OS can't say
/// what is absolute there (`C:\Users\x` is relative to macOS, `/home/x` to
/// Windows). Only a path absolute on no OS is refused here.
fn remote_root(path: String) -> Result<String, CliError> {
    if absolute_on_some_os(&path) {
        return Ok(path);
    }
    Err(CliError::Other(format!(
        "{path} must be an absolute path on the machine"
    )))
}

/// Absolute on Unix (`/…`) or on Windows (`C:\…`, `C:/…`, `\\server\share`).
fn absolute_on_some_os(path: &str) -> bool {
    let bytes = path.as_bytes();
    let unix = bytes.first() == Some(&b'/');
    let drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    let unc = path.starts_with(r"\\");
    unix || drive || unc
}

/// `pu projects location`: one line per location, the default marked.
pub fn location_lines(report: &pu_core::protocol::ProjectLocationsReport) -> String {
    let mut text = String::new();
    if let Some(id) = &report.project_id {
        text.push_str(&format!("project {id}\n"));
    }
    for option in &report.locations {
        let mark = if option.key == report.default_location {
            "*"
        } else {
            " "
        };
        let place = if option.key == option.name {
            option.name.clone()
        } else {
            format!("{} ({})", option.name, option.key)
        };
        let checkout = option.checkout.as_deref().unwrap_or("no checkout");
        let spawn = if option.can_spawn {
            ""
        } else {
            ", no spawn grant"
        };
        text.push_str(&format!(
            "{mark} {place}  {}  {checkout}{spawn}\n",
            option.state
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::remote_root;

    /// The machine a path is sent to judges it: a Windows path from macOS or
    /// Linux, and a Unix path from Windows, both pass here, whatever this
    /// machine's own OS makes of them.
    #[test]
    fn given_a_path_absolute_on_another_os_should_send_it_to_that_machine() {
        for path in [
            r"C:\Users\x\Dev\y",
            "C:/Users/x/Dev/y",
            r"\\server\share\y",
            "/home/x/dev/y",
            "/Users/x/Dev/y",
        ] {
            assert_eq!(remote_root(path.into()).unwrap(), path);
        }
    }

    /// A path relative on every OS means nothing on another machine.
    #[test]
    fn given_a_path_relative_everywhere_should_refuse_it() {
        for path in ["dev/y", r"Dev\y", "C:Dev", "y", ""] {
            assert!(remote_root(path.into()).is_err(), "{path}");
        }
    }
}
