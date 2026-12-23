//! The systemd service `pu daemon install` wrote, brought up to date by the
//! daemon it runs (MESH-RUN.8).
//!
//! By default systemd stops a whole service when the kernel kills one of its
//! processes for memory, so one build that ate the machine's memory took the
//! daemon and every agent with it. `OOMPolicy=continue` loses only that
//! process. A service installed before this has no such line: the daemon adds
//! it once, at startup.

use std::path::Path;

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
const UNIT: &str = "systemd/user/pu-engine.service";

/// `unit` with `OOMPolicy=continue`, or `None` when it already says what to
/// do (whatever it says is the person's choice) or isn't a service.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn surviving_oom(unit: &str) -> Option<String> {
    if unit
        .lines()
        .any(|line| line.trim_start().starts_with("OOMPolicy"))
    {
        return None;
    }
    let (before, after) = unit.split_once("[Service]\n")?;
    Some(format!("{before}[Service]\nOOMPolicy=continue\n{after}"))
}

/// Update the service file under `config` and have systemd read it, which
/// applies it to the running service too. A link is left alone: something
/// else manages that file. True when it was changed.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn update(config: &Path, reload: &dyn Fn() -> bool) -> std::io::Result<bool> {
    let file = config.join(UNIT);
    match std::fs::symlink_metadata(&file) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    }
    let Some(updated) = surviving_oom(&std::fs::read_to_string(&file)?) else {
        return Ok(false);
    };
    let staged = file.with_extension("service.new");
    std::fs::write(&staged, updated)?;
    std::fs::rename(&staged, &file)?;
    if !reload() {
        tracing::warn!("systemd will read the updated PurePoint service at its next start");
    }
    Ok(true)
}

/// Bring this machine's service up to date, in the background.
#[cfg(target_os = "linux")]
pub fn start_update() {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| Some(std::path::PathBuf::from(std::env::var_os("HOME")?).join(".config")));
    let Some(config) = config else { return };
    tokio::task::spawn_blocking(move || {
        let reload = || {
            std::process::Command::new("systemctl")
                .args(["--user", "daemon-reload"])
                .stdin(std::process::Stdio::null())
                .output()
                .is_ok_and(|output| output.status.success())
        };
        match update(&config, &reload) {
            Ok(true) => {
                tracing::info!("the PurePoint service now survives an agent running out of memory")
            }
            Ok(false) => {}
            Err(error) => tracing::warn!(%error, "could not update the PurePoint service"),
        }
    });
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    const OLD: &str = "[Unit]\nDescription=x\n\n[Service]\nType=simple\nKillMode=mixed\n\n[Install]\nWantedBy=default.target\n";

    fn installed(content: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let config = tempfile::tempdir().unwrap();
        let file = config.path().join(UNIT);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, content).unwrap();
        (config, file)
    }

    #[test]
    fn given_an_older_service_should_add_the_policy_once_and_reload() {
        let (config, file) = installed(OLD);
        let reloads = Cell::new(0);
        let reload = || {
            reloads.set(reloads.get() + 1);
            true
        };

        assert!(update(config.path(), &reload).unwrap());
        assert!(!update(config.path(), &reload).unwrap());

        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            OLD.replace("[Service]\n", "[Service]\nOOMPolicy=continue\n")
        );
        assert_eq!(reloads.get(), 1);
        assert_eq!(
            std::fs::read_dir(file.parent().unwrap()).unwrap().count(),
            1
        );
    }

    #[test]
    fn given_the_persons_own_policy_or_no_service_should_change_nothing() {
        let chosen = OLD.replace("KillMode", "OOMPolicy=kill\nKillMode");
        let (config, file) = installed(&chosen);
        assert!(!update(config.path(), &|| panic!("nothing to reload")).unwrap());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), chosen);

        let none = tempfile::tempdir().unwrap();
        assert!(!update(none.path(), &|| panic!("nothing to reload")).unwrap());
    }
}
