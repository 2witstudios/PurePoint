//! What the commands show of every machine they cover (`pu_tools::machines`
//! asks them): one project's checkouts together, and each row's machine.

use std::path::Path;

use pu_core::protocol::{Request, Response};
use serde_json::{Map, Value, json};

pub use pu_tools::machines::{
    Covered, Machine, Pick, Unanswered, VIEW_WAIT, ask_all, ask_each, everywhere, inventory,
    not_a_project, wait,
};

use super::machine_view::{self, MachineProject};
use crate::address;
use crate::error::CliError;

/// The machines this invocation covers: every one, or the one it names.
pub async fn covered(socket: &Path) -> Result<Covered, CliError> {
    pu_tools::machines::covered(socket, &address::reach(socket)).await
}

/// What `--project` picks. A project no other machine can have leaves this
/// machine alone in `covered`.
pub async fn pick(covered: &mut Covered) -> Result<Pick, CliError> {
    pu_tools::machines::pick(covered, super::explicit_project()).await
}

pub fn unanswered_json(unanswered: &[Unanswered]) -> Value {
    unanswered.iter().map(Unanswered::json).collect()
}

/// The machines that didn't answer, after a view's text.
pub fn print_unanswered(unanswered: &[Unanswered]) {
    if !unanswered.is_empty() {
        println!("\nNot shown, because they couldn't be asked:");
    }
    for machine in unanswered {
        println!("  {}", machine.line());
    }
}

/// One machine's copy of a project, and its answer.
#[derive(Debug)]
pub struct Checkout {
    pub machine: Machine,
    pub project: MachineProject,
    pub answer: Result<Response, CliError>,
}

/// What a view asks each project.
#[derive(Clone)]
pub struct Question<F> {
    pub request: F,
    /// The answer of a project with no agents or worktrees, which another
    /// machine isn't asked for.
    pub nothing: Response,
}

/// Ask each project of `machine` that `pick` takes.
pub async fn checkouts<F: Fn(&str) -> Request>(
    machine: &Machine,
    projects: Vec<MachineProject>,
    pick: &Pick,
    question: &Question<F>,
) -> Vec<Checkout> {
    let projects: Vec<_> = projects
        .into_iter()
        .filter(|project| pick.takes(machine, project))
        .collect();
    let to_ask: Vec<_> = projects
        .iter()
        .filter(|project| project.available && (machine.local || !project.empty))
        .cloned()
        .collect();
    let mut answers: std::collections::HashMap<_, _> =
        machine_view::fan_out(&machine.daemon, &to_ask, &question.request)
            .await
            .into_iter()
            .collect();
    let answer = |project: &MachineProject| match answers.remove(&project.root) {
        Some(answer) => answer,
        None if project.available => Ok(question.nothing.clone()),
        None => Err(CliError::Other(
            project
                .error
                .clone()
                .unwrap_or_else(|| "project unavailable".into()),
        )),
    };
    let answers: Vec<_> = projects.iter().map(answer).collect();
    projects
        .into_iter()
        .zip(answers)
        .map(|(project, answer)| Checkout {
            machine: machine.clone(),
            project,
            answer,
        })
        .collect()
}

/// Every project's answer, from every machine.
pub struct View {
    pub checkouts: Vec<Checkout>,
    pub unanswered: Vec<Unanswered>,
    pub several: bool,
}

