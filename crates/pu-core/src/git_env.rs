//! Git's repository variables. A Git process that runs another program (a
//! hook, `git bisect run`, `git rebase --exec`) passes them on, and a `git`
//! started under them acts on that repository, not on its `current_dir` or
//! `-C` (MESH-ISSUE.55: a test's `git init` under a bisect's `GIT_DIR` set
//! `core.bare=true` in the shared `.git/config`, which broke every
//! worktree).

use std::process::Command;

/// The variables that point a `git` at another repository, index or
/// object store.
pub const REPOSITORY_VARS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
];

/// A `git` command with [`REPOSITORY_VARS`] removed from its environment,
/// so it acts only where its `current_dir` or `-C` says. Every test that
/// runs `git` itself uses this, and so does every product path that names
/// its repository (hook-context code, which must act on the hook's
/// repository and index, does not).
pub fn git() -> Command {
    let mut command = crate::process::command("git");
    for name in REPOSITORY_VARS {
        command.env_remove(name);
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_repository_variables_should_remove_each_from_the_child() {
        let command = git();
        let removed: Vec<_> = command
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
            assert!(removed.iter().any(|r| r == name), "{name}: {removed:?}");
        }
        assert_eq!(command.get_program(), "git");
    }
}
