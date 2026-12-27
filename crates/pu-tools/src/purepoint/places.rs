//! What there is to work with: definitions, checks, projects and machines.

use std::time::Duration;

use pu_core::protocol::{Request, Response, SKILL_BUILTIN, SkillConflict, SkillInfo};
use pu_core::types::CommitCheckPhase;
use rmcp::schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::list::page;
use super::place::Place;
use super::{Failure, Outcome, READ_SIZE, Session, clip};
use crate::machines::{ask_all, everywhere, registered_projects};
use crate::ops::agent::unexpected;

/// How long the other machines have to answer.
const OTHERS: Duration = Duration::from_secs(5);

/// The most said of one definition in a list, in characters.
const ABOUT: usize = 300;

/// List what is saved to start agents from.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Definitions {
    /// Only this kind.
    kind: Option<Kind>,
    /// With `kind`: this one, in full.
    name: Option<String>,
    /// Name of the machine to ask. Default: the one you are on.
    machine: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// What an agent may do: `role` of agent_spawn.
    Roles,
    /// Saved prompts: `template` of agent_spawn.
    Templates,
    /// Agents set up under a name.
    Agents,
    /// Several agents started together by swarm_run.
    Swarms,
    /// Guides that every agent can load.
    Skills,
}

pub async fn definitions(session: Session, args: Definitions) -> Outcome {
    let place = session.place(args.machine.as_deref()).await?;
    if let Some(name) = args.name {
        let Some(kind) = args.kind else {
            return Err(Failure::new(
                "INVALID_ARGUMENT",
                "`name` takes `kind`",
                "Say which kind it is.",
            ));
        };
        return one(&place, kind, &name).await;
    }
    let mut value = json!({});
    for kind in [
        Kind::Roles,
        Kind::Templates,
        Kind::Agents,
        Kind::Swarms,
        Kind::Skills,
    ] {
        // The harness lists the skills itself.
        if args.kind.map_or(kind == Kind::Skills, |only| only != kind) {
            continue;
        }
        let (name, rows) = all(&place, kind).await?;
        value[name] = json!(rows);
    }
    if args.kind == Some(Kind::Skills) {
        let conflicts = skill_conflicts(&place).await?;
        if !conflicts.is_empty() {
            value["conflicts"] = json!(conflicts);
            value["next"] = json!(
                "Several skills have one name. Ask the person which to keep, then definition_change with `settle_skill`."
            );
        }
    }
    Ok(value)
}

async fn skills(place: &Place) -> Result<(Vec<SkillInfo>, Vec<SkillConflict>), Failure> {
    let request = Request::SkillsList {
        project_root: Some(place.project.clone()),
    };
    match place.daemon().ask(&request).await? {
        Response::SkillList { skills, conflicts } => Ok((skills, conflicts)),
        other => Err(unexpected("the skills", &other).into()),
    }
}

/// The names that several skills have, and where each copy is.
async fn skill_conflicts(place: &Place) -> Result<Vec<Value>, Failure> {
    let (_, conflicts) = skills(place).await?;
    let row = |it: &SkillConflict| {
        let copies = std::iter::once(&it.current).chain(&it.parked);
        let copies = copies.map(|copy| json!({"from": copy.source, "path": copy.path}));
        let mut copies: Vec<_> = copies.collect();
        if it.builtin {
            copies.push(json!({"from": SKILL_BUILTIN, "is": "PurePoint's own"}));
        }
        json!({"id": it.id, "name": it.name, "copies": copies})
    };
    Ok(conflicts.iter().map(row).collect())
}

