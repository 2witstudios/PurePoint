//! `definition_change`: what is saved to start agents from, and which copy of
//! a skill agents use.

use pu_core::protocol::{Request, Response, SwarmRosterEntryPayload};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::json;

use super::automate::{Wanted, draft};
use super::place::Place;
use super::{Failure, Outcome, Session};
use crate::Error;
use crate::ops::agent::unexpected;

/// Change what is saved.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Change {
    action: Action,
    /// For `save` and `delete`.
    kind: Option<Kind>,
    /// Its name. For `settle_skill`: the skill's `id` in definition_list.
    name: String,
    /// It is the person's, for every project, instead of this project's.
    #[serde(default)]
    all_projects: bool,
    /// Name of the machine that has it. Default: the one you are on.
    machine: Option<String>,
    /// What it is for. Not for an agent or swarm.
    about: Option<String>,
    /// What the agent is told. In a template, `{{NAME}}` is filled in when an
    /// agent is started from it.
    prompt: Option<String>,
    /// For a template or agent: the program that runs it, such as `claude`.
    agent: Option<String>,
    /// For a template or agent: a command for a terminal instead.
    command: Option<String>,
    /// For an agent: the template it gets its prompt from.
    template: Option<String>,
    /// For an agent: its role. `full` takes its limits away.
    role: Option<String>,
    /// For an agent: words to find it by.
    tags: Option<Vec<String>>,
    /// For a swarm: who is in each of its worktrees.
    agents: Option<Vec<Member>>,
    /// For a swarm: how many worktrees. Default: 1.
    worktrees: Option<u32>,
    /// For a swarm: what they are called. `{index}` is the worktree's number.
    worktree_name: Option<String>,
    /// For a swarm: also a terminal in each.
    terminal: Option<bool>,
    /// For a trigger preset.
    triggers: Option<Vec<Wanted>>,
    /// For `settle_skill`: the `from` of the copy to keep.
    keep: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Add it, or change it: what you don't give stays.
    Save,
    Delete,
    /// Two skills have one name: keep one of them for every agent. The others
    /// are deleted.
    SettleSkill,
}

#[derive(Clone, Copy, PartialEq, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Template,
    Agent,
    Swarm,
    TriggerPreset,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Member {
    /// The name of a saved agent.
    agent: String,
    /// How many. Default: 1.
    count: Option<u32>,
}

fn wrong(message: impl Into<String>, next: &str) -> Failure {
    Failure::new("INVALID_ARGUMENT", message, next)
}

fn missing(field: &str) -> Failure {
    wrong(format!("this takes `{field}`"), "Add it and call again.")
}

/// Where a definition is kept, as the daemon calls it.
fn scope(all_projects: bool) -> &'static str {
    if all_projects { "global" } else { "local" }
}

impl Change {
    /// What was given that `kind` has no place for.
    fn stray(&self, kind: Option<Kind>) -> Option<&'static str> {
        use Kind::{Agent, Swarm, Template, TriggerPreset};
        let fields: [(&str, bool, &[Kind]); 11] = [
            ("about", self.about.is_some(), &[Template, TriggerPreset]),
            ("prompt", self.prompt.is_some(), &[Template, Agent]),
            ("agent", self.agent.is_some(), &[Template, Agent]),
            ("command", self.command.is_some(), &[Template, Agent]),
            ("template", self.template.is_some(), &[Agent]),
            ("role", self.role.is_some(), &[Agent]),
            ("tags", self.tags.is_some(), &[Agent]),
            ("agents", self.agents.is_some(), &[Swarm]),
            (
                "worktrees",
                self.worktrees.is_some() || self.worktree_name.is_some(),
                &[Swarm],
            ),
            ("terminal", self.terminal.is_some(), &[Swarm]),
            ("triggers", self.triggers.is_some(), &[TriggerPreset]),
        ];
        let takes = |kinds: &[Kind]| kind.is_some_and(|kind| kinds.contains(&kind));
        let mut stray = fields.iter().filter(|(_, given, of)| *given && !takes(of));
        stray.next().map(|(name, ..)| *name)
    }
}

