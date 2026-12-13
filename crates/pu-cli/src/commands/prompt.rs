use std::path::Path;

use crate::client;
use crate::commands::{self, machine_view};
use crate::daemon_ctrl;
use crate::error::CliError;
use crate::output;
use pu_core::protocol::{Request, Response};
use pu_core::template;

/// List templates via daemon. Falls back to local-only read if daemon is unavailable.
pub async fn run_list(socket: &Path, json: bool) -> Result<(), CliError> {
    // Try daemon first. A machine's templates live only on that machine.
    let daemon_up = if crate::machine_target::is_remote() {
        daemon_ctrl::ensure_daemon(socket).await?;
        true
    } else {
        daemon_ctrl::check_daemon_health(socket).await?
    };
    if daemon_up {
        if commands::explicit_project().is_none() {
            return machine_view::print_machine_definitions(
                socket,
                "templates",
                |root| Request::ListTemplates {
                    project_root: root.to_owned(),
                },
                |response| match response {
                    Response::TemplateList { templates } => serde_json::to_value(templates).ok(),
                    _ => None,
                },
                "source",
                render_template_rows,
                "no templates",
                json,
            )
            .await;
        }
        let project_root = commands::project_root_string()?;
        let resp = client::send_request(socket, &Request::ListTemplates { project_root }).await?;
        let resp = output::check_response(resp, json)?;
        output::print_response(&resp, json)?;
        return Ok(());
    }

    // Fallback: read templates locally
    run_list_local(json)
}

fn render_template_rows(entries: &[serde_json::Value]) {
    if let Ok(templates) = serde_json::from_value::<Vec<pu_core::protocol::TemplateInfo>>(
        serde_json::Value::Array(entries.to_vec()),
    ) {
        let _ = output::print_response(&Response::TemplateList { templates }, false);
    }
}

/// Local-only template listing (no daemon required).
fn run_list_local(json: bool) -> Result<(), CliError> {
    let root = std::path::PathBuf::from(commands::project_root_string()?);
    let templates = template::list_templates(&root);

    if json {
        println!("{}", serde_json::to_string_pretty(&templates)?);
        return Ok(());
    }

    if templates.is_empty() {
        println!("No templates found");
        println!("  Local:  .pu/templates/*.md");
        println!("  Global: ~/.pu/templates/*.md");
        return Ok(());
    }

    for tpl in &templates {
        let desc = if tpl.description.is_empty() {
            String::new()
        } else {
            format!(" — {}", tpl.description)
        };
        let vars = template::extract_variables(&tpl.body);
        let var_str = if vars.is_empty() {
            String::new()
        } else {
            format!(" [{}]", vars.join(", "))
        };
        println!("  {} ({}){}{}", tpl.name, tpl.source, desc, var_str);
    }

    Ok(())
}

pub async fn run_show(socket: &Path, name: &str, json: bool) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    let project_root = commands::project_root_string()?;
    let resp = client::send_request(
        socket,
        &Request::GetTemplate {
            project_root,
            name: name.to_string(),
        },
    )
    .await?;
    let resp = output::check_response(resp, json)?;
    output::print_response(&resp, json)?;
    Ok(())
}

pub async fn run_create(
    socket: &Path,
    name: &str,
    body: &str,
    description: &str,
    agent: &str,
    scope: &str,
    json: bool,
) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    // Global definitions live in ~/.pu, so their handler ignores the project.
    // An explicit --project keeps its root even for global scope; only a
    // global write with no selected project borrows a served root, which the
    // daemon ignores for global storage.
    let project_root = if scope == "global" && commands::explicit_project().is_none() {
        machine_view::global_scope_root(socket).await?
    } else {
        commands::project_root_string()?
    };
    let resp = client::send_request(
        socket,
        &Request::SaveTemplate {
            project_root,
            name: name.to_string(),
            description: description.to_string(),
            agent: agent.to_string(),
            body: body.to_string(),
            scope: scope.to_string(),
            command: None,
        },
    )
    .await?;
    let resp = output::check_response(resp, json)?;
    output::print_response(&resp, json)?;
    Ok(())
}

pub async fn run_delete(
    socket: &Path,
    name: &str,
    scope: &str,
    json: bool,
) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    // An explicit --project keeps its root even for global scope; only a
    // global write with no selected project borrows a served root, which the
    // daemon ignores for global storage.
    let project_root = if scope == "global" && commands::explicit_project().is_none() {
        machine_view::global_scope_root(socket).await?
    } else {
        commands::project_root_string()?
    };
    let resp = client::send_request(
        socket,
        &Request::DeleteTemplate {
            project_root,
            name: name.to_string(),
            scope: scope.to_string(),
        },
    )
    .await?;
    let resp = output::check_response(resp, json)?;
    output::print_response(&resp, json)?;
    Ok(())
}
