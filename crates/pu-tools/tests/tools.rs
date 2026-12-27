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

/// Every chat pays for the list in every turn, except where the agent keeps
/// tools behind a search, as Claude does. It is about 12,000 tokens.
const MOST_BYTES: usize = 52 * 1024;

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

/// They only look, though what they look at takes a permission of its own.
const LOOK: &str = "mesh_show browser_tabs browser_snapshot browser_screenshot browser_wait \
    sim_list sim_snapshot sim_logs sim_wait";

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
    assert_eq!(built, named);

    for tool in &tools {
        let hints = tool.annotations.as_ref();
        let reads = hints.and_then(|hints| hints.read_only_hint) == Some(true);
        let looks = LOOK.split_whitespace().any(|name| name == tool.name);
        let only_reads = operations::all()
            .filter(|operation| matches!(operation.reach, Reach::Tool(name) if name == tool.name))
            .all(|operation| {
                operation
                    .needs
                    .is_none_or(|needs| needs == Permission::Read)
            });
        assert_eq!(reads, only_reads || looks, "{}", tool.name);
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
