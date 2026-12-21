//! Text every agent learns from, kept in one place: the workspace context note (every
//! driver) and the `pu` skill both carry [`WORKSPACE`].

/// How to see the person's workspace and show them work without cluttering it.
pub const WORKSPACE: &str = include_str!("../assets/guidance/workspace.md");
