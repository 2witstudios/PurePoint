use clap::Subcommand;
use pu_core::machines::{self, Machine};
use pu_core::paths;
use serde_json::json;

use crate::error::CliError;
use crate::machine_target::{self, MachineState, core_error};

#[derive(Subcommand)]
pub enum MachineAction {
    /// List registered machines
    List {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Register a machine reachable over SSH
    Add {
        /// Name used with --machine (letters, digits, '.', '_', '-')
        name: String,
        /// SSH destination: an ~/.ssh/config alias or user@host[:port]
        ssh_host: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Forget a machine (its daemon and agents keep running)
    Remove {
        /// Machine name
        name: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Check machines' daemons over SSH (never starts them)
    Status {
        /// Machine name (default: every registered machine)
        name: Option<String>,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Start the daemon on a machine (runs `pu health` there over ssh)
    Start {
        /// Machine name
        name: String,
    },
    /// Trusted SSH: reach the machine's daemon by a raw forward of its
    /// owner socket, with full authority, instead of a mesh session
    /// (enrol it with `pu mesh join --ssh <name>` for those)
    Trust {
        /// Machine name
        name: String,
        /// Turn trusted SSH off again
        #[arg(long)]
        off: bool,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
}

pub async fn run(action: MachineAction) -> Result<(), CliError> {
    match action {
        MachineAction::List { json } => run_list(json),
        MachineAction::Add {
            name,
            ssh_host,
            json,
        } => run_add(&name, &ssh_host, json),
        MachineAction::Remove { name, json } => run_remove(&name, json),
        MachineAction::Status { name, json } => run_status(name.as_deref(), json).await,
        MachineAction::Start { name } => run_start(&name).await,
        MachineAction::Trust { name, off, json } => run_trust(&name, !off, json),
    }
}

fn machine_json(machine: &Machine) -> serde_json::Value {
    json!({
        "id": machine.id,
        "name": machine.name,
        "ssh_host": machine.ssh_host,
        "member_id": machine.member_id,
        "trusted": machine.trusted,
    })
}

/// How a machine is reached, for `pu machine list`.
fn reached_by(machine: &Machine) -> String {
    match (&machine.member_id, machine.trusted) {
        (_, true) => "trusted SSH".to_string(),
        (Some(member_id), false) => format!("mesh {member_id}"),
        (None, false) => "not enrolled".to_string(),
    }
}

fn run_trust(name: &str, trusted: bool, json: bool) -> Result<(), CliError> {
    let path = paths::machines_registry_path()?;
    let machine = machines::update(&path, |r| r.set_trusted(name, trusted)).map_err(core_error)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&machine_json(&machine))?);
    } else if trusted {
        println!(
            "Trusted SSH is on for {}: --machine {} forwards its daemon socket, with full authority",
            machine.name, machine.name
        );
    } else {
        println!("Trusted SSH is off for {}", machine.name);
    }
    Ok(())
}

fn run_list(json: bool) -> Result<(), CliError> {
    let registry = machine_target::load_registry()?;
    if json {
        let list: Vec<_> = registry.machines.iter().map(machine_json).collect();
        println!("{}", serde_json::to_string_pretty(&list)?);
        return Ok(());
    }
    if registry.machines.is_empty() {
        println!("No machines registered — add one with `pu machine add <name> <ssh_host>`");
        return Ok(());
    }
    let width = registry
        .machines
        .iter()
        .map(|m| m.name.len())
        .max()
        .unwrap_or(0);
    let host_width = registry
        .machines
        .iter()
        .map(|m| m.ssh_host.len())
        .max()
        .unwrap_or(0);
    for machine in &registry.machines {
        println!(
            "  {:width$}  {:host_width$}  {}",
            machine.name,
            machine.ssh_host,
            reached_by(machine)
        );
    }
    Ok(())
}

fn run_add(name: &str, ssh_host: &str, json: bool) -> Result<(), CliError> {
    let path = paths::machines_registry_path()?;
    let machine = machines::update(&path, |r| r.add(name, ssh_host)).map_err(core_error)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&machine_json(&machine))?);
    } else {
        println!(
            "Added machine {} ({}) — enrol it into the mesh with `pu mesh join --ssh {}`",
            machine.name, machine.ssh_host, machine.name
        );
    }
    Ok(())
}

fn run_remove(name: &str, json: bool) -> Result<(), CliError> {
    let path = paths::machines_registry_path()?;
    let machine = machines::update(&path, |r| {
        r.remove(name).ok_or_else(|| {
            pu_core::error::PuError::InvalidArgument(format!("unknown machine {name:?}"))
        })
    })
    .map_err(core_error)?;
    // Best effort: drop dead CLI sockets and the directory if nothing else
    // (such as the app's live forward) still uses it. Windows has no forwards.
    if let Ok(dir) = paths::machine_dir(&machine.id) {
        #[cfg(unix)]
        machine_target::sweep_stale_sockets(&dir);
        let _ = pu_core::fs_retry::remove_dir(&dir);
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&machine_json(&machine))?);
    } else {
        println!(
            "Removed machine {} — its daemon and agents keep running",
            machine.name
        );
    }
    Ok(())
}

