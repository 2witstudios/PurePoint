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
/// the first readable registered project, or the current directory when no
/// project can serve (registry empty or every project unavailable). Lets
/// `--scope global` definition commands run from anywhere.
pub(crate) async fn global_scope_root(socket: &Path) -> Result<String, CliError> {
    global_scope_root_for(&registered_projects(socket).await?)
}

/// The pure core of [`global_scope_root`], over an already-fetched registry.
fn global_scope_root_for(projects: &[MachineProject]) -> Result<String, CliError> {
    if let Some(first) = projects.iter().find(|p| p.available) {
        return Ok(first.root.clone());
    }
    commands::cwd_string()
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
/// the global entries once, read independently of the projects.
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

    // The global inventory comes from its own scoped request, so a local
    // definition shadowing a global name in one project cannot hide that
    // global from the machine list, and a machine with no registered
    // projects still lists its globals. A failed probe falls back to the
    // project replies' globals, unioned across projects.
    // The probe runs first so the request builder is free for the fan-out.
    let probed_globals = request_globals(socket, &request_for, extract, scope_key).await;
    let fetchable: Vec<MachineProject> = projects.iter().filter(|p| p.available).cloned().collect();
    let results = fan_out(socket, &fetchable, request_for).await;
    let replies: std::collections::HashMap<String, Result<Response, CliError>> =
        results.into_iter().collect();
    let mut global = probed_globals.unwrap_or_else(|| {
        let mut union: Vec<serde_json::Value> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for reply in replies.values() {
            if let Ok(response) = reply
                && let Some(entries) = extract(response)
                && let Some(list) = entries.as_array()
            {
                let (_, reply_globals) = split_scoped(list, scope_key);
                for entry in reply_globals {
                    if let Some(name) = entry.get("name").and_then(|n| n.as_str())
                        && seen.insert(name.to_owned())
                    {
                        union.push(entry);
                    }
                }
            }
        }
        union
    });
    eprintln!("DEBUG after-unwrap global_len={}", global.len());
    global.sort_by(|a, b| {
        let a = a.get("name").and_then(|n| n.as_str()).unwrap_or_default();
        let b = b.get("name").and_then(|n| n.as_str()).unwrap_or_default();
        a.cmp(b)
    });

    let mut sections = Vec::new();
    for project in &projects {
        let section = if !project.available {
            DefinitionSection {
                project: project.clone(),
                entries: None,
                error: Some(
                    project
                        .error
                        .clone()
                        .unwrap_or_else(|| "project unavailable".into()),
                ),
            }
        } else {
            match replies.get(&project.root) {
                Some(Ok(response)) => match extract(response).and_then(|v| v.as_array().cloned()) {
                    Some(entries) => {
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
            }
        };
        sections.push(section);
    }

    if json {
        eprintln!(
            "DEBUG machine_definitions json global_len={} probed={:?} replies={}",
            global.len(),
            {
                // reconstruct what the probe gave us
                "see probe line"
            },
            replies.len()
        );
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
                "global": global,
                "projects": list,
            }))?
        );
        return Ok(());
    }

    if !global.is_empty() {
        println!("{}", "Global — usable in every project".bold());
        render_all(&global);
        println!();
    } else {
        println!("{} {}", "Global".bold(), format!("({empty_note})").dimmed());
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

/// The machine Home workspace's agents, when this daemon has restored a Home
/// (a machine that never opened Home has none, and older daemons do not
/// expose the scope). Global inventory excludes Home sessions by design, so
/// they are fetched with a Home-scoped query instead. Home never shows as an
/// error here: an uninitialized or refused Home simply means no section.
pub(crate) async fn home_agents(
    socket: &Path,
) -> Result<Option<Vec<AgentInventoryEntry>>, CliError> {
    let Response::HealthReport { home_scope, .. } =
        client::send_request(socket, &Request::Health).await?
    else {
        return Ok(None);
    };
    let Some(scope) = home_scope else {
        return Ok(None);
    };
    let response = client::send_request(
        socket,
        &Request::Inventory {
            project_root: Some(scope),
            kind: InventoryKind::Agents,
            state: None,
        },
    )
    .await;
    match response {
        Ok(Response::Inventory(report)) => Ok(Some(report.agents)),
        // An uninitialized or refused Home (older daemon, HOME_SCOPE_REQUIRED)
        // is no section, not a failure of the board.
        Ok(Response::Error { .. }) => Ok(None),
        Ok(_) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Read a definition family's global entries through the daemon, independent
/// of any project: the request goes to a project-root that cannot have local
/// definitions, so the daemon's local-then-global merge answers with globals
/// alone. Works over `--machine` too, where the CLI cannot read files.
async fn request_globals(
    socket: &Path,
    request_for: impl Fn(&str) -> Request,
    extract: fn(&Response) -> Option<serde_json::Value>,
    scope_key: &str,
) -> Option<Vec<serde_json::Value>> {
    // Unique per invocation, never created: the daemon's local scan finds no
    // directory, so only the global definitions remain.
    let probe = std::env::temp_dir().join(format!("pu-globals-probe-{}", std::process::id()));
    let response = client::send_request(socket, &request_for(&probe.to_string_lossy())).await;
    let response = response.ok()?;
    let values = extract(&response)?.as_array()?.clone();
    // split_scoped answers (locals, globals); the probe has no locals, but
    // bind both so the global list cannot be mistaken for the first element.
    let (_, globals) = split_scoped(&values, scope_key);
    Some(globals)
}

/// Root for scope-less definition lookups (`show`, `enable`, `disable`): the
/// cwd's project when the cwd is served, otherwise the global scope root —
/// so a definition visible machine-wide can be shown from anywhere.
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
        let mut results = [
            ("/b".to_string(), Ok::<_, CliError>(Response::Resync)),
            ("/a".to_string(), Ok(Response::Resync)),
        ];
        results.sort_by_key(|(root, _)| projects.iter().position(|p| p.root == *root));
        let roots: Vec<_> = results.iter().map(|(root, _)| root.as_str()).collect();
        assert_eq!(roots, ["/a", "/b"]);
    }

    #[test]
    fn given_a_registry_with_no_available_projects_global_scope_root_should_fall_back_to_the_cwd() {
        let unavailable = [MachineProject {
            root: "/gone".into(),
            name: "gone".into(),
            available: false,
            error: Some("missing".into()),
        }];
        let chosen = global_scope_root_for(&unavailable).unwrap();
        assert_eq!(chosen, commands::cwd_string().unwrap());

        let empty: [MachineProject; 0] = [];
        assert_eq!(global_scope_root_for(&empty).unwrap(), chosen);

        let available = [MachineProject {
            root: "/served".into(),
            name: "served".into(),
            available: true,
            error: None,
        }];
        assert_eq!(global_scope_root_for(&available).unwrap(), "/served");
    }

    #[test]
    fn given_scoped_entries_split_should_sort_them_by_their_scope_field() {
        let entries = [
            serde_json::json!({"name": "a", "source": "local"}),
            serde_json::json!({"name": "g", "source": "global"}),
            serde_json::json!({"name": "t", "scope": "global"}),
        ];
        // Templates key on `source`: t has no source, so it counts local.
        let (locals, globals) = split_scoped(&entries, "source");
        assert_eq!(locals.len(), 2);
        assert_eq!(globals.len(), 1);
        assert_eq!(globals[0]["name"], "g");
        // Other families key on `scope`: a has no scope, so it counts local.
        let (locals, globals) = split_scoped(&entries, "scope");
        assert_eq!(locals.len(), 2);
        assert_eq!(globals.len(), 1);
        assert_eq!(globals[0]["name"], "t");
    }
}
