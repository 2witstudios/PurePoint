//! What a model reads of PurePoint's tools: `tools.json` is the whole list,
//! reviewed (MCP-5). After a wanted change, write it again with
//! `UPDATE_TOOLS=1 cargo test -p pu-tools --test tools`, and run the evals.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use pu_core::protocol::{Permission, Reach, operations};
use pu_tools::Here;
use pu_tools::purepoint::PurePoint;
use pu_tools::tools::{Caller, Tool};

/// Every chat pays for the list in every turn.
const MOST_BYTES: usize = 16 * 1024;

async fn tools() -> Vec<Tool> {
    let here = Here {
        named: None,
        session: None,
        cwd: ".".into(),
    };
    let start = Arc::new(|| unreachable!("listing needs no daemon"));
    let toolbox = pu_tools::mcp::purepoint(PurePoint::new("unused".into(), here, start));
    toolbox.tools(&Caller::default()).await
}

#[tokio::test]
async fn given_the_tools_should_be_the_reviewed_list_and_small() {
    let tools = tools().await;
    let size = serde_json::to_string(&tools).unwrap().len();
    assert!(size <= MOST_BYTES, "{size} bytes");

    let listed = serde_json::to_string_pretty(&tools).unwrap() + "\n";
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/tools.json");
    if std::env::var_os("UPDATE_TOOLS").is_some() {
        std::fs::write(&file, &listed).unwrap();
    }
    let reviewed = std::fs::read_to_string(&file)
        .unwrap()
        .replace("\r\n", "\n");
    assert!(
        listed == reviewed,
        "the tools changed ({size} bytes now): write tools.json again and review it"
    );
}

/// The tools that are still to be built (MCP-7, MCP-9).
const TO_COME: &str = "agent_configure agent_fork agent_keys agent_respond agent_resume \
    agent_rewind agent_suspend browser_act browser_close browser_console browser_eval \
    browser_open browser_screenshot browser_snapshot browser_tabs browser_wait checks_list \
    definition_list machine_list page_show project_list sim_act sim_app sim_capture sim_list \
    sim_logs sim_power sim_set sim_snapshot sim_wait swarm_run trigger_change trigger_list \
    trigger_report workspace_arrange workspace_view worktree_diff worktree_remove";

/// An operation says which tool reaches it: that has to be true (MCP-10).
#[tokio::test]
async fn given_an_operation_with_a_tool_should_have_that_tool() {
    let tools = tools().await;
    let built: BTreeSet<_> = tools.iter().map(|tool| tool.name.as_ref()).collect();
    let mut named: BTreeSet<_> = operations::all()
        .filter_map(|operation| match operation.reach {
            Reach::Tool(name) => Some(name),
            Reach::Cli(_) | Reach::App(_) => None,
        })
        .collect();
    // It shows a part of what `Status` answers.
    named.insert("worktree_list");
    let to_come: BTreeSet<_> = named.difference(&built).copied().collect();
    assert_eq!(to_come, TO_COME.split_whitespace().collect());
    assert_eq!(built.difference(&named).next(), None);

    for tool in &tools {
        let hints = tool.annotations.as_ref();
        let reads = hints.and_then(|hints| hints.read_only_hint) == Some(true);
        let only_reads = operations::all()
            .filter(|operation| matches!(operation.reach, Reach::Tool(name) if name == tool.name))
            .all(|operation| operation.needs == Some(Permission::Read));
        assert_eq!(reads, only_reads, "{}", tool.name);
    }
}

/// A role leaves out whole tools, each by one permission that its operations
/// take (ROLE-7).
#[tokio::test]
async fn given_a_role_should_list_the_tools_its_permissions_allow() {
    let here = Here {
        named: None,
        session: None,
        cwd: ".".into(),
    };
    let start = Arc::new(|| unreachable!("listing needs no daemon"));
    let toolbox = pu_tools::mcp::purepoint(PurePoint::new("unused".into(), here, start));
    let mut seen = BTreeSet::new();
    for needs in Permission::ALL {
        let caller = Caller {
            agent: Some("ag-1".into()),
            permissions: Some([needs].into()),
        };
        for tool in toolbox.tools(&caller).await {
            assert!(seen.insert(tool.name.clone()), "{} twice", tool.name);
            let takes = operations::all().any(|operation| {
                matches!(operation.reach, Reach::Tool(name) if name == tool.name)
                    && operation.needs == Some(needs)
            });
            assert!(takes || tool.name == "worktree_list", "{}", tool.name);
        }
    }
    let all: BTreeSet<_> = tools().await.into_iter().map(|tool| tool.name).collect();
    assert_eq!(seen, all);

    let call = pu_tools::tools::Call {
        name: "agent_end".into(),
        caller: Caller {
            agent: Some("ag-1".into()),
            permissions: Some([Permission::Read].into()),
        },
        ..Default::default()
    };
    let refused = format!("{:?}", toolbox.call(call).await.unwrap());
    assert!(refused.contains("ROLE_REFUSED"), "{refused}");
}
