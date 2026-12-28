//! `pu role`: the roles agents can be started in, and approving one.

use std::io::{IsTerminal as _, Write as _};
use std::path::Path;

use clap::Subcommand;
use owo_colors::OwoColorize as _;
use pu_core::protocol::{Request, Response, RoleApprover, RoleInfo};
use pu_core::roles::RolePlace;
use pu_tools::ops::role::{changes, plain};

use crate::error::CliError;
use crate::{client, commands, daemon_ctrl, output};

#[derive(Debug, Subcommand)]
pub enum Action {
    /// List the roles an agent can be started in here
    List {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Show what a role allows
    Show {
        name: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Allow a role as its file is now. Every change to the file has to be
    /// approved again, and only you can do it, never an agent
    Approve {
        name: String,
        /// Don't ask
        #[arg(long, short)]
        yes: bool,
    },
}

pub async fn run(socket: &Path, action: Action) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    let project_root = commands::project_root_string()?;
    let request = Request::RoleList {
        project_root: project_root.clone(),
    };
    let json = match &action {
        Action::List { json } | Action::Show { json, .. } => *json,
        Action::Approve { .. } => false,
    };
    let answer = client::send_request(socket, &request).await?;
    let answer = output::check_response(answer, json)?;
    let (name, yes) = match action {
        Action::List { json } => return output::print_response(&answer, json),
        Action::Show { name, json } => {
            let role = find(&answer, &name)?;
            if json {
                println!("{}", serde_json::to_string_pretty(role)?);
            } else {
                show(role);
            }
            return Ok(());
        }
        Action::Approve { name, yes } => (name, yes),
    };
    let role = find(&answer, &name)?;
    if let Some(problem) = &role.problem {
        return Err(CliError::Other(format!(
            "the role `{name}` can't be used: {problem}"
        )));
    }
    if role.approved {
        println!("The role `{name}` is approved as it is.");
        return Ok(());
    }
    if !yes {
        if !std::io::stdin().is_terminal() {
            return Err(CliError::Other(
                "look at it with `pu role show`, then approve it with `--yes`".into(),
            ));
        }
        show(role);
        if let Some(before) = &role.approved_before {
            println!("\n{}", "Changed since you approved it:".bold());
            for line in changes(before, &role.content) {
                println!("{}", plain(&line));
            }
        }
        print!("\nLet agents be started in this role? [y/N] ");
        std::io::stdout().flush()?;
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        if !matches!(line.trim(), "y" | "Y" | "yes") {
            println!("Not approved.");
            return Ok(());
        }
    }
    let request = Request::RoleApprove {
        project_root,
        name: name.clone(),
        digest: role.digest.clone(),
    };
    output::check_response(client::send_request(socket, &request).await?, false)?;
    println!("Approved the role `{name}`.");
    Ok(())
}

fn find<'a>(answer: &'a Response, name: &str) -> Result<&'a RoleInfo, CliError> {
    let roles = match answer {
        Response::RoleList { roles } => roles.as_slice(),
        _ => &[],
    };
    roles.iter().find(|role| role.name == name).ok_or_else(|| {
        CliError::Other(format!(
            "there is no role `{name}`: `pu role list` shows them"
        ))
    })
}

fn place(role: &RoleInfo) -> &'static str {
    match role.place {
        RolePlace::BuiltIn => "built in",
        RolePlace::Machine => "this machine",
        RolePlace::Project => "project",
    }
}

fn state(role: &RoleInfo) -> &'static str {
    match (&role.problem, role.approved) {
        (Some(_), _) => "can't be used",
        (None, true) => "approved",
        (None, false) => "not approved",
    }
}

/// That an agent approved `role`, and what the person had set.
fn by_agent(by: &RoleApprover, role: &RoleInfo) -> String {
    let agent = plain(by.agent_name.as_deref().unwrap_or(&by.agent));
    let mut says = format!("approved by the agent {agent}, while “Never ask me” was on");
    if let Some(had) = by.raised_from {
        let computer = role.role.as_ref().and_then(|role| role.computer.as_ref());
        let now = computer.and_then(|computer| computer.level);
        let now = now.map_or("as much as this machine allows".into(), |now| {
            now.to_string()
        });
        says.push_str(&format!(". You had set `computer: {had}`, now it is {now}"));
    }
    says
}

fn show(role: &RoleInfo) {
    println!("{} ({}, {})", role.name.bold(), place(role), state(role));
    if let Some(problem) = &role.problem {
        println!("  {}", plain(problem));
    }
    if let Some(why) = &role.left_out {
        println!("  {}", plain(why));
    }
    if let Some(by) = &role.approved_by {
        println!("  {}", by_agent(by, role));
    }
    println!("---");
    for line in role.content.split('\n') {
        println!("{}", plain(line));
    }
}

pub fn print(roles: &[RoleInfo]) {
    println!(
        "{:<20} {:<14} {:<14} {}",
        "NAME".bold(),
        "FROM".bold(),
        "STATE".bold(),
        "DESCRIPTION".bold()
    );
    for role in roles {
        let says = role.role.as_ref().map(|role| role.description.as_str());
        let says = says.or(role.problem.as_deref()).unwrap_or_default();
        println!(
            "{:<20} {:<14} {:<14} {}",
            role.name,
            place(role),
            state(role),
            plain(says.lines().next().unwrap_or_default())
        );
    }
}