pub async fn change(session: Session, args: Change) -> Outcome {
    let kind = match args.action {
        Action::Save => Some(args.kind.ok_or_else(|| missing("kind"))?),
        Action::Delete | Action::SettleSkill => None,
    };
    let keeps = args.keep.is_some() && args.action != Action::SettleSkill;
    if let Some(field) = args.stray(kind).or(keeps.then_some("keep")) {
        return Err(wrong(
            format!("`{field}` doesn't go with this action and kind"),
            "Leave it out.",
        ));
    }
    let place = session.place(args.machine.as_deref()).await?;
    let name = args.name.clone();
    let (request, state) = match args.action {
        Action::SettleSkill => {
            let keep = args.keep.ok_or_else(|| missing("keep"))?;
            let id = name.clone();
            (Request::SkillResolveConflict { id, keep }, "settled")
        }
        Action::Delete => {
            let kind = args.kind.ok_or_else(|| missing("kind"))?;
            let scope = scope(args.all_projects);
            // The daemon says Ok to deleting one that isn't there.
            if saved(&place, kind, &name, scope).await?.is_none() {
                let for_all =
                    !args.all_projects && saved(&place, kind, &name, "global").await?.is_some();
                return Err(not_there(&name, for_all));
            }
            (delete(kind, &place, &name, scope), "deleted")
        }
        Action::Save => {
            let kind = args.kind.ok_or_else(|| missing("kind"))?;
            if args.all_projects && saved(&place, kind, &name, "local").await?.is_some() {
                session.note("this project has one of its own with that name, which is used here instead of the person's");
            }
            let before = saved(&place, kind, &name, scope(args.all_projects)).await?;
            let state = if before.is_some() { "changed" } else { "added" };
            (save(kind, &place, args, before)?, state)
        }
    };
    match place.daemon().ask(&request).await? {
        Response::Ok | Response::SkillList { .. } => Ok(json!({"name": name, "state": state})),
        other => Err(unexpected("saving it", &other).into()),
    }
}

fn not_there(name: &str, for_all: bool) -> Failure {
    match for_all {
        true => wrong(
            format!("{name} isn't this project's but the person's, for every project"),
            "Call again with `all_projects` if they want it gone everywhere.",
        ),
        false => Failure::new(
            "NOT_FOUND",
            format!("there is no {name}"),
            "definition_list shows what is saved.",
        ),
    }
}

