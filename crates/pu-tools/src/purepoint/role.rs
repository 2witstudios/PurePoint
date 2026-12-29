//! `role_approve`: allow a role as its file is now. That is the person's to do
//! unless they chose never to be asked: the daemon decides.

use pu_core::protocol::{Request, Response, RoleInfo};
use pu_core::roles::RolePlace;
use rmcp::schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Failure, Outcome, PERSON_ONLY, ROLE_REFUSED, Session, iso, next};
use crate::ops::agent::unexpected;
use crate::ops::role::{changes, plain};
use crate::{Daemon, Error};

/// Allow a role.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Approve {
    /// Its name, from definition_list.
    role: String,
    /// `confirm` of the call before, once you have read the file.
    confirm: Option<String>,
}

pub async fn approve(session: Session, args: Approve) -> Outcome {
    let place = session.place(None).await?;
    let daemon = place.daemon();
    let role = find(&daemon, &place.project, &args.role).await?;
    if let Some(problem) = &role.problem {
        return Err(Failure::new(
            "ROLE_INVALID",
            format!("the role {} can't be used: {problem}", role.name),
            "Its file has to be put right first.",
        ));
    }
    if role.approved {
        return Ok(approved(&role));
    }
    // Also for where it counts: another file with these words may count for
    // more than the one that was shown.
    let confirm = format!("{}:{}", kind(role.place), role.digest);
    if args.confirm.as_ref() != Some(&confirm) {
        let mut value = json!({
            "role": role.name,
            "from": from(&role),
            "state": if args.confirm.is_some() { "changed_since" } else { "not_approved_yet" },
            "file": shown(&role.content),
            "confirm": confirm,
            "next": "Nothing is approved yet. If agents may do all of this, call again with `confirm`.",
        });
        if let Some(why) = &role.left_out {
            value["left_out"] = json!(plain(why));
        }
        if let Some(before) = &role.approved_before {
            let changes = changes(before, &role.content);
            value["changed_since_approved"] = changes.iter().map(|line| plain(line)).collect();
        }
        return Ok(value);
    }
    let request = Request::RoleApprove {
        project_root: place.project.clone(),
        name: role.name.clone(),
        digest: role.digest.clone(),
    };
    match daemon.ask(&request).await.map_err(failed)? {
        Response::Ok => {}
        other => return Err(unexpected("approving a role", &other).into()),
    }
    // It is approved, whether or not this can be read.
    let Ok(now) = find(&daemon, &place.project, &role.name).await else {
        let mut value = approved(&role);
        value["next"] = json!("definition_list says who approved it, which couldn't be read now.");
        return Ok(value);
    };
    Ok(approved(&now))
}

async fn find(daemon: &Daemon, project: &str, name: &str) -> Result<RoleInfo, Failure> {
    let request = Request::RoleList {
        project_root: project.to_owned(),
    };
    let roles = match daemon.ask(&request).await? {
        Response::RoleList { roles } => roles,
        other => return Err(unexpected("the roles", &other).into()),
    };
    let found = roles.into_iter().find(|role| role.name == name);
    found.ok_or_else(|| {
        let code = "ROLE_NOT_FOUND";
        Failure::new(code, format!("there is no role {name}"), next(code))
    })
}

/// A file as whoever approves it has to see it.
fn shown(content: &str) -> String {
    let lines = content.split('\n').map(plain);
    lines.collect::<Vec<_>>().join("\n")
}

fn kind(place: RolePlace) -> &'static str {
    match place {
        RolePlace::BuiltIn => "built_in",
        RolePlace::Machine => "machine",
        RolePlace::Project => "project",
    }
}

/// Where it is, which says for what an approval counts.
fn from(role: &RoleInfo) -> Value {
    let counts_in = match role.place {
        RolePlace::BuiltIn => return json!("built in"),
        RolePlace::Machine => "every project on this machine",
        RolePlace::Project => "this project",
    };
    json!({"file": role.path, "counts_in": counts_in})
}

fn approved(role: &RoleInfo) -> Value {
    let mut value = json!({"role": role.name, "from": from(role), "state": "approved"});
    by_an_agent(&mut value, role);
    value
}

/// Says in `row` which agent approved `role` while the person chose never to
/// be asked, and the level for their apps that they had set, if it allows more
/// now.
pub fn by_an_agent(row: &mut Value, role: &RoleInfo) {
    let Some(by) = &role.approved_by else {
        return;
    };
    let agent = by.agent_name.as_ref().unwrap_or(&by.agent);
    row["approved_by_agent"] = json!({"name": agent, "id": by.agent, "at": iso(by.at)});
    if let Some(had) = by.raised_from {
        row["computer_level_the_person_had_set"] = json!(had);
    }
}

/// `error` with what to do about it here.
fn failed(error: Error) -> Failure {
    let mut failure = Failure::from(error);
    let next = match failure.code.as_str() {
        PERSON_ONLY | ROLE_REFUSED => {
            "Don't try again or look for another way: tell the person the role's name. They can approve it in PurePoint, where they choose the role for a new agent. An agent may only while they have “Never ask me” on, which is theirs to choose, and only one without a role that they started in PurePoint on this machine, or that such an agent started."
        }
        "TIMEOUT" | "CONNECTION_LOST" | "DELIVERY_UNKNOWN" => {
            "It may have been done. Call again without `confirm`: that says whether it is approved."
        }
        "ROLE_CHANGED" => "Call again without `confirm` to see it as it is now.",
        _ => return failure,
    };
    failure.next = next.into();
    failure
}
