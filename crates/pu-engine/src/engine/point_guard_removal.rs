//! Point Guard and its Node bridge were removed. What they left on this
//! machine is deleted once, when the daemon that owns `~/.pu` starts (a
//! later start finds nothing to delete):
//!
//! - in `~/.pu`: the chat's owner file, its conversations, the bridge
//!   payloads and the bridge's hand-off socket;
//! - on Linux: the systemd user unit `pu phone` installed (disabled and
//!   stopped first) and the bridge's state folder.
//!
//! While that service can't be stopped, everything stays for the next start:
//! it runs from these files.
//!
//! The apps delete what they own. `~/.pi/agent` belongs to the person's own
//! Pi and is never touched.
use std::io;
use std::path::{Path, PathBuf};

use super::Engine;

#[cfg(any(target_os = "linux", test))]
const UNIT: &str = "pu-pointguard.service";

impl Engine {
    /// `pu_dir` is `~/.pu`: call this only from the daemon that owns it.
    pub fn start_point_guard_removal(&self, pu_dir: PathBuf) {
        tokio::task::spawn_blocking(move || {
            #[cfg(target_os = "linux")]
            if let Ok(home) = pu_core::paths::home_dir() {
                if !remove_unit(
                    &config_dir(std::env::var_os("XDG_CONFIG_HOME"), &home),
                    Path::new("/proc/self/cgroup"),
                    &systemctl,
                ) {
                    return;
                }
                remove(&state_dir(std::env::var_os("XDG_STATE_HOME"), &home));
            }
            for path in leftovers(&pu_dir) {
                remove(&path);
            }
        });
    }
}

/// Everything in `~/.pu`, on every OS.
fn leftovers(pu_dir: &Path) -> [PathBuf; 4] {
    [
        pu_dir.join("daemon.sock.projects.point-guard.json"),
        pu_dir.join("point-guard-conversations"),
        pu_dir.join("pointguard"),
        pu_dir.join("mesh").join("device.sock"),
    ]
}

/// Delete `path`, a file or a whole folder; a link goes, never its target.
fn remove(path: &Path) {
    let removed = std::fs::symlink_metadata(path).and_then(|meta| {
        if meta.is_dir() {
            std::fs::remove_dir_all(path)
        } else {
            std::fs::remove_file(path)
        }
    });
    match removed {
        Ok(()) => tracing::info!(path = %path.display(), "removed what Point Guard left"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        // Tried again at the next start.
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "could not remove what Point Guard left");
        }
    }
}

/// `$XDG_STATE_HOME` (`~/.local/state`) as the bridge read it: a relative
/// value is ignored.
#[cfg(any(target_os = "linux", test))]
fn state_dir(xdg: Option<std::ffi::OsString>, home: &Path) -> PathBuf {
    xdg_or(xdg, home, ".local/state").join("purepoint/point-guard")
}

#[cfg(any(target_os = "linux", test))]
fn config_dir(xdg: Option<std::ffi::OsString>, home: &Path) -> PathBuf {
    xdg_or(xdg, home, ".config")
}

#[cfg(any(target_os = "linux", test))]
fn xdg_or(xdg: Option<std::ffi::OsString>, home: &Path, default: &str) -> PathBuf {
    xdg.map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(default))
}

/// Whether `cgroup` (`/proc/self/cgroup`) puts this daemon inside the unit:
/// Point Guard's Pi started it with `pu`, on a machine with no daemon
/// service, and neither `setsid` nor an update's `exec` leaves the cgroup.
#[cfg(any(target_os = "linux", test))]
fn in_unit(cgroup: &str) -> bool {
    cgroup
        .lines()
        .any(|line| line.split(['/', ':']).any(|part| part == UNIT))
}

/// Disable and stop the unit, delete its file, then have systemd forget it.
/// False while the service may still run; its file then stays, so the next
/// start tries again.
///
/// Stopping the unit kills everything in its cgroup. When this daemon is in
/// there (`cgroup`, its `/proc/self/cgroup`, says), the unit is only disabled:
/// it ends at logout or reboot.
#[cfg(any(target_os = "linux", test))]
fn remove_unit(config: &Path, cgroup: &Path, systemctl: &dyn Fn(&[&str]) -> bool) -> bool {
    let unit = config.join("systemd/user").join(UNIT);
    if std::fs::symlink_metadata(&unit).is_err() {
        return true;
    }
    if in_unit(&std::fs::read_to_string(cgroup).unwrap_or_default()) {
        systemctl(&["disable", UNIT]);
        return false;
    }
    if !systemctl(&["disable", "--now", UNIT]) {
        return false;
    }
    remove(&unit);
    systemctl(&["daemon-reload"]);
    true
}

