//! Text every agent learns from, kept in one place: the workspace context note (every
//! driver) and the `pu` skill (Claude) both carry [`WORKSPACE`], and the note points
//! agents that have no design skill of their own at [`DESIGN`].

/// How to see the person's workspace and show them work without cluttering it.
pub const WORKSPACE: &str = include_str!("../assets/guidance/workspace.md");

/// The design skill for agents without Claude Code's `/design`.
pub const DESIGN: &str = include_str!("../assets/guidance/design.md");
