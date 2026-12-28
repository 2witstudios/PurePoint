use std::path::{Path, PathBuf};

pub fn pu_dir(project_root: &Path) -> PathBuf {
    project_root.join(".pu")
}

pub fn manifest_path(project_root: &Path) -> PathBuf {
    pu_dir(project_root).join("manifest-v2.json")
}

pub fn legacy_manifest_path(project_root: &Path) -> PathBuf {
    pu_dir(project_root).join("manifest.json")
}

pub fn manifest_backup_path(project_root: &Path) -> PathBuf {
    pu_dir(project_root).join("manifest.v1.json.bak")
}

pub fn manifest_lock_path(project_root: &Path) -> PathBuf {
    pu_dir(project_root).join("manifest.json.lock")
}

pub fn config_path(project_root: &Path) -> PathBuf {
    pu_dir(project_root).join("config.yaml")
}

/// This machine's own agent settings for the project, never shared.
pub fn local_config_path(project_root: &Path) -> PathBuf {
    pu_dir(project_root).join("config.local.yaml")
}

pub fn prompts_dir(project_root: &Path) -> PathBuf {
    pu_dir(project_root).join("prompts")
}

pub fn prompt_file(project_root: &Path, agent_id: &str) -> PathBuf {
    prompts_dir(project_root).join(format!("{agent_id}.md"))
}

pub fn global_pu_dir() -> Result<PathBuf, std::io::Error> {
    if let Some(dir) = TEST_PU_DIR.get() {
        return Ok(dir.clone());
    }
    Ok(home_dir()?.join(".pu"))
}

static TEST_PU_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Makes `dir` this process's `~/.pu`, so tests that run a daemon in-process
/// neither read nor change the user's settings. The first call wins.
#[doc(hidden)]
pub fn use_pu_dir_for_tests(dir: PathBuf) {
    let _ = TEST_PU_DIR.set(dir);
}

pub fn daemon_pid_path() -> Result<PathBuf, std::io::Error> {
    Ok(global_pu_dir()?.join("daemon.sock.pid"))
}

pub fn daemon_socket_path() -> Result<PathBuf, std::io::Error> {
    Ok(global_pu_dir()?.join("daemon.sock"))
}

/// Registry belongs to the selected daemon socket, including custom sockets.
pub fn project_registry_path(socket: &Path) -> PathBuf {
    let mut path = socket.as_os_str().to_os_string();
    path.push(".projects.json");
    PathBuf::from(path)
}

pub fn machine_home_state_path(registry: &Path) -> PathBuf {
    let mut path = registry.as_os_str().to_os_string();
    path.push(".home");
    PathBuf::from(path)
}

pub fn daemon_log_path() -> Result<PathBuf, std::io::Error> {
    Ok(global_pu_dir()?.join("daemon.log"))
}

/// A folder of the project at `project_root`, by one of the functions below.
/// None where there is no project: an empty path would be this process's own
/// folder.
pub fn of_project(project_root: &Path, dir: fn(&Path) -> PathBuf) -> Option<PathBuf> {
    (!project_root.as_os_str().is_empty()).then(|| dir(project_root))
}

pub fn templates_dir(project_root: &Path) -> PathBuf {
    pu_dir(project_root).join("templates")
}

pub fn global_templates_dir() -> Result<PathBuf, std::io::Error> {
    Ok(global_pu_dir()?.join("templates"))
}

pub fn agents_dir(project_root: &Path) -> PathBuf {
    pu_dir(project_root).join("agents")
}

pub fn global_agents_dir() -> Result<PathBuf, std::io::Error> {
    Ok(global_pu_dir()?.join("agents"))
}

pub fn swarms_dir(project_root: &Path) -> PathBuf {
    pu_dir(project_root).join("swarms")
}

pub fn global_swarms_dir() -> Result<PathBuf, std::io::Error> {
    Ok(global_pu_dir()?.join("swarms"))
}

pub fn triggers_dir(project_root: &Path) -> PathBuf {
    pu_dir(project_root).join("triggers")
}

pub fn global_triggers_dir() -> Result<PathBuf, std::io::Error> {
    Ok(global_pu_dir()?.join("triggers"))
}

#[cfg(test)]
thread_local! {
    static HOME_OVERRIDE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Override `home_dir()` for the current test thread. Thread-safe alternative
/// to `unsafe { std::env::set_var("HOME", ...) }`.
#[cfg(test)]
pub(crate) fn set_home_override(path: Option<PathBuf>) {
    HOME_OVERRIDE.with(|o| *o.borrow_mut() = path);
}

/// The user's home directory: `HOME` when set and non-empty (so tests and
/// tools can redirect it), else `USERPROFILE` on Windows.
pub fn home_dir() -> Result<PathBuf, std::io::Error> {
    #[cfg(test)]
    {
        if let Some(p) = HOME_OVERRIDE.with(|o| o.borrow().clone()) {
            return Ok(p);
        }
    }
    home_from(|key| std::env::var_os(key))
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "$HOME not set"))
}

/// [`home_dir`] resolution over an arbitrary environment lookup (an agent's
/// environment map, for example).
pub fn home_from(get: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    let non_empty = |key: &str| get(key).filter(|v| !v.is_empty()).map(PathBuf::from);
    non_empty("HOME").or_else(|| {
        if cfg!(windows) {
            non_empty("USERPROFILE")
        } else {
            None
        }
    })
}

