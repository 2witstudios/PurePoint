//! Keeps tests away from the user's own PurePoint: their daemons out of
//! `~/.pu`, their worktree homes in a folder of their own (#594), and the programs they start out of the
//! user's home and Git configuration. An integration test starts `git`
//! with [`git`] and `pu`, `pu-engine` or a shell with [`program`]; a test
//! below refuses any other way.
//!
//! Compiled for this crate's own tests and, through the `test-support`
//! feature, for the tests of crates that embed an [`crate::engine::Engine`]
//! in-process (pu-cli's integration tests), where `cfg(test)` is off.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use pu_core::canon::CanonicalPath;
use tempfile::TempDir;

/// `program` as on a computer whose home is `home`: nothing of the user's
/// Git configuration, and no `PU_*` variable of an agent running the tests
/// (`PU_BROWSER`, which names the browser to test with, stays). Panics when
/// `home` is the user's own.
pub fn program(program: impl AsRef<OsStr>, home: impl AsRef<Path>) -> Command {
    #[allow(
        clippy::disallowed_methods,
        reason = "a test's own child, with the default creation flags"
    )]
    let mut command = Command::new(program);
    isolate(&mut command, home.as_ref());
    command
}

/// A `git` for a test's own repositories, in [`home`]. It runs no hooks: a
/// repository a daemon knows has PurePoint's, whose `pu` would look for the
/// daemon of whoever runs the tests. A later `-c core.hooksPath` wins.
pub fn git() -> Command {
    let mut command = pu_core::git_env::git();
    isolate(&mut command, home());
    let mut no_hooks = std::ffi::OsString::from("core.hooksPath=");
    no_hooks.push(home().join("no-hooks"));
    command.arg("-c").arg(no_hooks);
    command
}

/// An empty home for this test process's programs that need none of their
/// own.
pub fn home() -> &'static Path {
    static HOME: std::sync::OnceLock<(TempDir, PathBuf)> = std::sync::OnceLock::new();
    let (_dir, path) = HOME.get_or_init(|| {
        let dir = tempfile::Builder::new()
            .prefix("pu-test-home-")
            .tempdir()
            .unwrap();
        let path = dir.path().canonical().unwrap();
        (dir, path)
    });
    path
}

static RUNS_PROGRAMS: AtomicBool = AtomicBool::new(false);

/// Whether this process ever started a program of its own: a test's, and
/// never a real daemon's.
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn runs_programs() -> bool {
    RUNS_PROGRAMS.load(Ordering::Relaxed)
}

fn isolate(command: &mut Command, home: &Path) {
    RUNS_PROGRAMS.store(true, Ordering::Relaxed);
    if let Ok(users) = pu_core::paths::home_dir() {
        let same = home.canonical().unwrap() == users.canonical().unwrap_or(users);
        assert!(!same, "a test may not run a program in the user's own home");
    }
    for (name, _) in std::env::vars_os() {
        if is_purepoints(&name.to_string_lossy(), cfg!(windows)) {
            command.env_remove(&name);
        }
    }
    command
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"));
}

/// Whether a test's program must not inherit this variable. Windows ignores
/// case in the names.
fn is_purepoints(name: &str, ignore_case: bool) -> bool {
    let name = if ignore_case {
        name.to_ascii_uppercase()
    } else {
        name.to_string()
    };
    name.starts_with("PU_") && name != "PU_BROWSER"
}

/// Whether this process is a test, and not a `pu-engine` that one started:
/// Cargo builds that with `test-support` as well, and it has a home of its
/// own already. Cargo keeps tests in `deps`, and programs beside it.
fn is_a_test() -> bool {
    let program = std::env::current_exe().unwrap();
    program.parent().is_some_and(|dir| dir.ends_with("deps"))
}

/// Puts this process's `~/.pu` in [`home`] and its worktree homes in
/// [`worktrees_root`]. `Engine::new` calls it; a test that works out a
/// path without an engine calls it first.
pub(crate) fn isolate_user_dirs() {
    if is_a_test() {
        pu_core::paths::use_pu_dir_for_tests(home().join(".pu"));
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn value(command: &Command, name: &str) -> Option<PathBuf> {
        let (_, value) = command.get_envs().find(|(key, _)| *key == name)?;
        value.map(PathBuf::from)
    }

    #[test]
    fn given_a_test_home_should_give_the_program_that_home_and_git_configuration() {
        for command in [git(), program("pu", home())] {
            assert_eq!(value(&command, "HOME").unwrap(), home());
            let global = value(&command, "GIT_CONFIG_GLOBAL").unwrap();
            assert!(global.starts_with(home()), "{global:?}");
        }
    }

    #[test]
    fn given_a_daemon_in_a_test_should_have_a_pu_folder_of_its_own() {
        let _engine = crate::engine::Engine::new();
        let dir = pu_core::paths::global_pu_dir().unwrap();
        assert_eq!(dir, home().join(".pu"));
    }

    #[test]
    fn given_a_lower_case_name_should_count_as_purepoints_only_where_case_is_ignored() {
        for ignore_case in [true, false] {
            assert!(is_purepoints("PU_PROJECT_ROOT", ignore_case));
            assert!(!is_purepoints("PU_BROWSER", ignore_case));
            assert!(!is_purepoints("PATH", ignore_case));
            assert_eq!(is_purepoints("pu_project_root", ignore_case), ignore_case);
            assert!(!is_purepoints("pu_browser", ignore_case));
        }
    }

    #[test]
    #[should_panic(expected = "the user's own home")]
    fn given_the_users_own_home_should_refuse_to_run_there() {
        program("pu", pu_core::paths::home_dir().unwrap());
    }

    /// Every integration test of pu-cli and pu-engine starts its programs
    /// through this module, but for these, which touch no home.
    #[test]
    fn given_the_integration_tests_should_start_programs_only_in_a_test_home() {
        const HARMLESS: [&str; 5] = ["\"ps\"", "\"kill\"", "\"ping\"", "\"sleep\"", "powershell"];
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut folders = vec![crates.join("pu-cli/tests"), crates.join("pu-engine/tests")];
        let (mut read, mut wrong) = (0, Vec::new());
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                    continue;
                }
                if path.extension() != Some(OsStr::new("rs")) {
                    continue;
                }
                read += 1;
                let source = std::fs::read_to_string(&path).unwrap();
                for start in ["Command::new(", "process::command(", "git_env::git("] {
                    for (at, _) in source.match_indices(start) {
                        let rest = source[at + start.len()..].trim_start();
                        if !HARMLESS.iter().any(|harmless| rest.starts_with(harmless)) {
                            let line = source[..at].lines().count().max(1);
                            wrong.push(format!("{}:{line}", path.display()));
                        }
                    }
                }
            }
        }
        assert!(read > 20, "only {read} test files found");
        assert!(
            wrong.is_empty(),
            "start these with `pu_engine::test_isolation::program` or `git`: {wrong:#?}"
        );
    }
}
