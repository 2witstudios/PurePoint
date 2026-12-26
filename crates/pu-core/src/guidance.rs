//! Text every agent learns from, kept in one place: the workspace context note (every
//! driver) and the `pu` skill both carry [`WORKSPACE`]. The note of an agent with
//! PurePoint's tools has [`WORKSPACE_TOOLS`] in its place.

/// How to see the person's workspace and show them work without cluttering it.
pub const WORKSPACE: &str = include_str!("../assets/guidance/workspace.md");

/// The same, with the tools in place of the commands.
pub const WORKSPACE_TOOLS: &str = include_str!("../assets/guidance/workspace-tools.md");
