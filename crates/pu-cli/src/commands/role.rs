//! `pu role`: the roles agents can be started in, and approving one.

use std::io::{IsTerminal as _, Write as _};
use std::path::Path;

use clap::Subcommand;
use owo_colors::OwoColorize as _;
use pu_core::protocol::{Request, Response, RoleApprover, RoleInfo};
use pu_core::roles::RolePlace;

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
    if let Some(by) = &role.approved_by {
        println!("  {}", by_agent(by, role));
    }
    println!("---");
    for line in role.content.split('\n') {
        println!("{}", plain(line));
    }
}

/// `text` with what a terminal would act on written out: a role's file must
/// not look like another one to who approves it.
fn plain(text: &str) -> String {
    let acts = |c: &char| {
        (c.is_control() && *c != '\t')
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    let mut plain = String::with_capacity(text.len());
    for c in text.chars() {
        match acts(&c) {
            true => plain.extend(c.escape_unicode()),
            false => plain.push(c),
        }
    }
    plain
}

/// The lines that are only in `before` (`-`) and only in `now` (`+`).
fn changes(before: &str, now: &str) -> Vec<String> {
    let (before, now): (Vec<_>, Vec<_>) = (before.lines().collect(), now.lines().collect());
    let same = |(a, b): &(&&str, &&str)| a == b;
    let first = before.iter().zip(&now).take_while(same).count();
    let (before, now) = (&before[first..], &now[first..]);
    let last = before.iter().rev().zip(now.iter().rev());
    let last = last.take_while(same).count();
    let (before, now) = (&before[..before.len() - last], &now[..now.len() - last]);
    // How many lines both still have in common from each place on. Two files
    // too long for that count as having none.
    let width = now.len() + 1;
    let small = before.len().saturating_mul(width) <= 4_000_000;
    let mut common = vec![0_u32; if small { (before.len() + 1) * width } else { 0 }];
    if small {
        for b in (0..before.len()).rev() {
            for n in (0..now.len()).rev() {
                common[b * width + n] = if before[b] == now[n] {
                    common[(b + 1) * width + n + 1] + 1
                } else {
                    common[(b + 1) * width + n].max(common[b * width + n + 1])
                };
            }
        }
    }
    let (mut b, mut n) = (0, 0);
    let mut changes = Vec::new();
    while b < before.len() || n < now.len() {
        let both = small && b < before.len() && n < now.len();
        if both && before[b] == now[n] {
            (b, n) = (b + 1, n + 1);
        } else if n == now.len()
            || (b < before.len()
                && (!both || common[(b + 1) * width + n] >= common[b * width + n + 1]))
        {
            changes.push(format!("- {}", before[b]));
            b += 1;
        } else {
            changes.push(format!("+ {}", now[n]));
            n += 1;
        }
    }
    changes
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_changed_role_should_show_what_changed() {
        let before = "a: 1\nb: 2\nc: 3\n";
        assert_eq!(
            changes(before, "a: 1\nb: 9\nd: 4\nc: 3\n"),
            ["- b: 2", "+ b: 9", "+ d: 4"]
        );
        assert_eq!(changes(before, "a: 1\nb: 2\nb: 2\nc: 3\n"), ["+ b: 2"]);
        assert_eq!(changes("", "a: 1"), ["+ a: 1"]);
        assert_eq!(
            changes(
                "p: 1\nc:\n- test\n- status\n",
                "p: 2\nc:\n- test\n- push\n- status\n"
            ),
            ["- p: 1", "+ p: 2", "+ - push"]
        );
        let long = |word: &str| format!("{word}\n").repeat(3000);
        let all = changes(&long("a"), &long("b"));
        assert_eq!((all.len(), &*all[0], &*all[5999]), (6000, "- a", "+ b"));
    }

    #[test]
    fn given_a_role_that_would_steer_the_terminal_should_show_it_written_out() {
        assert_eq!(
            plain("a\tb é\u{1b}[2K\r\u{202e}"),
            "a\tb é\\u{1b}[2K\\u{d}\\u{202e}"
        );
    }
}
