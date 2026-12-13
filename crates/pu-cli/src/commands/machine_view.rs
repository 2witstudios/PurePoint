use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use owo_colors::OwoColorize;
use pu_core::canon::canonicalize;
use pu_core::protocol::{AgentInventoryEntry, InventoryKind, Request, Response};

use crate::{client, commands, error::CliError, output};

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

/// Agents with no project ownership: machine Home agents and standalone
/// shells. Only sessions the daemon knows about appear, so an empty result
/// simply means the board omits the section.
pub(crate) async fn unowned_agents(socket: &Path) -> Result<Vec<AgentInventoryEntry>, CliError> {
    let response = client::send_request(
        socket,
        &Request::Inventory {
            project_root: None,
            kind: InventoryKind::Agents,
            state: None,
        },
    )
    .await?;
    let response = output::check_response(response, false)?;
    let Response::Inventory(report) = response else {
        return Err(CliError::Other("daemon returned no inventory".into()));
    };
    let served: HashSet<&str> = report
        .projects
        .iter()
        .map(|p| p.project_root.as_str())
        .collect();
    Ok(report
        .agents
        .into_iter()
        .filter(|agent| {
            agent
                .project_root
                .as_deref()
                .is_none_or(|root| !served.contains(root))
        })
        .collect())
}

/// A valid project root for scope=global requests, whose handler ignores it:
/// the first readable registered project, or the cwd when nothing is
/// registered. Lets `--scope global` definition commands run from anywhere.
pub(crate) async fn global_scope_root(socket: &Path) -> Result<String, CliError> {
    let projects = registered_projects(socket).await?;
    if let Some(first) = projects.iter().find(|p| p.available) {
        return Ok(first.root.clone());
    }
    if projects.is_empty() {
        return commands::cwd_string();
    }
    Err(commands::remote_project_required("this daemon"))
}

/// One definition family's reply for a project, in registry order.
pub(crate) struct DefinitionSection {
    pub project: MachineProject,
    pub entries: Option<Vec<serde_json::Value>>,
    pub error: Option<String>,
}

/// Split entries into (local, global) by their scope field — `source` for
/// templates, `scope` for every other definition family.
pub(crate) fn split_scoped(
    entries: &[serde_json::Value],
    scope_key: &str,
) -> (Vec<serde_json::Value>, Vec<serde_json::Value>) {
    let is_global = |entry: &serde_json::Value| {
        entry.get(scope_key).and_then(|scope| scope.as_str()) == Some("global")
    };
    (
        entries
            .iter()
            .filter(|entry| !is_global(entry))
            .cloned()
            .collect(),
        entries
            .iter()
            .filter(|entry| is_global(entry))
            .cloned()
            .collect(),
    )
}

/// Machine-wide definition listing: fan the List request across every
/// registered project, show each project's local entries under its name and
/// the global entries once, from the first reply that carries them.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn print_machine_definitions(
    socket: &Path,
    label: &str,
    request_for: impl Fn(&str) -> Request,
    extract: fn(&Response) -> Option<serde_json::Value>,
    scope_key: &'static str,
    render_all: fn(&[serde_json::Value]),
    empty_note: &str,
    json: bool,
) -> Result<(), CliError> {
    let projects = registered_projects(socket).await?;
    if projects.is_empty() {
        if json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "type": format!("machine_{label}"),
                    "global": [],
                    "projects": [],
                }))?
            );
        } else {
            println!(
                "No registered projects — global definitions live in ~/.pu; add a project with `pu projects add`"
            );
        }
        return Ok(());
    }
    let fetchable: Vec<MachineProject> = projects.iter().filter(|p| p.available).cloned().collect();
    let results = fan_out(socket, &fetchable, request_for).await;
    let replies: std::collections::HashMap<String, Result<Response, CliError>> =
        results.into_iter().collect();

    let mut sections = Vec::new();
    let mut global: Option<Vec<serde_json::Value>> = None;
    for project in &projects {
        let section = match replies.get(&project.root) {
            Some(Ok(response)) => match extract(response).and_then(|v| v.as_array().cloned()) {
                Some(entries) => {
                    if global.is_none() {
                        let (_, globals) = split_scoped(&entries, scope_key);
                        if !globals.is_empty() {
                            global = Some(globals);
                        }
                    }
                    let (locals, _) = split_scoped(&entries, scope_key);
                    DefinitionSection {
                        project: project.clone(),
                        entries: Some(locals),
                        error: None,
                    }
                }
                None => DefinitionSection {
                    project: project.clone(),
                    entries: None,
                    error: Some("unexpected daemon reply".into()),
                },
            },
            Some(Err(error)) => DefinitionSection {
                project: project.clone(),
                entries: None,
                error: Some(error.to_string()),
            },
            None => DefinitionSection {
                project: project.clone(),
                entries: None,
                error: Some("no daemon reply".into()),
            },
        };
        sections.push(section);
    }

    if json {
        let mut list = Vec::new();
        for section in &sections {
            let mut entry = serde_json::json!({
                "project_root": section.project.root,
                "name": section.project.name,
            });
            match &section.entries {
                Some(locals) => {
                    entry[label] = serde_json::Value::Array(locals.clone());
                }
                None => {
                    entry["error"] =
                        serde_json::Value::String(section.error.clone().unwrap_or_default());
                }
            }
            list.push(entry);
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "type": format!("machine_{label}"),
                "global": global.clone().unwrap_or_default(),
                "projects": list,
            }))?
        );
        return Ok(());
    }

    match &global {
        Some(globals) if !globals.is_empty() => {
            println!("{}", "Global — usable in every project".bold());
            render_all(globals);
            println!();
        }
        _ => println!("{} {}", "Global".bold(), format!("({empty_note})").dimmed()),
    }
    for section in &sections {
        println!(
            "{} {}",
            section.project.name.bold(),
            section.project.root.dimmed()
        );
        match &section.entries {
            Some(locals) if !locals.is_empty() => render_all(locals),
            Some(_) => println!("{}", format!("  no local {label}").dimmed()),
            None => println!(
                "{} {}",
                "unavailable:".red().bold(),
                section.error.clone().unwrap_or_default()
            ),
        }
        println!();
    }
    Ok(())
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

/// True when `root` is, or sits under, a registered project.
pub(crate) fn is_served(projects: &[MachineProject], root: &str) -> bool {
    let canonical = canonicalize(root).unwrap_or_else(|_| PathBuf::from(root));
    projects.iter().any(|p| {
        canonicalize(&p.root)
            .map(|project| canonical == project || canonical.starts_with(&project))
            .unwrap_or(false)
    })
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
    if is_served(&projects, root) {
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

/// Root for scope-less definition lookups (`show`, `enable`, `disable`): the
/// cwd's project when the cwd is served, otherwise the global scope root —
/// so a definition visible machine-wide can be shown from anywhere.
pub(crate) async fn lookup_root(socket: &Path) -> Result<String, CliError> {
    if root_is_cwd_fallback() {
        let cwd = commands::cwd_string()?;
        let projects = registered_projects(socket).await?;
        if !projects.is_empty() && !is_served(&projects, &cwd) {
            return global_scope_root(socket).await;
        }
        return Ok(cwd);
    }
    commands::project_root_string()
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
