//! What a bulk removal left on the other machines. `clean --all`,
//! `kill --all` and `bench --all` act on one machine; afterwards they say what
//! the project still has elsewhere. Only information: it is asked once the
//! removal is done, and nothing here can fail it.

use std::path::Path;

use pu_core::protocol::{AgentQueryState, InventoryKind, InventoryReport, Response};
use pu_core::worktree_layout::same_dir;
use serde_json::{Value, json};

use super::machines::{self, Machine, Unanswered};
use crate::error::CliError;
use crate::{address, output};

/// What the command acted on.
#[derive(Debug, Clone, Copy)]
pub enum What {
    /// `kill --all`
    Agents { include_root: bool },
    /// `bench --all`
    Running,
    /// `clean --all`
    Worktrees { local_only: bool },
}

impl What {
    fn kind(self) -> InventoryKind {
        match self {
            Self::Worktrees { .. } => InventoryKind::Worktrees,
            _ => InventoryKind::Agents,
        }
    }

    fn noun(self, count: usize) -> &'static str {
        match (self, count) {
            (Self::Worktrees { .. }, 1) => "worktree",
            (Self::Worktrees { .. }, _) => "worktrees",
            (_, 1) => "agent",
            _ => "agents",
        }
    }

    /// The same command, as typed after `pu --machine … --project …`.
    fn command(self) -> &'static str {
        match self {
            Self::Agents { include_root: true } => "kill --all --include-root",
            Self::Agents { .. } => "kill --all",
            Self::Running => "bench --all",
            Self::Worktrees { local_only: true } => "clean --all --local-only",
            Self::Worktrees { .. } => "clean --all",
        }
    }

    /// The IDs it would act on in `root`.
    fn ids(self, report: &InventoryReport, root: &str) -> Vec<String> {
        if let Self::Worktrees { .. } = self {
            return report
                .worktrees
                .iter()
                .filter(|worktree| worktree.project_root == root)
                .map(|worktree| worktree.id.clone())
                .collect();
        }
        report
            .agents
            .iter()
            .filter(|agent| agent.project_root.as_deref() == Some(root))
            .filter(|agent| match self {
                Self::Agents { include_root } => include_root || agent.worktree_id.is_some(),
                _ => agent.state == AgentQueryState::Running,
            })
            .map(|agent| agent.id.clone())
            .collect()
    }
}

/// One machine's checkout with something left in it.
#[derive(Debug)]
struct Left {
    machine: Machine,
    project_root: String,
    ids: Vec<String>,
}

#[derive(Debug, Default)]
struct Elsewhere {
    left: Vec<Left>,
    unanswered: Vec<Unanswered>,
}

/// What the project at `root`, on the machine the command acted on, still has
/// on the others. A project with no remote is only there.
async fn find(socket: &Path, root: &str, what: What) -> Result<Elsewhere, CliError> {
    let mut found = Elsewhere::default();
    if !address::has_membership(socket) {
        return Ok(found);
    }
    let mut machines = machines::everywhere(socket).await?.machines;
    let acted_on = address::routed_member().map(|(member_id, _)| member_id);
    let acted_on = machines
        .iter()
        .position(|machine| match acted_on {
            Some(id) => machine.member_id.as_deref() == Some(id),
            None => machine.local,
        })
        .ok_or_else(|| CliError::Other("this machine is not in its own mesh".into()))?;
    let acted_on = machines.remove(acted_on).within(machines::VIEW_WAIT);
    let key = super::machine_view::registered_projects(&acted_on.daemon)
        .await?
        .into_iter()
        .find(|project| project.root == root || (acted_on.local && same_dir(&project.root, root)))
        .and_then(|project| project.remote_key);
    let Some(key) = key else {
        return Ok(found);
    };
    let mut asked = machines::ask_each(&machines, machines::VIEW_WAIT, |machine| async move {
        // Also when it is the only other one.
        let daemon = machine.within(machines::VIEW_WAIT).daemon;
        machines::inventory(&daemon, None, what.kind(), None).await
    });
    let mut answers: Vec<_> = machines.iter().map(|_| None).collect();
    while let Some(done) = asked.join_next().await {
        if let Ok((index, answer)) = done {
            answers[index] = Some(answer);
        }
    }
    for (machine, answer) in machines.into_iter().zip(answers) {
        let answer = answer.unwrap_or_else(|| Err(CliError::Other("the call failed".into())));
        let report = match answer {
            Ok(report) => report,
            Err(error) => {
                found.unanswered.push(Unanswered::new(machine, &error));
                continue;
            }
        };
        for project in &report.projects {
            if project.identity.remote_key.as_ref() != Some(&key) {
                continue;
            }
            let ids = what.ids(&report, &project.project_root);
            if !ids.is_empty() {
                found.left.push(Left {
                    machine: machine.clone(),
                    project_root: project.project_root.clone(),
                    ids,
                });
            }
        }
    }
    Ok(found)
}

