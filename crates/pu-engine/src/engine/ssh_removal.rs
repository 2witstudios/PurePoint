//! Machines over SSH were removed. What they left in `~/.pu` is deleted
//! once, when the daemon that owns it starts (a later start finds nothing to
//! delete): the registry with its lock and interrupted writes, and
//! `machines/`, the forwards' folder. Mesh machines' sockets are in
//! `mesh/machines/` and stay. Nothing outside `~/.pu` was PurePoint's:
//! `~/.ssh` is never touched.
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use super::Engine;
use super::point_guard_removal::remove;

impl Engine {
    /// `pu_dir` is `~/.pu`: call this only from the daemon that owns it.
    pub fn start_ssh_removal(&self, pu_dir: PathBuf) {
        tokio::task::spawn_blocking(move || remove_ssh_files(&pu_dir));
    }
}

fn remove_ssh_files(pu_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(pu_dir) else {
        return;
    };
    for entry in entries.flatten() {
        if is_ssh_leftover(&entry.file_name()) {
            remove(&entry.path(), "SSH machines");
        }
    }
}

/// `.machines.json.tmp.<uuid>` is a write that was interrupted.
fn is_ssh_leftover(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    matches!(&*name, "machines.json" | "machines.json.lock" | "machines")
        || name.starts_with(".machines.json.tmp.")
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

    #[test]
    fn given_ssh_machines_should_remove_only_their_files_and_do_it_twice_safely() {
        let tmp = tempfile::tempdir().unwrap();
        let pu = tmp.path();
        let forward = pu.join("machines/7f1c2a3b-0000-4000-8000-000000000001");
        std::fs::create_dir_all(&forward).unwrap();
        for name in ["daemon.sock", "forward.lock", "forward.pid", "cli-7.sock"] {
            std::fs::write(forward.join(name), "").unwrap();
        }
        let mesh = pu.join("mesh/machines/m-mini");
        std::fs::create_dir_all(&mesh).unwrap();
        std::fs::write(mesh.join("daemon.sock"), "").unwrap();
        for name in [
            // An unreadable registry goes too.
            "machines.json",
            "machines.json.lock",
            ".machines.json.tmp.0b6c",
            "machines.json.backup",
            "daemon.sock.projects.json",
        ] {
            std::fs::write(pu.join(name), "not json").unwrap();
        }

        for _ in 0..2 {
            remove_ssh_files(pu);
            assert_eq!(
                names(pu),
                ["daemon.sock.projects.json", "machines.json.backup", "mesh"]
            );
            assert_eq!(names(&mesh), ["daemon.sock"]);
        }
    }

    #[test]
    fn given_no_pu_folder_should_do_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        remove_ssh_files(&tmp.path().join("missing"));
        assert!(names(tmp.path()).is_empty());
    }

    /// A junction, as a directory symlink needs a privilege.
    #[cfg(windows)]
    #[test]
    fn given_a_junction_should_remove_it_and_keep_its_target() {
        let tmp = tempfile::tempdir().unwrap();
        let (pu, kept) = (tmp.path().join(".pu"), tmp.path().join("kept"));
        std::fs::create_dir_all(&pu).unwrap();
        std::fs::create_dir_all(kept.join("inside")).unwrap();
        let made = pu_core::process::command("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(pu.join("machines"))
            .arg(&kept)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");

        remove_ssh_files(&pu);

        assert!(names(&pu).is_empty());
        assert_eq!(names(&kept), ["inside"]);
    }

    #[cfg(unix)]
    #[test]
    fn given_links_should_remove_them_and_keep_their_targets() {
        let tmp = tempfile::tempdir().unwrap();
        let (pu, kept) = (tmp.path().join(".pu"), tmp.path().join("kept"));
        std::fs::create_dir_all(&pu).unwrap();
        std::fs::create_dir_all(kept.join("inside")).unwrap();
        std::fs::write(kept.join("registry"), "{}").unwrap();
        std::os::unix::fs::symlink(&kept, pu.join("machines")).unwrap();
        std::os::unix::fs::symlink(kept.join("registry"), pu.join("machines.json")).unwrap();

        remove_ssh_files(&pu);

        assert!(names(&pu).is_empty());
        assert_eq!(names(&kept), ["inside", "registry"]);
    }
}
