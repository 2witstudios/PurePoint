//! Keeps tests' worktree homes out of the user's `~/.pu/worktrees` (#594).
//!
//! Compiled for this crate's own tests and, through the `test-support`
//! feature, for the tests of crates that embed an [`crate::engine::Engine`]
//! in-process (pu-cli's integration tests), where `cfg(test)` is off.

use pu_core::canon::CanonicalPath;
use tempfile::TempDir;

/// Puts this process's worktree homes in [`worktrees_root`]. `Engine::new`
/// calls it; a test that works out a worktree path without an engine calls
/// it first.
pub(crate) fn isolate_worktrees() {
    pu_core::worktree_layout::use_worktrees_root_for_tests(worktrees_root());
}

/// Where tests put every project's worktree home, instead of
/// `~/.pu/worktrees`: one folder per test process in the system temp dir.
pub(crate) fn worktrees_root() -> std::path::PathBuf {
    static ROOT: std::sync::OnceLock<TempDir> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        tempfile::Builder::new()
            .prefix("pu-test-worktrees-")
            .tempdir()
            .unwrap()
    })
    .path()
    .to_path_buf()
    .canonical()
    .unwrap()
}