/// Ask every covered project `question`.
pub async fn view<F>(
    socket: &Path,
    timeout: Option<u64>,
    question: Question<F>,
) -> Result<View, CliError>
where
    F: Fn(&str) -> Request + Clone + Send + Sync + 'static,
{
    let mut covered = covered(socket).await?;
    let pick = pick(&mut covered).await?;
    if let Pick::Only(root) = &pick {
        return only(&covered.machines[0], root, &question).await;
    }
    let (answered, unanswered) = ask_all(&covered.machines, wait(timeout), |machine| {
        let (pick, question) = (pick.clone(), question.clone());
        async move {
            let projects = machine_view::registered_projects(&machine.daemon).await?;
            Ok(checkouts(&machine, projects, &pick, &question).await)
        }
    })
    .await?;
    let mut checkouts: Vec<_> = answered.into_iter().flat_map(|(_, found)| found).collect();
    let wanted = pick.narrow(checkouts.iter().map(|checkout| &checkout.project));
    checkouts.retain(|checkout| wanted(&checkout.project));
    if let Pick::Elsewhere(root) = &pick
        && checkouts.is_empty()
    {
        if Path::new(root).is_dir() {
            return only(&covered.machines[0], root, &question).await;
        }
        return Err(not_a_project(root, &unanswered));
    }
    Ok(View {
        checkouts,
        unanswered,
        several: covered.several(),
    })
}

/// One project on one machine, registered or not.
pub async fn only<F: Fn(&str) -> Request>(
    machine: &Machine,
    root: &str,
    question: &Question<F>,
) -> Result<View, CliError> {
    let answer = machine.daemon.ask(&(question.request)(root)).await?;
    Ok(View {
        checkouts: vec![Checkout {
            machine: machine.clone(),
            project: MachineProject::unlisted(root),
            answer: Ok(answer),
        }],
        unanswered: Vec::new(),
        several: false,
    })
}

impl View {
    pub fn projects(&self) -> Vec<Project<'_>> {
        join(self.checkouts.iter(), self.several)
    }

    /// The rows of a view narrowed with `--project`, as one project's.
    /// Fails when no machine could read it.
    pub fn one_project(&mut self) -> Result<Map<String, Value>, CliError> {
        let rows = rows_of(self.checkouts.iter());
        match rows {
            Some(rows) => Ok(rows),
            None => Err(self
                .checkouts
                .drain(..)
                .find_map(|checkout| checkout.answer.err())
                .unwrap_or_else(|| CliError::Other("no project".into()))),
        }
    }

    /// The fields each JSON view of one project adds to its rows.
    pub fn add_json(&self, value: &mut Value) {
        if value.get("remote_key").is_none() {
            value["remote_key"] = json!(
                self.checkouts
                    .iter()
                    .find_map(|checkout| checkout.project.remote_key.as_ref())
            );
        }
        value["checkouts"] = self.checkouts.iter().map(Checkout::json).collect();
        value["unanswered"] = unanswered_json(&self.unanswered);
    }

    /// Print every project under its name, each machine's part with `body`.
    pub fn print(
        &self,
        body: impl Fn(&Response) -> Result<bool, CliError>,
        nothing: &str,
        more: impl Fn(&Checkout),
    ) -> Result<(), CliError> {
        use owo_colors::OwoColorize as _;
        for project in self.projects() {
            let first = project.checkouts[0];
            let one = project.checkouts.len() == 1;
            println!();
            if !self.several {
                println!("{} {}", first.name().bold(), first.project.root.dimmed());
            } else if one {
                println!(
                    "{} {} on {}",
                    first.name().bold(),
                    first.project.root.dimmed(),
                    first.machine.shown().bold()
                );
            } else {
                println!("{}", first.name().bold());
            }
            for checkout in &project.checkouts {
                if !one {
                    println!(
                        "on {} {}",
                        checkout.machine.shown().bold(),
                        checkout.project.root.dimmed()
                    );
                }
                match &checkout.answer {
                    Ok(answer) => {
                        if !body(answer)? {
                            println!("{}", nothing.dimmed());
                        }
                    }
                    Err(error) => println!("{} {error}", "unavailable:".red().bold()),
                }
                more(checkout);
            }
        }
        Ok(())
    }
}

impl Checkout {
    fn name(&self) -> &str {
        &self.project.name
    }

    fn json(&self) -> Value {
        json!({
            "machine": self.machine.json(),
            "project_root": self.project.root,
            "available": self.answer.is_ok(),
            "error": self.answer.as_ref().err().map(ToString::to_string),
        })
    }
}