async fn all(place: &Place, kind: Kind) -> Result<(&'static str, Vec<Value>), Failure> {
    let project_root = place.project.clone();
    let request = match kind {
        Kind::Roles => Request::RoleList { project_root },
        Kind::Templates => Request::ListTemplates { project_root },
        Kind::Agents => Request::ListAgentDefs { project_root },
        Kind::Swarms => Request::ListSwarmDefs { project_root },
        Kind::Skills => {
            let (skills, _) = skills(place).await?;
            let row = |it: &SkillInfo| {
                let about = clip(&it.description, ABOUT);
                json!({"name": it.name, "about": about, "of": it.scope})
            };
            return Ok(("skills", skills.iter().map(row).collect()));
        }
    };
    Ok(match place.daemon().ask(&request).await? {
        Response::RoleList { roles } => {
            let row = |found: &pu_core::protocol::RoleInfo| {
                let mut row = json!({"name": found.name});
                if let Some(role) = &found.role {
                    row["about"] = json!(clip(&role.description, ABOUT));
                    row["permissions"] = json!(role.permissions);
                    if let Some(commands) = &role.commands {
                        let commands = commands.iter().map(ToString::to_string);
                        row["commands"] = commands.collect();
                    }
                    if let Some(trust) = role.computer {
                        row["computer"] = json!(trust);
                    }
                    for (name, only) in [("apps", &role.apps), ("sites", &role.sites)] {
                        if let Some(only) = only {
                            row[name] = json!(only);
                        }
                    }
                }
                if let Some(problem) = &found.problem {
                    row["problem"] = json!(problem);
                } else if !found.approved {
                    row["not_approved"] = json!("only the person can approve it, in PurePoint");
                }
                row
            };
            ("roles", roles.iter().map(row).collect())
        }
        Response::TemplateList { templates } => {
            let row = |it: &pu_core::protocol::TemplateInfo| json!({"name": it.name, "about": clip(&it.description, ABOUT), "agent": it.agent, "vars": it.variables});
            ("templates", templates.iter().map(row).collect())
        }
        Response::AgentDefList { agent_defs } => {
            let row = |it: &pu_core::protocol::AgentDefInfo| {
                let mut row = json!({"name": it.name, "agent": it.agent_type});
                for (name, of) in [
                    ("template", &it.template),
                    ("role", &it.role),
                    ("command", &it.command),
                ] {
                    if let Some(of) = of {
                        row[name] = json!(of);
                    }
                }
                row
            };
            ("agents", agent_defs.iter().map(row).collect())
        }
        Response::SwarmDefList { swarm_defs } => {
            let row = |it: &pu_core::protocol::SwarmDefInfo| json!({"name": it.name, "worktrees": it.worktree_count, "agents": it.roster});
            ("swarms", swarm_defs.iter().map(row).collect())
        }
        other => return Err(unexpected("what is saved", &other).into()),
    })
}

async fn one(place: &Place, kind: Kind, name: &str) -> Outcome {
    let project_root = place.project.clone();
    let name = name.to_owned();
    let request = match kind {
        // A list says all there is of one.
        Kind::Roles => {
            let (_, rows) = all(place, kind).await?;
            let found = rows.into_iter().find(|row| row["name"] == json!(name));
            return found.ok_or_else(|| {
                Failure::new(
                    "ROLE_NOT_FOUND",
                    format!("there is no role {name}"),
                    "Call again without `name` for all of them.",
                )
            });
        }
        Kind::Templates => Request::GetTemplate {
            project_root,
            name,
            scope: None,
        },
        Kind::Agents => Request::GetAgentDef {
            project_root,
            name,
            scope: None,
        },
        Kind::Swarms => Request::GetSwarmDef {
            project_root,
            name,
            scope: None,
        },
        Kind::Skills => Request::SkillRead {
            name,
            project_root: Some(project_root),
        },
    };
    let answer = place.daemon().ask(&request).await?;
    let mut value = json!(answer);
    let Some(fields) = value.as_object_mut() else {
        return Err(unexpected("a definition", &answer).into());
    };
    fields.remove("type");
    fields.retain(|_, value| !value.is_null());
    for text in ["body", "inline_prompt", "content"] {
        if let Some(Value::String(text)) = fields.get_mut(text) {
            *text = clip(text, READ_SIZE);
        }
    }
    Ok(value)
}

/// List the project's checks.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Checks {}

pub async fn checks(session: Session, _: Checks) -> Outcome {
    let place = session.place(None).await?;
    let request = Request::CommitChecksGet {
        project_root: place.project.clone(),
    };
    match place.daemon().ask(&request).await? {
        Response::CommitChecks(checks) => Ok(json!(checks)),
        other => Err(unexpected("the checks", &other).into()),
    }
}

/// Turn a check on or off.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct ChangeCheck {
    when: When,
    /// The command, exactly as checks_list shows it.
    command: String,
    on: bool,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum When {
    BeforeCommit,
    BeforePush,
}

pub async fn change_check(session: Session, args: ChangeCheck) -> Outcome {
    let place = session.place(None).await?;
    let request = Request::CommitCheckSet {
        project_root: place.project.clone(),
        phase: match args.when {
            When::BeforeCommit => CommitCheckPhase::BeforeCommit,
            When::BeforePush => CommitCheckPhase::BeforePush,
        },
        command: args.command,
        enabled: args.on,
    };
    match place.daemon().ask(&request).await? {
        Response::CommitChecks(checks) => Ok(json!(checks)),
        other => Err(unexpected("the checks", &other).into()),
    }
}