impl Elsewhere {
    fn lines(&self, what: What) -> Vec<String> {
        let mut lines = Vec::new();
        for left in &self.left {
            let name = &left.machine.shown();
            lines.push(format!(
                "Left on {name}: {} {} ({}). To include them: pu --machine {} --project {} {}",
                left.ids.len(),
                what.noun(left.ids.len()),
                left.ids.join(", "),
                quoted(name),
                quoted(&left.project_root),
                what.command(),
            ));
        }
        for machine in &self.unanswered {
            lines.push(format!("Not checked for more: {}", machine.line()));
        }
        lines
    }

    fn add_json(&self, what: What, value: &mut Value) {
        let ids = match what {
            What::Worktrees { .. } => "worktrees",
            _ => "agents",
        };
        value["left_elsewhere"] = self
            .left
            .iter()
            .map(|left| {
                json!({
                    "machine": left.machine.json(),
                    "project_root": left.project_root,
                    ids: left.ids,
                })
            })
            .collect();
        value["unanswered"] = machines::unanswered_json(&self.unanswered);
    }
}

/// `text` as one word of a shell command.
fn quoted(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-:".contains(c);
    if !text.is_empty() && text.chars().all(plain) {
        text.into()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

/// Say what is left elsewhere: on stderr with `--json`, whose output is the
/// removals alone.
pub async fn note(socket: &Path, root: &str, what: What, json: bool) {
    let lines = match find(socket, root, what).await {
        Ok(found) => found.lines(what),
        Err(error) => vec![format!("Other machines weren't checked for more: {error}")],
    };
    for line in lines {
        if json {
            eprintln!("{line}");
        } else {
            println!("{line}");
        }
    }
}

/// Print a bulk removal's result, then what it left elsewhere.
pub async fn print_with(
    socket: &Path,
    result: &Response,
    root: &str,
    what: What,
    json: bool,
) -> Result<(), CliError> {
    if !json {
        output::print_response(result, false)?;
        note(socket, root, what, false).await;
        return Ok(());
    }
    let found = find(socket, root, what).await.unwrap_or_else(|error| {
        eprintln!("Other machines weren't checked for more: {error}");
        Elsewhere::default()
    });
    let mut value = serde_json::to_value(result)?;
    found.add_json(what, &mut value);
    address::add_machine(&mut value);
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_root_with_spaces_should_print_a_command_that_can_be_pasted() {
        let left = Elsewhere {
            left: vec![Left {
                machine: machines::tests::machine("mini", false),
                project_root: "/work/it's here".into(),
                ids: vec!["wt-a".into(), "wt-b".into()],
            }],
            unanswered: vec![],
        };
        assert_eq!(
            left.lines(What::Worktrees { local_only: true }),
            [
                r"Left on mini: 2 worktrees (wt-a, wt-b). To include them: pu --machine mini --project '/work/it'\''s here' clean --all --local-only"
            ]
        );
    }
}
