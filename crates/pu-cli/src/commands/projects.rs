use std::path::Path;

use pu_core::protocol::{InventoryKind, Request};

use crate::error::CliError;
use crate::{ProjectsAction, client, daemon_ctrl, output};

pub async fn run(socket: &Path, action: ProjectsAction) -> Result<(), CliError> {
    match action {
        ProjectsAction::List { json, .. } => {
            crate::commands::inventory::run(socket, InventoryKind::Projects, None, json).await
        }
        ProjectsAction::Add { path, json } => {
            let root = resolve(path, RootDefault::Init)?;
            if crate::machine_target::remote_machine().is_none() {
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
            send(
                socket,
                Request::ProjectLocations {
                    project_root,
                    set_default: location,
                },
                json,
            )
            .await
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
    daemon_ctrl::ensure_daemon(socket).await?;
    daemon_ctrl::ensure_protocol(
        socket,
        daemon_ctrl::PROJECT_PLACEMENT_PROTOCOL,
        "cloning a project",
    )
    .await?;
    let dest_dir = match dir {
        Some(dir) => resolve(Some(dir), RootDefault::Explicit)?,
        None => {
            let suggested = client::send_request(
                socket,
                &Request::SuggestCloneDir {
                    remote_url: remote.clone(),
                },
            )
            .await?;
            match output::check_response(suggested, json)? {
                pu_core::protocol::Response::SuggestedCloneDir { path } => path,
                other => {
                    return Err(CliError::Other(format!(
                        "unexpected reply to suggest_clone_dir: {other:?}"
                    )));
                }
            }
        }
    };
    let request = Request::CloneProject {
        request_id: format!(
            "cli-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_millis()
        ),
        remote_url: remote,
        dest_dir,
    };
    let response = client::send_streaming(
        socket,
        &request,
        |response| matches!(response, pu_core::protocol::Response::CloneProgress { .. }),
        |update| {
            if !json {
                let _ = output::print_response(update, false);
            }
        },
    )
    .await?;
    let response = output::check_response(response, json)?;
    output::print_response(&response, json)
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
            None => match crate::machine_target::remote_machine() {
                Some(machine) => return Err(crate::commands::remote_project_required(machine)),
                None => crate::commands::cwd_string()?,
            },
        },
    };
    if crate::machine_target::remote_machine().is_some() {
        if !Path::new(&path).is_absolute() {
            return Err(CliError::Other(format!(
                "{path} must be an absolute path on the machine"
            )));
        }
        return Ok(path);
    }
    Ok(std::path::absolute(&path)?.to_string_lossy().into_owned())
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
