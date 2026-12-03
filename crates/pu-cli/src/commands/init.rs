use std::io::{ErrorKind, Write};

use pu_core::paths;

use crate::error::CliError;
use crate::skill;

pub async fn run(socket: &std::path::Path, json: bool) -> Result<(), CliError> {
    run_at(socket, crate::commands::project_root_string()?, json).await
}

pub async fn run_at(socket: &std::path::Path, root: String, json: bool) -> Result<(), CliError> {
    crate::daemon_ctrl::ensure_daemon(socket).await?;
    let response = crate::client::send_request(
        socket,
        &pu_core::protocol::Request::ReopenProject {
            project_root: root.clone(),
        },
    )
    .await?;
    let response = crate::output::check_response(response, json)?;
    if pu_core::paths::daemon_socket_path().is_ok_and(|default| default == socket) {
        skill::ensure_plugin_current();
    }
    write_agent_context(std::path::Path::new(&root));
    crate::output::print_response(&response, json)
}

fn write_agent_context(project_root: &std::path::Path) {
    let pu_dir = paths::pu_dir(project_root);
    let path = pu_dir.join("agent-context.md");
    let result = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .and_then(|mut file| file.write_all(skill::skill_content().as_bytes()));
    if let Err(e) = result
        && e.kind() != ErrorKind::AlreadyExists
    {
        eprintln!("warning: failed to write agent-context.md: {e}");
    }
}
