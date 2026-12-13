use std::path::{Path, PathBuf};
use std::sync::Arc;

use pu_core::canon::canonicalize;
use pu_core::protocol::{InventoryKind, Request, Response};

use crate::{client, error::CliError, output};

/// One registered project as the selected daemon reports it.
#[derive(Clone)]
pub(crate) struct MachineProject {
    pub root: String,
    pub name: String,
    pub available: bool,
    pub error: Option<String>,
}

/// The projects the selected daemon serves, in registry order.
pub(crate) async fn registered_projects(socket: &Path) -> Result<Vec<MachineProject>, CliError> {
    let response = client::send_request(
        socket,
        &Request::Inventory {
            project_root: None,
            kind: InventoryKind::Projects,
            state: None,
        },
    )
    .await?;
    let response = output::check_response(response, false)?;
    let Response::Inventory(report) = response else {
        return Err(CliError::Other(
            "daemon returned no project inventory".into(),
        ));
    };
    Ok(report
        .projects
        .into_iter()
        .map(|p| MachineProject {
            root: p.project_root,
            name: p.name,
            available: p.available,
            error: p.error,
        })
        .collect())
}

/// Run one request per project, at most eight connections at a time. Every
/// result keeps its project root, so callers can match replies to sections.
/// The daemon resolves each request independently, exactly as separate
/// invocations would, so a machine view needs no protocol change.
pub(crate) async fn fan_out(
    socket: &Path,
    projects: &[MachineProject],
    request_for: impl Fn(&str) -> Request,
) -> Vec<(String, Result<Response, CliError>)> {
    let semaphore = Arc::new(tokio::sync::Semaphore::new(8));
    let mut handles = Vec::new();
    for project in projects {
        let Ok(permit) = semaphore.clone().acquire_owned().await else {
            break;
        };
        let socket = socket.to_path_buf();
        let request = request_for(&project.root);
        let root = project.root.clone();
        handles.push(tokio::spawn(async move {
            let _permit = permit;
            let result = client::send_request(&socket, &request).await;
            (root, result)
        }));
    }
    let mut results = Vec::with_capacity(handles.len());
    for handle in handles {
        if let Ok((root, result)) = handle.await {
            results.push((root, result));
        }
    }
    results.sort_by_key(|(root, _)| projects.iter().position(|p| p.root == *root));
    results
}

/// True when a resolved project root came from the current directory alone:
/// no --project, no PU_PROJECT_ROOT, no remote machine. Only then can the
/// folder plausibly be somewhere the daemon does not serve.
pub(crate) fn root_is_cwd_fallback() -> bool {
    if crate::commands::explicit_project().is_some() || crate::machine_target::is_remote() {
        return false;
    }
    std::env::var_os("PU_PROJECT_ROOT").is_none_or(|value| value.is_empty())
}

/// Folder-inherent commands resolve their project from the current directory.
/// When that directory is not one the daemon serves, report the real options
/// — the registered projects — instead of letting a manifest error surface.
pub(crate) async fn ensure_registered_project(socket: &Path, root: &str) -> Result<(), CliError> {
    let projects = registered_projects(socket).await?;
    if projects.is_empty() {
        return Err(CliError::Other(format!(
            "{root} is not registered with this daemon — add it with `pu init` or `pu projects add`"
        )));
    }
    let canonical = canonicalize(root).unwrap_or_else(|_| PathBuf::from(root));
    let served = projects.iter().any(|p| {
        canonicalize(&p.root)
            .map(|project| canonical == project || canonical.starts_with(&project))
            .unwrap_or(false)
    });
    if served {
        return Ok(());
    }
    let mut message = format!("{root} is not a project this daemon serves. Registered projects:");
    for project in &projects {
        message.push_str(&format!("\n  {}", project.root));
    }
    message.push_str(
        "\n\ncd into a project or pass --project <root>; `pu status` shows the machine view from anywhere",
    );
    Err(CliError::Other(message))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_out_of_order_fan_out_results_should_sort_back_to_registry_order() {
        let projects = [
            MachineProject {
                root: "/a".into(),
                name: "a".into(),
                available: true,
                error: None,
            },
            MachineProject {
                root: "/b".into(),
                name: "b".into(),
                available: true,
                error: None,
            },
        ];
        let mut results = vec![
            ("/b".to_string(), Ok::<_, CliError>(Response::Resync)),
            ("/a".to_string(), Ok(Response::Resync)),
        ];
        results.sort_by_key(|(root, _)| projects.iter().position(|p| p.root == *root));
        let roots: Vec<_> = results.iter().map(|(root, _)| root.as_str()).collect();
        assert_eq!(roots, ["/a", "/b"]);
    }
}
