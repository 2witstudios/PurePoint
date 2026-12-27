//! `pu audit`: what agents and other machines did through this daemon.

use std::path::Path;
use std::time::Duration;

use clap::Args;
use pu_core::protocol::{AuditEntry, Request};
use pu_core::roles::visible;

use crate::error::CliError;
use crate::{client, daemon_ctrl, output};

#[derive(Debug, Args)]
pub struct Command {
    /// Only what this agent, machine or device did, or what was done to it
    #[arg(long, value_name = "ID")]
    about: Option<String>,
    /// Only this recent, such as 30m, 12h or 7d
    #[arg(long, value_name = "TIME", value_parser = ago)]
    since: Option<Duration>,
    /// How many entries to show, the newest
    #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(u32).range(1..=5000))]
    limit: u32,
    /// Output as JSON
    #[arg(long)]
    json: bool,
}

fn ago(text: &str) -> Result<Duration, String> {
    let days = text.strip_suffix('d').and_then(|days| days.parse().ok());
    match days {
        Some(days @ 1..=3650) => Ok(Duration::from_secs(24 * 60 * 60 * days)),
        _ => pu_core::duration::parse(text)
            .map_err(|_| format!("`{text}` is not a time like 30m, 12h or 7d")),
    }
}

pub async fn run(socket: &Path, command: Command) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    let since = command
        .since
        .map(|since| chrono::Utc::now().timestamp() - since.as_secs().cast_signed());
    let request = Request::Audit {
        about: command.about,
        since,
        limit: command.limit,
    };
    let response = client::send_request(socket, &request).await?;
    let response = output::check_response(response, command.json)?;
    output::print_response(&response, command.json)
}

pub fn print(entries: &[AuditEntry], more: bool) {
    for entry in entries {
        println!("{}", line(entry));
    }
    if entries.is_empty() {
        println!("Nothing recorded. Agents and other machines are, the person is not.");
    }
    if more {
        println!("There are older ones: raise --limit, or narrow it with --about.");
    }
}

/// `<time>  <who>  <what> [<on what>]  <outcome>  (<how>)`.
fn line(entry: &AuditEntry) -> String {
    let get = |name: &str| {
        let value = entry.fields.get(name).map(String::as_str);
        value.filter(|value| *value != "-")
    };
    let at = chrono::DateTime::from_timestamp(entry.at, 0).map_or_else(
        || entry.at.to_string(),
        |at| {
            let here = at.with_timezone(&chrono::Local);
            here.format("%Y-%m-%d %H:%M:%S").to_string()
        },
    );
    let who = get("by").or(get("device")).or(get("peer")).unwrap_or("?");
    let Some(op) = get("op").or(entry.fields.contains_key("op").then_some("?")) else {
        // The mesh's own events, each with fields of its own.
        let fields = entry
            .fields
            .iter()
            .map(|(name, value)| match name.as_str() {
                "event" => value.clone(),
                _ => format!("{name}={value}"),
            });
        return format!("{at}  {}", fields.collect::<Vec<_>>().join(" "));
    };
    let mut line = format!("{at}  {who:<12}  {op}");
    if let Some(on) = get("on") {
        line.push_str(&format!(" {on}"));
    }
    if let Some(agent) = get("agent") {
        line.push_str(&format!(" {agent}"));
    }
    if let Some(machine) = get("machine") {
        line.push_str(&format!(" on {machine}"));
    }
    if let Some(made) = get("made") {
        line.push_str(&format!(" made {made}"));
    }
    line.push_str(&format!("  {}", get("outcome").unwrap_or("?")));
    if let Some(count) = get("left_out") {
        line.push_str(&format!("  ({count} more times)"));
    }
    if let Some(tool) = get("tool") {
        line.push_str(&format!("  ({tool})"));
    }
    // What the person would have been shown. Last, and in one line: none of it
    // can pass for ours.
    if let Some(asked) = get("asked") {
        line.push_str(&format!("  “{}”", visible(asked)));
    }
    if let Some(plan) = get("plan") {
        line.push_str(&format!("  plan: “{}”", visible(plan)));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(fields: &[(&str, &str)]) -> String {
        let fields = fields.iter().map(|(k, v)| (k.to_string(), v.to_string()));
        let line = line(&AuditEntry {
            at: 1_766_000_000,
            fields: fields.collect(),
        });
        // Past the time, which is this machine's.
        line[21..].to_owned()
    }

    #[test]
    fn given_an_entry_should_say_who_did_what_and_how_it_went() {
        assert_eq!(
            shown(&[
                ("by", "ag-1"),
                ("tool", "agent_send"),
                ("op", "conversation_submit"),
                ("project", "-"),
                ("agent", "ag-2"),
                ("outcome", "ok"),
            ]),
            "ag-1          conversation_submit ag-2  ok  (agent_send)"
        );
        assert_eq!(
            shown(&[
                ("peer", "m-1"),
                ("op", "kill"),
                ("on", "all"),
                ("outcome", "not_granted"),
                ("left_out", "7"),
            ]),
            "m-1           kill all  not_granted  (7 more times)"
        );
        assert_eq!(
            shown(&[
                ("by", "ag-1"),
                ("op", "never_ask"),
                ("on", "app-store"),
                ("asked", "Replace the page?"),
                ("plan", "One\nTwo"),
                ("outcome", "allowed"),
            ]),
            "ag-1          never_ask app-store  allowed  “Replace the page?”  plan: “One⟨line break⟩Two”"
        );
        assert_eq!(
            shown(&[("event", "rename"), ("member", "m-1"), ("name", "My Mac")]),
            "rename member=m-1 name=My Mac"
        );
    }

    #[test]
    fn given_a_time_should_take_days_too() {
        assert_eq!(ago("2d"), Ok(Duration::from_secs(172_800)));
        assert_eq!(ago("30m"), Ok(Duration::from_secs(1800)));
        for bad in ["0d", "d", "-1d", "99999d", "soon"] {
            assert!(ago(bad).is_err(), "{bad}");
        }
    }
}
