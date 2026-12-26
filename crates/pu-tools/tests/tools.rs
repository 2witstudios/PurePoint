//! What a model reads of PurePoint's tools: `tools.json` is the whole list,
//! reviewed (MCP-5). After a wanted change, write it again with
//! `UPDATE_TOOLS=1 cargo test -p pu-tools --test tools`, and run the evals.

use std::path::Path;
use std::sync::Arc;

use pu_tools::Here;
use pu_tools::purepoint::PurePoint;
use pu_tools::tools::Caller;

/// Every chat pays for the list in every turn.
const MOST_BYTES: usize = 16 * 1024;

#[tokio::test]
async fn given_the_tools_should_be_the_reviewed_list_and_small() {
    let here = Here {
        named: None,
        session: None,
        cwd: ".".into(),
    };
    let start = Arc::new(|| unreachable!("listing needs no daemon"));
    let toolbox = pu_tools::mcp::purepoint(PurePoint::new("unused".into(), here, start));
    let tools = toolbox.tools(&Caller::default()).await;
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
