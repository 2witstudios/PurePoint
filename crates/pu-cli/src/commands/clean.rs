use crate::client;
use crate::commands::elsewhere::{self, What};
use crate::daemon_ctrl;
use crate::error::CliError;
use crate::output;
use pu_core::protocol::{Request, Response};
use pu_core::types::WorktreeEntry;
use std::collections::{HashMap, VecDeque};
use std::path::Path;

pub async fn run(
    socket: &Path,
    worktree: Option<String>,
    all: bool,
    local_only: bool,
    json: bool,
) -> Result<(), CliError> {
    if !all && worktree.is_none() {
        return Err(CliError::Other(
            "clean target required — use --worktree <id> or --all".into(),
        ));
    }

    daemon_ctrl::ensure_daemon(socket).await?;
    let project_root = crate::commands::project_root_string()?;
    if crate::commands::machine_view::root_is_cwd_fallback() {
        crate::commands::machine_view::ensure_registered_project(socket, &project_root).await?;
    }

    let mut partial_removal = false;
    if all {
        // Get status to find all worktree IDs
        let status_resp = client::send_request(
            socket,
            &Request::Status {
                project_root: project_root.clone(),
                agent_id: None,
            },
        )
        .await?;
        let status_resp = output::check_response(status_resp, json)?;

        let wt_ids = match &status_resp {
            Response::StatusReport { worktrees, .. } => leaf_first(worktrees)?,
            _ => return Err(CliError::Other("daemon returned no worktree status".into())),
        };

        if wt_ids.is_empty() {
            if json {
                println!("[]");
            } else {
                println!("No worktrees to clean");
            }
            elsewhere::note(socket, &project_root, What::Worktrees { local_only }, json).await;
            return Ok(());
        }

        // `--json` prints one array (as for no worktrees), not one document
        // per worktree, so the output parses as JSON.
        let mut results = Vec::new();
        for wt_id in wt_ids {
            let resp = remove(socket, &project_root, wt_id, local_only, json).await?;
            partial_removal |= is_partial_removal(&resp);
            if json {
                results.push(resp);
            } else {
                output::print_response(&resp, false)?;
            }
        }
        if json {
            println!("{}", json_array(&results)?);
        }
        elsewhere::note(socket, &project_root, What::Worktrees { local_only }, json).await;
    } else if let Some(wt_id) = worktree {
        let resp = remove(socket, &project_root, &wt_id, local_only, json).await?;
        partial_removal = is_partial_removal(&resp);
        output::print_response(&resp, json)?;
    }

    if partial_removal {
        return Err(CliError::Other(
            "Worktree cleanup was incomplete. See the reported manifest error.".into(),
        ));
    }
    Ok(())
}

fn leaf_first(worktrees: &[WorktreeEntry]) -> Result<Vec<&str>, CliError> {
    let mut remaining: HashMap<_, _> = worktrees
        .iter()
        .map(|worktree| {
            (
                worktree.id.as_str(),
                (worktree.parent_worktree_id.as_deref(), 0),
            )
        })
        .collect();
    let invalid_hierarchy =
        || CliError::Other("daemon returned an invalid worktree hierarchy".into());
    if remaining.len() != worktrees.len() {
        return Err(invalid_hierarchy());
    }
    for parent_id in worktrees
        .iter()
        .filter_map(|worktree| worktree.parent_worktree_id.as_deref())
    {
        let (_, children) = remaining.get_mut(parent_id).ok_or_else(invalid_hierarchy)?;
        *children += 1;
    }

    let mut leaves: VecDeque<_> = worktrees
        .iter()
        .map(|worktree| worktree.id.as_str())
        .filter(|id| remaining[id].1 == 0)
        .collect();
    let mut order = Vec::with_capacity(worktrees.len());
    while let Some(leaf) = leaves.pop_front() {
        order.push(leaf);
        if let Some(parent_id) = remaining[leaf].0 {
            let (_, count) = remaining.get_mut(parent_id).ok_or_else(invalid_hierarchy)?;
            *count -= 1;
            if *count == 0 {
                leaves.push_back(parent_id);
            }
        }
    }
    if order.len() != worktrees.len() {
        return Err(invalid_hierarchy());
    }
    Ok(order)
}

fn is_partial_removal(response: &Response) -> bool {
    matches!(
        response,
        Response::DeleteWorktreeResult {
            directory_removed: true,
            error: Some(_),
            ..
        }
    )
}

async fn remove(
    socket: &Path,
    project_root: &str,
    worktree_id: &str,
    local_only: bool,
    json: bool,
) -> Result<Response, CliError> {
    let request = if local_only {
        Request::DeleteWorktreeLocal {
            project_root: project_root.into(),
            worktree_id: worktree_id.into(),
            agreed: None,
        }
    } else {
        Request::DeleteWorktree {
            project_root: project_root.into(),
            worktree_id: worktree_id.into(),
            agreed: None,
        }
    };
    let response = client::send_request(socket, &request).await?;
    let response = match response {
        Response::Error { code, .. } if local_only && code == "PARSE_ERROR" => Response::Error {
            code: "NOT_SUPPORTED".into(),
            message: "Update the daemon to remove worktrees locally only.".into(),
            detail: None,
        },
        response => response,
    };
    output::check_response(response, json)
}

fn json_array(results: &[Response]) -> Result<String, CliError> {
    Ok(serde_json::to_string_pretty(results)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pu_core::types::WorktreeStatus;

    fn worktree(id: &str, parent: Option<&str>) -> WorktreeEntry {
        WorktreeEntry {
            id: id.into(),
            name: id.into(),
            path: id.into(),
            branch: id.into(),
            base_branch: None,
            parent_worktree_id: parent.map(str::to_owned),
            status: WorktreeStatus::Active,
            agents: Default::default(),
            created_at: chrono::Utc::now(),
            merged_at: None,
            error: None,
        }
    }

    #[test]
    fn given_nested_worktrees_should_order_each_descendant_before_its_ancestors() {
        let trees = [
            worktree("root", None),
            worktree("first", Some("root")),
            worktree("second", Some("root")),
            worktree("grandchild", Some("first")),
        ];
        assert_eq!(
            leaf_first(&trees).unwrap(),
            ["second", "grandchild", "first", "root"]
        );
    }

    #[test]
    fn given_several_cleaned_worktrees_json_should_be_one_array() {
        // given
        let result = |id: &str| Response::DeleteWorktreeResult {
            worktree_id: id.into(),
            killed_agents: vec![],
            branch_deleted: true,
            remote_deleted: false,
            directory_removed: true,
            error: None,
        };

        // when
        let out = json_array(&[result("wt-1"), result("wt-2")]).expect("serialize");

        // then
        let parsed: serde_json::Value = serde_json::from_str(&out).expect("valid JSON");
        let items = parsed.as_array().expect("array");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["type"], "delete_worktree_result");
        assert_eq!(items[1]["worktree_id"], "wt-2");
    }
}
