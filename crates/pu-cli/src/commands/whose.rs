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

pub fn print(agents: &[WhoseAgent], lost: bool) {
    says(agents, lost)
        .iter()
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
        "PurePoint has no note of who started these agents and told them something:"
    };
    let mut lines = vec![why.to_owned()];
    // An agent can name itself, so nothing the terminal would obey.
    lines.extend(agents.iter().map(|agent| {
        let project = agent.project.as_deref().map_or("Home".into(), printable);
        let kind = if agent.terminal { "terminal" } else { "agent" };
        let from = agent.from.as_deref().map(printable);
        let from = from.map_or(String::new(), |from| format!("  started from {from}"));
        let name = printable(&agent.name);
        format!("  {}  {kind}  {name}  ({project}){from}", agent.id)
    }));
    let there = if cfg!(any(target_os = "macos", windows)) {
        "in the app under Settings › Computer use, or on your iPhone or iPad"
    } else {
        "on your iPhone or iPad"
    };
    lines.push(format!("They work as before, but can't act for you, or add or change your tools and skills, until you say that they're yours: {there}, once it is confirmed here (`pu mesh confirm`). For the others: `pu whose --not-mine <ID>…`"));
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
        }
    }

    #[test]
    fn given_unknown_agents_should_list_them_and_say_what_helps() {
        let shown = says(&[agent("ag-1", "fix \u{1b}[2Jcart")], false);
        assert_eq!(shown.len(), 3);
        assert!(shown[0].contains("has no note"), "{shown:?}");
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
    }
}
