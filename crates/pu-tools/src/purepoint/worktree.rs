//! `worktree_diff` and `worktree_remove`.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use pu_core::mesh::machine_address::IdKind;
use pu_core::protocol::{
    AgreedLoss, ChangedFile, HostBranch, InventoryKind, Request, Response, WorktreeChanges,
};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};

use super::list::page;
use super::{Failure, Found, Outcome, READ_SIZE, Session};
use crate::Error;
use crate::machines::Reach;
use crate::ops::agent::unexpected;
use crate::ops::list::list;

/// Files named in what would be lost.
const NAMED: usize = 20;

/// See what changed in a worktree.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Diff {
    /// Worktree ID.
    worktree: String,
    /// The patch of this file, by its path in the list.
    file: Option<String>,
    /// `next_line` of an earlier part of the patch.
    #[schemars(range(min = 1))]
    from_line: Option<usize>,
    /// `next_cursor` of the page before.
    cursor: Option<String>,
}

pub async fn diff(session: Session, args: Diff) -> Outcome {
    let found = session.find(&args.worktree, IdKind::Worktree, None, false);
    let found = found.await?;
    let changes = changes(&found, args.file.clone()).await?;
    let mut value = match (&args.file, &changes.patch) {
        (Some(file), Some(patch)) => {
            let mut part = part(patch, args.from_line.unwrap_or(1));
            part["file"] = json!(file);
            part
        }
        _ => {
            let added: u64 = changes.files.iter().filter_map(|file| file.added).sum();
            let removed: u64 = changes.files.iter().filter_map(|file| file.removed).sum();
            let rows = changes
                .files
                .iter()
                .map(|file| (file.path.clone(), row(file)));
            let mut value = page("files", rows.collect(), args.cursor);
            value["changed_files"] = json!(changes.files.len());
            value["added"] = json!(added);
            value["removed"] = json!(removed);
            value["commits_only_here"] = json!(changes.commits_only_here);
            if !changes.ignored.is_empty() {
                value["ignored_files"] = json!(some(&changes.ignored));
            }
            if !changes.submodules.is_empty() {
                value["submodules"] = json!(changes.submodules);
            }
            value
        }
    };
    value["id"] = json!(found.address());
    value["branch"] = json!(changes.branch);
    match changes.base_branch {
        Some(base) => value["base"] = json!(base),
        None => value["compared_with"] = json!("its last commit: its base branch isn't known here"),
    }
    Ok(value)
}

/// As many of `names` as are shown, and how many there are.
fn some(names: &[String]) -> Value {
    json!({"count": names.len(), "some": &names[..names.len().min(NAMED)]})
}

fn row(file: &ChangedFile) -> Value {
    let mut row = json!({"path": file.path});
    match (file.added, file.removed) {
        (Some(added), Some(removed)) => {
            row["added"] = json!(added);
            row["removed"] = json!(removed);
        }
        // Or too large to read for this.
        _ if file.untracked => row["uncounted"] = json!(true),
        _ => row["binary"] = json!(true),
    }
    if file.untracked {
        row["new"] = json!(true);
    }
    if file.uncommitted {
        row["uncommitted"] = json!(true);
    }
    row
}

/// `patch` from line `from` on, as much as one answer holds.
fn part(patch: &str, from: usize) -> Value {
    let (mut text, mut next) = (String::new(), None);
    for (index, line) in patch.lines().enumerate().skip(from.max(1) - 1) {
        if !text.is_empty() && text.len() + line.len() > READ_SIZE {
            next = Some(index + 1);
            break;
        }
        // One line alone may be a whole minified file.
        text.push_str(&super::clip(line, READ_SIZE));
        text.push('\n');
    }
    let mut value = json!({"patch": text});
    if let Some(next) = next {
        value["next_line"] = json!(next);
        value["lines"] = json!(patch.lines().count());
    }
    value
}

/// Delete a worktree.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Remove {
    /// Worktree ID.
    worktree: String,
    /// Also delete its branch on the git host.
    #[serde(default)]
    remote_branch: bool,
    /// `confirm` of the call before, once you know that what it lists may be
    /// lost.
    confirm: Option<String>,
}

