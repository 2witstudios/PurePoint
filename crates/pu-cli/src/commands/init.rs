use crate::error::CliError;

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
    crate::output::print_response(&response, json)
}