/// The exit code with which a daemon asks `pu daemon supervise` to start it
/// again at once (MESH-ADMIN restart, C51).
pub const RESTART_EXIT_CODE: i32 = 75;

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn env<'a>(
        pairs: &'a [(&'a str, &'a str)],
    ) -> impl Fn(&str) -> Option<std::ffi::OsString> + 'a {
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| std::ffi::OsString::from(*v))
        }
    }

    #[test]
    fn given_home_set_should_prefer_it_over_userprofile() {
        let got = home_from(env(&[("HOME", "/h"), ("USERPROFILE", "/u")]));
        assert_eq!(got, Some(PathBuf::from("/h")));
    }

    #[test]
    fn given_empty_home_should_fall_back_to_userprofile_only_on_windows() {
        let got = home_from(env(&[("HOME", ""), ("USERPROFILE", "/u")]));
        let expected = cfg!(windows).then(|| PathBuf::from("/u"));
        assert_eq!(got, expected);
    }

    #[test]
    fn given_no_home_variables_should_resolve_nothing() {
        assert_eq!(home_from(env(&[])), None);
    }

    #[test]
    fn given_distinct_socket_extensions_should_keep_registries_separate() {
        assert_ne!(
            project_registry_path(Path::new("/tmp/daemon.one")),
            project_registry_path(Path::new("/tmp/daemon.two"))
        );
        assert_eq!(
            project_registry_path(Path::new("/tmp/daemon.sock")),
            PathBuf::from("/tmp/daemon.sock.projects.json")
        );
    }

    #[test]
    fn given_project_root_should_build_pu_dir() {
        let root = Path::new("/projects/myapp");
        assert_eq!(pu_dir(root), PathBuf::from("/projects/myapp/.pu"));
    }

    #[test]
    fn given_project_root_should_build_manifest_path() {
        let root = Path::new("/projects/myapp");
        assert_eq!(
            manifest_path(root),
            PathBuf::from("/projects/myapp/.pu/manifest-v2.json")
        );
    }

    #[test]
    fn given_project_root_should_build_config_path() {
        let root = Path::new("/projects/myapp");
        assert_eq!(
            config_path(root),
            PathBuf::from("/projects/myapp/.pu/config.yaml")
        );
    }

    #[test]
    fn given_project_root_should_build_prompt_file_path() {
        let root = Path::new("/projects/myapp");
        assert_eq!(
            prompt_file(root, "ag-abc"),
            PathBuf::from("/projects/myapp/.pu/prompts/ag-abc.md")
        );
    }

    #[test]
    fn given_project_root_should_build_templates_dir() {
        let root = Path::new("/projects/myapp");
        assert_eq!(
            templates_dir(root),
            PathBuf::from("/projects/myapp/.pu/templates")
        );
    }

    #[test]
    fn given_global_templates_dir_should_live_under_home_pu() {
        let path = global_templates_dir().unwrap();
        assert!(path.ends_with(".pu/templates"), "unexpected path: {path:?}");
    }

    #[test]
    fn given_daemon_pid_path_should_live_under_home_pu() {
        let path = daemon_pid_path().unwrap();
        assert!(
            path.ends_with(".pu/daemon.sock.pid"),
            "unexpected path: {path:?}"
        );
    }

    #[test]
    fn given_daemon_socket_path_should_live_under_home_pu() {
        let path = daemon_socket_path().unwrap();
        assert!(
            path.ends_with(".pu/daemon.sock"),
            "unexpected path: {path:?}"
        );
    }

    #[test]
    fn given_daemon_log_path_should_live_under_home_pu() {
        let path = daemon_log_path().unwrap();
        assert!(
            path.ends_with(".pu/daemon.log"),
            "unexpected path: {path:?}"
        );
    }

    #[test]
    fn given_no_project_should_have_no_folder_of_it() {
        let own = |root: &str| of_project(Path::new(root), agents_dir);
        assert_eq!(own(""), None);
        assert_eq!(own("/project"), Some(agents_dir(Path::new("/project"))));
    }

    #[test]
    fn given_project_root_should_build_agents_dir() {
        let root = Path::new("/projects/myapp");
        assert_eq!(
            agents_dir(root),
            PathBuf::from("/projects/myapp/.pu/agents")
        );
    }

    #[test]
    fn given_global_agents_dir_should_live_under_home_pu() {
        let path = global_agents_dir().unwrap();
        assert!(path.ends_with(".pu/agents"), "unexpected path: {path:?}");
    }

    #[test]
    fn given_project_root_should_build_swarms_dir() {
        let root = Path::new("/projects/myapp");
        assert_eq!(
            swarms_dir(root),
            PathBuf::from("/projects/myapp/.pu/swarms")
        );
    }

    #[test]
    fn given_global_swarms_dir_should_live_under_home_pu() {
        let path = global_swarms_dir().unwrap();
        assert!(path.ends_with(".pu/swarms"), "unexpected path: {path:?}");
    }

    #[test]
    fn given_project_root_should_build_triggers_dir() {
        let root = Path::new("/projects/myapp");
        assert_eq!(
            triggers_dir(root),
            PathBuf::from("/projects/myapp/.pu/triggers")
        );
    }

    #[test]
    fn given_global_triggers_dir_should_live_under_home_pu() {
        let path = global_triggers_dir().unwrap();
        assert!(path.ends_with(".pu/triggers"), "unexpected path: {path:?}");
    }
}