pub async fn remove(session: Session, args: Remove) -> Outcome {
    let found = session.find(&args.worktree, IdKind::Worktree, None, true);
    let found = found.await?;
    let (mut loss, mut agreed) = loss(&found).await?;
    if args.remote_branch {
        let branch = host_branch(&found).await?;
        loss["branch_on_git_host"] = match (&branch.tip, branch.commits_only_there) {
            (None, _) => json!("not there"),
            (Some(tip), Some(only)) => json!({"at": tip, "commits_on_no_other_branch": only}),
            (Some(tip), None) => json!({"at": tip, "has_commits_never_fetched_here": true}),
        };
        agreed.host_branch = branch.tip;
    }
    if agreed
        .agents
        .contains(&session.agent().unwrap_or_default().to_owned())
        && !found.route.is_remote()
    {
        return Err(Failure::new(
            "INVALID_ARGUMENT",
            "you work in this worktree yourself",
            "Say that it can be removed when you are done.",
        ));
    }
    // It stands for all that is there, also where only some of it is shown.
    let confirm = {
        let mut hasher = DefaultHasher::new();
        let what = (found.address(), &agreed.host_branch);
        (what, &agreed.state, &agreed.agents).hash(&mut hasher);
        format!("{:016x}", hasher.finish())
    };
    let ask = |changed: bool| {
        json!({
            "id": found.address(),
            "state": if changed { "changed_since" } else { "not_removed_yet" },
            "would_be_lost": loss,
            "confirm": confirm,
            "next": "Nothing is deleted yet. worktree_diff shows more of it. If all of this may go, call again with `confirm`. If you aren't sure, ask whoever owns the work.",
        })
    };
    if args.confirm.as_deref() != Some(&*confirm) {
        return Ok(ask(args.confirm.is_some()));
    }
    let project_root = found.project.clone().unwrap_or_default();
    let on_host = agreed.host_branch.is_some();
    let (worktree_id, agreed) = (found.id.clone(), Some(agreed));
    let request = match on_host {
        true => Request::DeleteWorktree {
            project_root,
            worktree_id,
            agreed,
        },
        false => Request::DeleteWorktreeLocal {
            project_root,
            worktree_id,
            agreed,
        },
    };
    let answer = match found.daemon().ask(&request).await {
        // Between the look above and the lock there.
        Err(Error::DaemonError { code, message, .. }) if code == "WORKTREE_CHANGED" => {
            return Err(Failure::new(
                "WORKTREE_CHANGED",
                message,
                "Call again without `confirm` to see what would be lost now.",
            ));
        }
        answer => answer?,
    };
    match answer {
        Response::DeleteWorktreeResult {
            killed_agents,
            branch_deleted,
            remote_deleted,
            directory_removed,
            error,
            ..
        } => {
            let label = |id: &String| found.route.label(id);
            let mut value = json!({
                "id": found.address(),
                "state": if directory_removed { "removed" } else { "failed" },
                "branch_deleted": branch_deleted,
                "ended_agents": killed_agents.iter().map(label).collect::<Vec<_>>(),
            });
            if on_host {
                value["branch_on_git_host_deleted"] = json!(remote_deleted);
            }
            if let Some(error) = error {
                value["problem"] = json!(error);
            }
            Ok(value)
        }
        other => Err(unexpected("removing a worktree", &other).into()),
    }
}

/// What goes with the worktree, for the caller and for the daemon.
async fn loss(found: &Found) -> Result<(Value, AgreedLoss), Failure> {
    let reach = Reach::One(found.route.clone());
    let project = found.project.clone();
    let all = list(
        found.route.socket(),
        &reach,
        project,
        InventoryKind::Worktrees,
        None,
        None,
    );
    let all = all.await?;
    let mut worktrees = all.reports.iter().flat_map(|(_, report)| &report.worktrees);
    let worktree = worktrees.find(|worktree| worktree.id == found.id);
    let (branch, path, agents) = match worktree {
        Some(it) => (it.branch.clone(), it.path.clone(), it.agent_ids.clone()),
        None => Default::default(),
    };
    let label = |id: &String| found.route.label(id);
    let mut loss = json!({
        "branch": branch,
        "folder": path,
        "agents": agents.iter().map(label).collect::<Vec<_>>(),
    });
    let state = match changes(found, None).await {
        Ok(changes) => {
            let unsaved = changes.files.iter().filter(|file| file.uncommitted);
            let unsaved: Vec<_> = unsaved.map(|file| file.path.clone()).collect();
            loss["commits_on_no_other_branch"] = json!(changes.commits_only_here);
            loss["uncommitted_files"] = some(&unsaved);
            if !changes.ignored.is_empty() {
                loss["ignored_files"] = some(&changes.ignored);
            }
            if !changes.submodules.is_empty() {
                loss["submodules"] = json!(changes.submodules);
            }
            Some(changes.state)
        }
        // Nothing is left in it to lose. Any other failure says nothing of
        // what is there.
        Err(failure) if failure.code == "WORKTREE_MISSING" => {
            loss["folder_is_gone"] = json!(true);
            None
        }
        Err(failure) => return Err(failure),
    };
    let agreed = AgreedLoss {
        state,
        agents,
        host_branch: None,
    };
    Ok((loss, agreed))
}

/// A daemon too old to know this request would delete without checking what
/// was agreed to. It refuses here, before anything is deleted.
async fn host_branch(found: &Found) -> Result<HostBranch, Failure> {
    let request = Request::HostBranch {
        project_root: found.project.clone().unwrap_or_default(),
        worktree_id: found.id.clone(),
    };
    match found.daemon().ask(&request).await? {
        Response::HostBranch { branch } => Ok(branch),
        other => Err(unexpected("the branch on the git host", &other).into()),
    }
}

async fn changes(found: &Found, file: Option<String>) -> Result<WorktreeChanges, Failure> {
    let request = Request::WorktreeChanges {
        project_root: found.project.clone().unwrap_or_default(),
        worktree_id: found.id.clone(),
        file,
    };
    match found.daemon().ask(&request).await? {
        Response::WorktreeChanges { changes } => Ok(changes),
        other => Err(unexpected("what changed", &other).into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_long_patch_should_come_in_parts_that_lose_nothing() {
        let patch: String = (0..2000).map(|n| format!("+line number {n}\n")).collect();
        let (mut whole, mut from) = (String::new(), Some(1));
        while let Some(line) = from {
            let part = part(&patch, line as usize);
            let text = part["patch"].as_str().unwrap();
            assert!(text.len() <= READ_SIZE + 100);
            whole.push_str(text);
            from = part["next_line"].as_u64();
        }
        assert_eq!(whole, patch);
    }
}