/// One project: every machine's copy of a repository.
pub struct Project<'a> {
    pub checkouts: Vec<&'a Checkout>,
}

/// Checkouts of one repository are one project; one with no remote stays by
/// itself. Alone, a machine's own checkouts are listed as it lists them.
pub fn join<'a>(checkouts: impl Iterator<Item = &'a Checkout>, several: bool) -> Vec<Project<'a>> {
    let mut projects: Vec<Project<'a>> = Vec::new();
    for checkout in checkouts {
        let key = checkout.project.remote_key.as_ref().filter(|_| several);
        let joined = key.and_then(|key| {
            projects
                .iter_mut()
                .find(|project| project.checkouts[0].project.remote_key.as_ref() == Some(key))
        });
        match joined {
            Some(project) => project.checkouts.push(checkout),
            None => projects.push(Project {
                checkouts: vec![checkout],
            }),
        }
    }
    projects
}

impl Project<'_> {
    /// What every JSON view says of a project. `project_root` and `name` are
    /// this machine's when it has the project.
    pub fn json(&self) -> Value {
        let first = self.checkouts[0];
        let mut value = json!({
            "project_root": first.project.root,
            "name": first.project.name,
            "remote_key": first.project.remote_key,
            "checkouts": self.checkouts.iter().map(|checkout| checkout.json()).collect::<Value>(),
        });
        let errors: Vec<_> = self
            .checkouts
            .iter()
            .filter_map(|checkout| {
                let error = checkout.answer.as_ref().err()?;
                Some(if self.checkouts.len() == 1 {
                    error.to_string()
                } else {
                    format!("{}: {error}", checkout.machine.shown())
                })
            })
            .collect();
        if !errors.is_empty() {
            value["error"] = json!(errors.join("; "));
        }
        value
    }

    /// Every machine's rows together; `None` when none could be read.
    pub fn rows(&self) -> Option<Map<String, Value>> {
        rows_of(self.checkouts.iter().copied())
    }
}

/// The answers' lists put together, each row naming its machine and root.
fn rows_of<'a>(checkouts: impl Iterator<Item = &'a Checkout>) -> Option<Map<String, Value>> {
    let mut all: Option<Map<String, Value>> = None;
    for checkout in checkouts {
        let Some(Value::Object(answer)) = checkout
            .answer
            .as_ref()
            .ok()
            .and_then(|answer| serde_json::to_value(answer).ok())
        else {
            continue;
        };
        let all = all.get_or_insert_default();
        for (field, value) in answer {
            let Value::Array(mut rows) = value else {
                all.entry(field).or_insert(value);
                continue;
            };
            for row in &mut rows {
                tag(row, &checkout.machine, Some(&checkout.project.root));
                // A worktree's own agents, by ID or in a list.
                match row.get_mut("agents") {
                    Some(Value::Object(agents)) => agents.values_mut().for_each(|agent| {
                        tag(agent, &checkout.machine, Some(&checkout.project.root))
                    }),
                    Some(Value::Array(agents)) => agents.iter_mut().for_each(|agent| {
                        tag(agent, &checkout.machine, Some(&checkout.project.root))
                    }),
                    _ => {}
                }
            }
            match all.entry(field).or_insert_with(|| json!([])) {
                Value::Array(list) => list.append(&mut rows),
                other => *other = Value::Array(rows),
            }
        }
    }
    all
}

/// Name a row's machine and, unless it says so itself, its project's root.
pub fn tag(row: &mut Value, machine: &Machine, root: Option<&str>) {
    let Some(row) = row.as_object_mut() else {
        return;
    };
    row.insert("machine".into(), machine.json());
    if let Some(root) = root {
        row.entry("project_root").or_insert_with(|| json!(root));
    }
}

#[cfg(test)]
#[path = "machines_tests.rs"]
pub mod tests;
