//! `pu whose`: the agents and terminals of which PurePoint doesn't know who is
//! behind them. That one is the person's, no command says: an agent could run
//! it too.

use std::path::Path;

use pu_core::mesh::store::printable;
use pu_core::protocol::{Request, Response, WhoseAgent};

use crate::error::CliError;
use crate::{client, daemon_ctrl, output};

pub async fn run(socket: &Path, not_mine: Vec<String>, json: bool) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    let request = if not_mine.is_empty() {
        Request::AgentsWhose
    } else {
        let mine = Vec::new();
        Request::AgentsSayWhose { mine, not_mine }
    };
    let reply = client::send_request(socket, &request).await?;
    let reply = output::check_response(reply, json)?;
    output::print_response(&reply, json)
}

pub fn print(agents: &[WhoseAgent], not_mine: &[WhoseAgent], lost: bool) {
    says(agents, lost)
        .iter()
        .chain(&says_not_mine(not_mine))
        .for_each(|line| println!("{line}"));
}

/// What `pu whose` prints.
fn says(agents: &[WhoseAgent], lost: bool) -> Vec<String> {
    if agents.is_empty() {
        return vec!["PurePoint knows of every agent here who is behind it, or you said it".into()];
    }
    let why = if lost {
        "PurePoint lost its note of who started these agents and told them something:"
    } else {
        "PurePoint can't tell whether only you started these agents and told them something:"
    };
    let mut lines = vec![why.to_owned()];
    lines.extend(agents.iter().map(line));
    let there = if cfg!(any(target_os = "macos", windows)) {
        "in the app under Settings › Computer use, or on your iPhone or iPad"
    } else {
        "on your iPhone or iPad"
    };
    lines.push(format!("They work as before, but can't act for you, or add or change your tools and skills, until you say that they're yours: {there}, once it is confirmed here (`pu mesh confirm`). For the others: `pu whose --not-mine <ID>…`"));
    lines
}

/// One of them. An agent can name itself, so nothing the terminal would obey.
fn line(agent: &WhoseAgent) -> String {
    let project = agent.project.as_deref().map_or("Home".into(), printable);
    let kind = if agent.terminal { "terminal" } else { "agent" };
    let from = agent.from.as_deref().map(printable);
    let from = from.map_or(String::new(), |from| format!("  started from {from}"));
    let on = agent.said_on.as_deref().map(printable);
    let on = on.map_or(String::new(), |on| {
        format!("  you said it was yours on {on}, which can't answer for you now")
    });
    let name = printable(&agent.name);
    format!("  {}  {kind}  {name}  ({project}){from}{on}", agent.id)
}

/// The way back, for those of which the person said that they aren't theirs.
fn says_not_mine(agents: &[WhoseAgent]) -> Vec<String> {
    if agents.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![
        "You said that these aren't yours. You can change that where you say which are:".to_owned(),
    ];
    lines.extend(agents.iter().map(line));
    lines
}

/// Under `pu status`, in a terminal of the person's own: that the question is
/// open. The daemon says it to nobody else.
pub async fn hint(socket: &Path) {
    if !std::io::IsTerminal::is_terminal(&std::io::stderr()) {
        return;
    }
    if let Ok(Response::AgentsWhose { agents, .. }) =
        client::send_local_request(socket, &Request::AgentsWhose).await
        && let Some(line) = hints(agents.len())
    {
        eprintln!("{line}");
    }
}

fn hints(open: usize) -> Option<String> {
    let which = match open {
        0 => return None,
        1 => "1 agent".to_owned(),
        open => format!("{open} agents"),
    };
    Some(format!(
        "PurePoint doesn't know who is behind {which} here. Which of these are yours? `pu whose`"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(id: &str, name: &str) -> WhoseAgent {
        WhoseAgent {
            id: id.into(),
            name: name.into(),
            project: Some("shop".into()),
            terminal: false,
            from: Some("laptop".into()),
            said_on: None,
        }
    }

    #[test]
    fn given_unknown_agents_should_list_them_and_say_what_helps() {
        let shown = says(&[agent("ag-1", "fix \u{1b}[2Jcart")], false);
        assert_eq!(shown.len(), 3);
        assert!(
            shown[0].contains("can't tell whether only you"),
            "{shown:?}"
        );
        assert!(shown[1].contains("ag-1  agent  fix "), "{shown:?}");
        assert!(
            shown[1].contains("(shop)  started from laptop"),
            "{shown:?}"
        );
        assert!(!shown[1].contains('\u{1b}'), "{shown:?}");
        assert!(shown[2].contains("on your iPhone or iPad"), "{shown:?}");
        let app = shown[2].contains("in the app");
        assert_eq!(app, cfg!(any(target_os = "macos", windows)), "{shown:?}");
        assert!(says(&[agent("ag-1", "cart")], true)[0].contains("lost its note"));
    }

    #[test]
    fn given_no_unknown_agent_should_hint_at_nothing() {
        assert_eq!(hints(0), None);
        assert!(hints(1).unwrap().contains("1 agent here"));
        assert_eq!(says(&[], true).len(), 1);
        assert_eq!(says_not_mine(&[]).len(), 0);
    }

    #[test]
    fn given_one_that_is_not_theirs_should_say_that_they_can_change_it() {
        let mut one = agent("ag-1", "cart");
        one.said_on = Some("old phone".into());
        let shown = says_not_mine(&[one]);
        assert!(shown[0].contains("You can change that"), "{shown:?}");
        assert!(
            shown[1].contains("yours on old phone, which can't"),
            "{shown:?}"
        );
    }
}