#[cfg(target_os = "linux")]
fn systemctl(args: &[&str]) -> bool {
    let ran = std::process::Command::new("systemctl")
        .arg("--user")
        .args(args)
        .stdin(std::process::Stdio::null())
        .output();
    match ran {
        Ok(output) if output.status.success() => return true,
        Ok(output) => tracing::warn!(
            ?args,
            error = %String::from_utf8_lossy(&output.stderr).trim(),
            "systemctl --user failed while removing the Point Guard service"
        ),
        Err(error) => tracing::warn!(?args, %error, "could not run systemctl"),
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// A fake `/proc/self/cgroup` of a daemon running in `unit`.
    fn cgroup_file(dir: &Path, unit: &str) -> PathBuf {
        let path = dir.join("cgroup");
        let slice = "/user.slice/user-1000.slice/user@1000.service/app.slice";
        std::fs::write(&path, format!("0::{slice}/{unit}\n")).unwrap();
        path
    }

    #[test]
    fn given_what_point_guard_left_in_the_pu_folder_should_remove_only_it() {
        let home = tempfile::tempdir().unwrap();
        let pu = home.path().join(".pu");
        let pi = home.path().join(".pi/agent");
        std::fs::create_dir_all(pu.join("point-guard-conversations/scope")).unwrap();
        std::fs::create_dir_all(pu.join("pointguard/0.17.0/bin")).unwrap();
        std::fs::create_dir_all(pu.join("mesh")).unwrap();
        std::fs::create_dir_all(&pi).unwrap();
        for file in [
            "daemon.sock.projects.json",
            "daemon.sock.projects.point-guard.json",
            "point-guard-conversations/scope/id.json",
            "pointguard/0.17.0/bin/node",
            "mesh/device.sock",
            "mesh/policy.json",
        ] {
            std::fs::write(pu.join(file), "{}").unwrap();
        }
        std::fs::write(pi.join("auth.json"), "{}").unwrap();

        // The next start finds nothing to do.
        for _ in 0..2 {
            for path in leftovers(&pu) {
                remove(&path);
            }
        }

        assert_eq!(names(&pu), ["daemon.sock.projects.json", "mesh"]);
        assert_eq!(names(&pu.join("mesh")), ["policy.json"]);
        assert_eq!(names(&pi), ["auth.json"]);
    }

    #[cfg(unix)]
    #[test]
    fn given_a_linked_folder_should_remove_the_link_and_keep_its_target() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("keep"), "").unwrap();
        let link = dir.path().join("pointguard");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        remove(&link);

        assert_eq!(names(dir.path()), ["target"]);
        assert_eq!(names(&target), ["keep"]);
    }

    #[test]
    fn given_the_phone_service_should_disable_it_before_deleting_its_unit() {
        let home = tempfile::tempdir().unwrap();
        let config = config_dir(None, home.path());
        let units = config.join("systemd/user");
        std::fs::create_dir_all(&units).unwrap();
        std::fs::write(units.join(UNIT), "[Unit]").unwrap();
        std::fs::write(units.join("pu-engine.service"), "[Unit]").unwrap();
        let calls = std::cell::RefCell::new(Vec::new());
        let systemctl = |args: &[&str]| {
            let there = units.join(UNIT).exists();
            calls.borrow_mut().push((args.join(" "), there));
            true
        };

        let cgroup = cgroup_file(home.path(), "pu-engine.service");
        assert!(remove_unit(&config, &cgroup, &systemctl));
        assert!(remove_unit(&config, &cgroup, &systemctl));

        assert_eq!(names(&units), ["pu-engine.service"]);
        assert_eq!(
            *calls.borrow(),
            [
                (format!("disable --now {UNIT}"), true),
                ("daemon-reload".to_string(), false)
            ]
        );
    }

    #[test]
    fn given_a_service_that_could_not_be_stopped_should_keep_its_unit_and_try_again() {
        let home = tempfile::tempdir().unwrap();
        let units = home.path().join("systemd/user");
        std::fs::create_dir_all(&units).unwrap();
        std::fs::write(units.join(UNIT), "[Unit]").unwrap();

        let cgroup = cgroup_file(home.path(), "pu-engine.service");
        assert!(!remove_unit(home.path(), &cgroup, &|_| false));
        assert_eq!(names(&units), [UNIT]);

        assert!(remove_unit(home.path(), &cgroup, &|_| true));
        assert!(names(&units).is_empty());
    }

    #[test]
    fn given_a_daemon_inside_the_service_should_disable_it_without_stopping_it() {
        let home = tempfile::tempdir().unwrap();
        let units = home.path().join("systemd/user");
        std::fs::create_dir_all(&units).unwrap();
        std::fs::write(units.join(UNIT), "[Unit]").unwrap();
        let calls = std::cell::RefCell::new(Vec::new());
        let systemctl = |args: &[&str]| {
            calls.borrow_mut().push(args.join(" "));
            true
        };

        let inside = cgroup_file(home.path(), UNIT);
        assert!(!remove_unit(home.path(), &inside, &systemctl));

        assert_eq!(*calls.borrow(), [format!("disable {UNIT}")]);
        assert_eq!(names(&units), [UNIT]);

        // A later start, outside the service, finishes.
        let outside = cgroup_file(home.path(), "pu-engine.service");
        assert!(remove_unit(home.path(), &outside, &systemctl));
        assert_eq!(
            calls.borrow()[1..],
            [format!("disable --now {UNIT}"), "daemon-reload".to_string()]
        );
        assert!(names(&units).is_empty());
    }

    #[test]
    fn given_a_cgroup_should_tell_whether_the_daemon_is_inside_the_service() {
        let app = "/user.slice/user-1000.slice/user@1000.service/app.slice";
        for inside in [
            format!("0::{app}/{UNIT}\n"),
            format!("0::{app}/{UNIT}/runs\n"),
            format!("2:cpu:/\n1:name=systemd:{app}/{UNIT}\n"),
        ] {
            assert!(in_unit(&inside), "{inside}");
        }
        for outside in [
            String::new(),
            format!("0::{app}/pu-engine.service\n"),
            format!("0::{app}/not-{UNIT}\n"),
        ] {
            assert!(!in_unit(&outside), "{outside}");
        }
    }

    #[test]
    fn given_xdg_state_home_should_use_it_only_when_absolute() {
        let home = tempfile::tempdir().unwrap();
        let absolute = home.path().join("state");
        assert_eq!(
            state_dir(Some(absolute.clone().into()), home.path()),
            absolute.join("purepoint/point-guard")
        );
        for unset in [None, Some("state".into())] {
            assert_eq!(
                state_dir(unset, home.path()),
                home.path().join(".local/state/purepoint/point-guard")
            );
        }
    }
}