/// List projects.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Projects {
    /// `next_cursor` of the page before.
    cursor: Option<String>,
}

pub async fn projects(session: Session, args: Projects) -> Outcome {
    let all = everywhere(&session.shared.socket).await?;
    let here = session.project().await.ok();
    let ask = |machine: crate::machines::Machine| async move {
        registered_projects(&machine.daemon).await
    };
    let (answers, unanswered) = ask_all(&all.machines, OTHERS, ask).await?;
    let mut rows = Vec::new();
    for (machine, projects) in answers {
        for project in projects {
            let mut row = json!({"name": project.name, "project": project.root});
            if !machine.local {
                row["machine"] = json!(machine.name);
            } else if here.as_ref() == Some(&project.root) {
                row["yours"] = json!(true);
            }
            if let Some(error) = project.error.filter(|_| !project.available) {
                row["error"] = json!(error);
            }
            let first = if machine.local { "" } else { &machine.name };
            rows.push((format!("{first}\n{}\n{}", project.name, project.root), row));
        }
    }
    let mut value = page("projects", rows, args.cursor);
    if !unanswered.is_empty() {
        let missing = unanswered.iter().map(|one| one.line());
        value["not_shown"] = missing.collect();
    }
    Ok(value)
}

/// List machines.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Machines {}

pub async fn machines(session: Session, _: Machines) -> Outcome {
    let all = everywhere(&session.shared.socket).await?;
    let ask = |machine: crate::machines::Machine| async move {
        let (stats, health) = tokio::join!(
            machine.daemon.ask(&Request::MachineStats),
            machine.daemon.ask(&Request::Health)
        );
        match stats? {
            // An older one may not say how its daemon is.
            Response::MachineStats(stats) => Ok((stats, health.ok())),
            other => Err(unexpected("how busy it is", &other)),
        }
    };
    // Where this chat's project is, when it has one.
    let places = async {
        let project_root = session.project().await.ok()?;
        let request = Request::ProjectLocations { project_root };
        let here = crate::Route::here(&session.shared.socket).daemon();
        match here.ask(&request).await.ok()? {
            Response::ProjectLocations(report) => Some(report.locations),
            _ => None,
        }
    };
    let (answers, places) = tokio::join!(ask_all(&all.machines, OTHERS, ask), places);
    let (answers, unanswered) = answers?;
    let places = places.unwrap_or_default();
    let gigabytes = |bytes: u64| bytes / (1 << 30);
    let mut rows = Vec::new();
    for (machine, (stats, health)) in &answers {
        let mut row = json!({
            "machine": if machine.local { "local" } else { &*machine.name },
            "cpus": stats.cpu_count,
            "load_average": (stats.load_1m * 10.0).round() / 10.0,
            "memory_gb": gigabytes(stats.mem_total_bytes),
            "memory_free_gb": gigabytes(stats.mem_total_bytes.saturating_sub(stats.mem_used_bytes)),
            "disk_free_gb": gigabytes(stats.disk_free_bytes),
            "agents_running": stats.agents_running,
            "heavy_builds": stats.heavy_builds_running,
            "can_run": stats.agent_clis.iter().filter(|cli| cli.installed)
                .map(|cli| &cli.name).collect::<Vec<_>>(),
        });
        if machine.local {
            row["name"] = json!(machine.name);
        }
        if let Some(os) = &stats.os {
            row["os"] = json!(os);
        }
        if let Some(Response::HealthReport {
            daemon_version,
            uptime_seconds,
            machine_identity_error,
            ..
        }) = health
        {
            row["purepoint"] = json!(daemon_version);
            row["up_hours"] = json!(uptime_seconds / 3600);
            if let Some(problem) = machine_identity_error {
                row["problem"] = json!(problem);
            }
        }
        if stats.on_battery == Some(true) {
            row["on_battery"] = json!(true);
        }
        let it = |key: &str| {
            machine.member_id.as_deref() == Some(key) || (machine.local && key == "local")
        };
        let place = places.iter().find(|place| it(&place.key));
        if let Some(checkout) = place.and_then(|place| place.checkout.as_ref()) {
            row["project"] = json!(checkout);
        }
        rows.push(row);
    }
    let mut value = json!({"machines": rows});
    if !unanswered.is_empty() {
        let missing = unanswered.iter().map(|one| one.line());
        value["not_shown"] = missing.collect();
    }
    Ok(value)
}