/// The one called `name` in `scope`, also when the project hides the person's
/// behind one of its own.
async fn saved(
    place: &Place,
    kind: Kind,
    name: &str,
    scope: &str,
) -> Result<Option<Response>, Failure> {
    let project_root = place.project.clone();
    let name = name.to_owned();
    let from = Some(scope.to_owned());
    let request = match kind {
        Kind::Template => Request::GetTemplate {
            project_root,
            name,
            scope: from,
        },
        Kind::Agent => Request::GetAgentDef {
            project_root,
            name,
            scope: from,
        },
        Kind::Swarm => Request::GetSwarmDef {
            project_root,
            name,
            scope: from,
        },
        Kind::TriggerPreset => Request::GetTriggerPreset {
            project_root,
            name,
            scope: from,
        },
    };
    match place.daemon().ask(&request).await {
        Ok(answer) if scope_of(&answer) == Some(scope) => Ok(Some(answer)),
        // A daemon from before `scope` gives the one the project uses. The
        // person's means the project has none; the project's hides whether
        // the person has one.
        Ok(_) if scope == "local" => Ok(None),
        Ok(_) => Err(Failure::new(
            "NOT_SUPPORTED",
            "that machine's PurePoint is too old to change one for every project that this project has one of its own of",
            "Tell the person to update PurePoint there.",
        )),
        Err(Error::DaemonError { code, .. }) if code.ends_with("NOT_FOUND") => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn scope_of(saved: &Response) -> Option<&str> {
    match saved {
        Response::TemplateDetail { source, .. } => Some(source),
        Response::AgentDefDetail { scope, .. } | Response::SwarmDefDetail { scope, .. } => {
            Some(scope)
        }
        Response::TriggerPreset { preset } => Some(&preset.scope),
        _ => None,
    }
}

fn delete(kind: Kind, place: &Place, name: &str, scope: &str) -> Request {
    let project_root = place.project.clone();
    let (name, scope) = (name.to_owned(), scope.to_owned());
    match kind {
        Kind::Template => Request::DeleteTemplate {
            project_root,
            name,
            scope,
        },
        Kind::Agent => Request::DeleteAgentDef {
            project_root,
            name,
            scope,
        },
        Kind::Swarm => Request::DeleteSwarmDef {
            project_root,
            name,
            scope,
        },
        Kind::TriggerPreset => Request::DeleteTriggerPreset {
            project_root,
            name,
            scope,
        },
    }
}

/// `args` over what was saved `before`. An empty text takes away what may be
/// missing.
fn save(
    kind: Kind,
    place: &Place,
    args: Change,
    before: Option<Response>,
) -> Result<Request, Failure> {
    let project_root = place.project.clone();
    let scope = scope(args.all_projects).to_owned();
    let name = args.name;
    let or = |new: Option<String>, old: Option<String>| new.or(old).filter(|text| !text.is_empty());
    Ok(match kind {
        Kind::Template => {
            let (description, agent, body, command) = match before {
                Some(Response::TemplateDetail {
                    description,
                    agent,
                    body,
                    command,
                    ..
                }) => (Some(description), Some(agent), Some(body), command),
                _ => (None, None, None, None),
            };
            let command = or(args.command, command);
            let body = args.prompt.or(body);
            Request::SaveTemplate {
                project_root,
                name,
                scope,
                description: args.about.or(description).unwrap_or_default(),
                // A saved one may name none: the project's agent runs it.
                agent: args.agent.or(agent).unwrap_or_else(|| "claude".into()),
                body: match command {
                    Some(_) => body.unwrap_or_default(),
                    None => body.ok_or_else(|| missing("prompt"))?,
                },
                command,
            }
        }
        Kind::Agent => {
            let old = match before {
                Some(Response::AgentDefDetail {
                    agent_type,
                    template,
                    inline_prompt,
                    tags,
                    available_in_command_dialog,
                    icon,
                    command,
                    role,
                    ..
                }) => Some((
                    (agent_type, template, inline_prompt),
                    (tags, available_in_command_dialog, icon),
                    (command, role),
                )),
                _ => None,
            };
            let ((agent, template, prompt), (tags, listed, icon), (command, role)) = match old {
                Some(((agent, template, prompt), rest, more)) => {
                    ((Some(agent), template, prompt), rest, more)
                }
                None => ((None, None, None), (Vec::new(), true, None), (None, None)),
            };
            // One takes the place of the other.
            let template = template.filter(|_| args.prompt.is_none());
            let prompt = prompt.filter(|_| args.template.is_none());
            Request::SaveAgentDef {
                project_root,
                name,
                scope,
                agent_type: or(args.agent, agent).ok_or_else(|| missing("agent"))?,
                template: or(args.template, template),
                inline_prompt: or(args.prompt, prompt),
                tags: args.tags.unwrap_or(tags),
                available_in_command_dialog: listed,
                icon,
                command: or(args.command, command),
                role: or(args.role, role),
            }
        }
        Kind::Swarm => {
            let (count, called, roster, terminal) = match before {
                Some(Response::SwarmDefDetail {
                    worktree_count,
                    worktree_template,
                    roster,
                    include_terminal,
                    ..
                }) => (
                    worktree_count,
                    worktree_template,
                    Some(roster),
                    include_terminal,
                ),
                _ => (1, String::new(), None, false),
            };
            let given = args.agents.map(|agents| {
                let member = |it: Member| SwarmRosterEntryPayload {
                    // Only the apps show it.
                    role: it.agent.clone(),
                    agent_def: it.agent,
                    quantity: it.count.unwrap_or(1),
                };
                agents.into_iter().map(member).collect()
            });
            Request::SaveSwarmDef {
                project_root,
                name,
                scope,
                worktree_count: args.worktrees.unwrap_or(count),
                worktree_template: args.worktree_name.unwrap_or(called),
                roster: given.or(roster).ok_or_else(|| missing("agents"))?,
                include_terminal: args.terminal.unwrap_or(terminal),
            }
        }
        Kind::TriggerPreset => {
            let (description, triggers) = match before {
                Some(Response::TriggerPreset { preset }) => {
                    (Some(preset.description), Some(preset.triggers))
                }
                _ => (None, None),
            };
            let given = args.triggers.map(|given| given.into_iter().map(draft));
            let given = given.map(Iterator::collect).transpose()?;
            Request::SaveTriggerPreset {
                project_root,
                name,
                scope,
                description: args.about.or(description).unwrap_or_default(),
                triggers: given.or(triggers).ok_or_else(|| missing("triggers"))?,
            }
        }
    })
}