async fn run_status(name: Option<&str>, json: bool) -> Result<(), CliError> {
    let targets = match name {
        Some(name) => vec![machine_target::find_machine(name)?],
        None => machine_target::load_registry()?.machines,
    };
    let mut rows = Vec::with_capacity(targets.len());
    for machine in targets {
        let (state, identity) = machine_target::probe_identity(&machine).await;
        rows.push((machine, state, identity.unwrap_or_default()));
    }
    if json {
        let list: Vec<_> = rows
            .iter()
            .map(|(machine, state, identity)| {
                let mut value = machine_json(machine);
                value["status"] = json!(state.label());
                value["detail"] = json!(state.detail());
                if let Some(object) = value.as_object_mut() {
                    identity.add_json_fields(object);
                }
                value
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&list)?);
        return Ok(());
    }
    if rows.is_empty() {
        println!("No machines registered — add one with `pu machine add <name> <ssh_host>`");
        return Ok(());
    }
    let width = rows.iter().map(|(m, _, _)| m.name.len()).max().unwrap_or(0);
    for (machine, state, identity) in &rows {
        let hint = match state {
            MachineState::Stopped => {
                format!(" — start it with `pu machine start {}`", machine.name)
            }
            MachineState::Incompatible { .. } => " — update PurePoint on both machines".to_string(),
            _ => String::new(),
        };
        let detail = state
            .detail()
            .or_else(|| identity.describe())
            .map(|d| format!(" ({d})"))
            .unwrap_or_default();
        println!(
            "  {:width$}  {}  {}{detail}{hint}",
            machine.name,
            machine.ssh_host,
            state.label()
        );
    }
    Ok(())
}

/// Longest `pu machine start` waits for ssh (the app waits as long).
const START_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

async fn run_start(name: &str) -> Result<(), CliError> {
    let machine = machine_target::find_machine(name)?;
    machines::validate_ssh_host(&machine.ssh_host).map_err(core_error)?;
    let args = machine_target::start_command_args(&machine).await?;
    let program = machine_target::ssh_program();
    // stderr is captured to classify a failure, and echoed either way.
    let run = tokio::process::Command::from(pu_core::process::command(&program))
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(START_TIMEOUT, run)
        .await
        .map_err(|_| {
            CliError::Other(format!(
                "starting the daemon on {} did not finish within {}s",
                machine.name,
                START_TIMEOUT.as_secs()
            ))
        })?
        .map_err(|e| {
            CliError::Other(format!(
                "failed to run {}: {e}",
                std::path::Path::new(&program).display()
            ))
        })?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        return Err(start_failure(&machine.name, output.status.code(), &stderr));
    }
    eprint!("{stderr}");
    Ok(())
}

/// Why `pu machine start` failed. ssh failing (255) or no `pu` there (127, 9009) gets ssh's
/// message and its cause (MACH-018); a start command that ran and failed gets its own exit
/// status and output, since the problem is the daemon, not the connection.
fn start_failure(name: &str, code: Option<i32>, stderr: &str) -> CliError {
    if matches!(code, Some(255 | 127 | 9009)) {
        return CliError::Other(format!(
            "failed to start the daemon on {name}: {}",
            machine_target::classified_ssh_detail(code, stderr)
        ));
    }
    let output = stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("; ");
    let status = code.map_or("did not finish".to_string(), |c| {
        format!("exited with status {c}")
    });
    CliError::Other(if output.is_empty() {
        format!("failed to start the daemon on {name}: the start command {status}")
    } else {
        format!("failed to start the daemon on {name}: the start command {status}: {output}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_failed_start_should_name_the_cause() {
        // given
        let missing = start_failure("studio", Some(127), "sh: 1: pu: not found\n");
        let refused = start_failure(
            "studio",
            Some(255),
            "kex_exchange_identification: Connection closed by remote host",
        );

        // then
        assert_eq!(
            missing.to_string(),
            "failed to start the daemon on studio: sh: 1: pu: not found — PurePoint is not installed on the machine."
        );
        assert!(
            refused.to_string().contains("The server refused the login"),
            "{refused}"
        );
    }

    #[test]
    fn given_start_command_failing_should_not_blame_ssh() {
        // given: the command ran on the machine and exited 1
        let failed = start_failure("studio", Some(1), "error: the daemon did not start\n");

        // then
        assert_eq!(
            failed.to_string(),
            "failed to start the daemon on studio: the start command exited with status 1: error: the daemon did not start"
        );
    }
}
