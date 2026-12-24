//! Agent skills on the wire: the shared Agent Skills folders every harness
//! reads (`~/.agents/skills`, and `<repo>/.agents/skills` per project), and
//! the copies the one-time merge could not settle. The logic is in
//! [`crate::skills`].

use serde::{Deserialize, Serialize};

/// Where a skill lives, which is also how the Agents & skills page groups it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SkillScope {
    /// Installed and updated by PurePoint in `~/.agents/skills`; read-only.
    Builtin,
    /// The person's own, in `~/.agents/skills`.
    User,
    /// A project's, in `<project>/.agents/skills`.
    Project,
}

/// One skill: a folder holding a `SKILL.md`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SkillInfo {
    pub name: String,
    /// The `description` in its `SKILL.md` frontmatter; empty when it has none.
    pub description: String,
    pub scope: SkillScope,
    /// The skill's folder.
    pub dir: String,
    /// Its `SKILL.md`, the file the editor opens.
    pub path: String,
    /// Built in: changed only by an update of the app ("Duplicate to edit").
    pub read_only: bool,
    /// The project a `Project` skill belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub project_root: Option<String>,
}

/// Skills with the same name whose contents differ: the merge into the shared
/// folder kept the most recently modified copy in place and parked the others
/// under `~/.pu/skill-conflicts/<id>/<source>/` until the person picks one.
/// A `builtin` conflict is the person's own skill holding a built-in's name:
/// theirs stays and the built-in is not installed until they choose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SkillConflict {
    /// What `SkillResolveConflict` names: the skill's name, with
    /// `@<project key>` for a project's.
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub project_root: Option<String>,
    /// The copy agents use now; its `source` is [`SKILL_CURRENT`].
    pub current: SkillCopy,
    /// The parked copies, each named by where it came from.
    pub parked: Vec<SkillCopy>,
    /// The current copy holds a built-in's name; [`SKILL_BUILTIN`] picks
    /// PurePoint's.
    #[serde(default)]
    pub builtin: bool,
}

/// One copy in a [`SkillConflict`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SkillCopy {
    /// [`SKILL_CURRENT`], or where a parked copy came from: `agents`,
    /// `claude` or `codex` (that harness's skills folder).
    pub source: String,
    /// Where the copy is now.
    pub path: String,
    /// Where a parked copy was found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub found_at: Option<String>,
    pub description: String,
    /// The newest modification time of any file in it, in Unix milliseconds.
    pub modified_ms: i64,
}

/// The source of the copy agents use now, in a [`SkillConflict`].
pub const SKILL_CURRENT: &str = "current";
/// The choice that keeps PurePoint's built-in in a `builtin` conflict.
pub const SKILL_BUILTIN: &str = "purepoint";
