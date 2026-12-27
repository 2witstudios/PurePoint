//! `audit_read`: what agents and other machines did through this daemon.

use pu_core::mesh::machine_address;
use pu_core::protocol::{Request, Response};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{LIST_SIZE, Outcome, Session};
use crate::ops::agent::unexpected;
use crate::{Route, route};

/// Read what was done.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Read {
    /// Only what this agent did, or what was done to it: an agent's ID.
    about: Option<String>,
    /// Only the last so many hours.
    #[schemars(range(min = 1, max = 87600))]
    hours: Option<u32>,
    /// How many, the newest. Default 50.
    #[schemars(range(min = 1, max = 5000))]
    limit: Option<u32>,
    /// Name of the machine to ask. Default: the one you are on.
    machine: Option<String>,
}

pub async fn read(session: Session, args: Read) -> Outcome {
    let socket = &session.shared.socket;
    // An agent's ID may say its machine.
    let address = args.about.as_deref().and_then(machine_address::parse);
    let machine = args.machine.as_deref().or(address.map(|it| it.machine));
    let route = match machine {
        Some(name) => Route::new(socket, route::resolve(socket, name).await?),
        None => Route::here(socket),
    };
    let ago = |hours: u32| chrono::Utc::now().timestamp() - i64::from(hours) * 60 * 60;
    let request = Request::Audit {
        about: match address {
            Some(address) => Some(address.id.to_owned()),
            None => args.about.clone(),
        },
        since: args.hours.map(ago),
        limit: args.limit.unwrap_or(50).clamp(1, 5000),
    };
    let (entries, mut more) = match route.daemon().ask(&request).await? {
        Response::Audit { entries, more } => (entries, more),
        other => return Err(unexpected("what was done", &other).into()),
    };
    let (mut size, mut rows) = (0, Vec::new());
    for entry in entries.iter().rev() {
        let mut row = json!({"at": at(entry.at)});
        for (name, value) in &entry.fields {
            if value != "-" {
                row[name] = json!(value);
            }
        }
        size += row.to_string().len() + 1;
        if size > LIST_SIZE && !rows.is_empty() {
            more = true;
            break;
        }
        rows.push(row);
    }
    let mut value: Value = json!({"newest_first": rows});
    if more {
        value["next"] = json!("There are more: narrow it with `about` or `hours`.");
    }
    Ok(value)
}

fn at(seconds: i64) -> String {
    chrono::DateTime::from_timestamp(seconds, 0).map_or_else(
        || seconds.to_string(),
        |at| at.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
    )
}
