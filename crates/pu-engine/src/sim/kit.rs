//! The engines on disk: a private Node and two npm packages, installed on first use.
//!
//! Everything is pinned and checked before it runs: Node by the SHA-256 of its archive,
//! the packages by the integrity hashes of an npm lockfile built into the daemon. Their
//! install scripts never run. A version set is unpacked beside its place and renamed into
//! it, so a half-finished install is never used, and one no daemon uses any more is
//! deleted after the next install.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fs4::{FileExt, TryLockError};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use super::procs::{self, Owner};
use super::seams::Progress;
use super::{SimError, SimResult};

const NODE: &str = "24.24.0";
/// Names the version set. Changing Node or a package must change it.
const VERSIONS: &str = "node-24.24.0_expo-device-hub-0.30.0_agent-device-0.22.13";
const PACKAGE: &str = include_str!("../../assets/sim/package.json");
const LOCKFILE: &str = include_str!("../../assets/sim/package-lock.json");

const NODE_SITE: &str = "https://nodejs.org/dist";
/// Longest without a byte arriving.
const STALLED: Duration = Duration::from_secs(60);
const UNPACK_PATIENCE: Duration = Duration::from_secs(5 * 60);
const PACKAGES_PATIENCE: Duration = Duration::from_secs(15 * 60);
/// How the folder of an install under way starts.
const INSTALLING: &str = "installing-";
/// For another daemon's install.
const LOCK_PATIENCE: Duration = Duration::from_secs(20 * 60);

/// Node's archive for this machine: its name's end, and its SHA-256.
fn node_archive(os: &str, arch: &str) -> Option<(&'static str, &'static str)> {
    Some(match (os, arch) {
        ("macos", "aarch64") => (
            "darwin-arm64.tar.gz",
            "a729e07b7a04780eaf657544ab0a6d6c25a64a06f835cbc4caf50d9fe4126e14",
        ),
        ("macos", "x86_64") => (
            "darwin-x64.tar.gz",
            "584e8ea7a28ae61bd74d550c23883026b6febf7c0def35588a0ff62128875272",
        ),
        ("linux", "aarch64") => (
            "linux-arm64.tar.gz",
            "b6f6681e3560e4d61ffbcd6686e25640624276f4b6b28015647bbeee0fb9a5a8",
        ),
        ("linux", "x86_64") => (
            "linux-x64.tar.gz",
            "dde10a3a9dc4b3a942ecd0aef322dd9ed3ad869eebe7988cfba8101efd6ea937",
        ),
        ("windows", "x86_64") => (
            "win-x64.zip",
            "97cde0e6f2bfc44422cdb37ea507ca06f257b8bd70852ee532d44684e46561fc",
        ),
        ("windows", "aarch64") => (
            "win-arm64.zip",
            "e182bd1026a6811c5ef22d8380dcc0bbb78006f752ee911f830f9b418e0da22f",
        ),
        _ => return None,
    })
}

/// An installed version set. In use while this lives, so no daemon deletes it.
#[derive(Debug)]
pub struct Kit {
    root: PathBuf,
    _in_use: std::fs::File,
}

impl Kit {
    /// This kit's Node running `script`, a path below `node_modules`. `run` is on its
    /// command line, which is how [`procs::sweep`] knows it.
    pub fn node(&self, run: &Path, script: &str) -> Command {
        let mut report = std::ffi::OsString::from("--report-directory=");
        report.push(run);
        let mut command = Command::from(pu_core::process::command(self.root.join(node_name())));
        procs::clean(&mut command);
        command.arg(report).arg(self.module(script));
        command
    }

    pub fn module(&self, path: &str) -> PathBuf {
        self.root.join("node_modules").join(path)
    }
}

pub(super) fn node_name() -> &'static str {
    if cfg!(windows) { "node.exe" } else { "node" }
}

/// Where a kit comes from.
#[derive(Clone)]
struct Source {
    archive: String,
    sha256: String,
    /// The kit's folder name.
    versions: String,
    package: String,
    lockfile: String,
}

/// Installs the kit once, and hands it out.
pub struct Kits {
    /// `~/.pu/sim`.
    shared: PathBuf,
    owner: Owner,
    source: Option<Source>,
    ready: Mutex<Option<Arc<Kit>>>,
    installing: tokio::sync::Mutex<()>,
}

fn failed(what: &str) -> impl Fn(std::io::Error) -> SimError {
    move |error| {
        SimError::new(
            "SIM_INSTALL_FAILED",
            format!("Could not install simulator support: {what}: {error}"),
        )
    }
}

fn refused(what: impl std::fmt::Display) -> SimError {
    SimError::new(
        "SIM_INSTALL_FAILED",
        format!("Could not install simulator support: {what}"),
    )
}

impl Kits {
    /// Every version set's folder.
    pub fn folder(&self) -> &Path {
        &self.shared
    }

    pub fn new(shared: PathBuf) -> Self {
        let archive = node_archive(std::env::consts::OS, std::env::consts::ARCH);
        Self {
            shared,
            owner: Owner::default(),
            source: archive.map(|(end, sha256)| Source {
                archive: format!("{NODE_SITE}/v{NODE}/node-v{NODE}-{end}"),
                sha256: sha256.into(),
                versions: VERSIONS.into(),
                package: PACKAGE.into(),
                lockfile: LOCKFILE.into(),
            }),
            ready: Mutex::default(),
            installing: tokio::sync::Mutex::default(),
        }
    }

    /// Records what an install runs as `owner`'s.
    pub fn owned_by(mut self, owner: Owner) -> Self {
        self.owner = owner;
        self
    }

    /// An installed kit in `shared` whose Node is a shell script.
    #[cfg(all(test, unix))]
    pub fn with_node(shared: &Path, script: &str) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let root = shared.join("node-test");
        std::fs::create_dir_all(&root).unwrap();
        let node = root.join(node_name());
        std::fs::write(&node, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
        let kits = Self::new(shared.into());
        *kits.ready.lock().unwrap() = Some(Arc::new(Kit {
            _in_use: std::fs::File::create(root.join("in-use")).unwrap(),
            root,
        }));
        kits
    }

    /// The kit if it is ready: nothing is installed.
    pub fn installed(&self) -> SimResult<Arc<Kit>> {
        let ready = self.ready.lock().unwrap_or_else(|e| e.into_inner());
        ready
            .clone()
            .ok_or_else(|| SimError::new("SIM_NOT_READY", "simulator support is not installed yet"))
    }

    /// The kit, installed first if it has to be.
    pub async fn ready(&self, progress: &Progress) -> SimResult<Arc<Kit>> {
        let _installing = self.installing.lock().await;
        if let Ok(kit) = self.installed() {
            return Ok(kit);
        }
        let source = self.source.as_ref().ok_or_else(|| {
            SimError::new(
                "SIM_UNAVAILABLE",
                "simulators do not run on this kind of computer",
            )
        })?;
        let kit = Arc::new(self.install(source, progress).await?);
        *self.ready.lock().unwrap_or_else(|e| e.into_inner()) = Some(kit.clone());
        Ok(kit)
    }

    async fn install(&self, source: &Source, progress: &Progress) -> SimResult<Kit> {
        std::fs::create_dir_all(&self.shared).map_err(failed("its folder"))?;
        let _lock = lock_file(&self.shared.join("install.lock"), progress).await?;
        let root = self.shared.join(&source.versions);
        if !root.join(node_name()).exists() {
            delete_cut_short(&self.shared);
            // A folder of its own: what an install that was cut short left running may
            // still write in its own.
            let making = tempfile::Builder::new()
                .prefix(INSTALLING)
                .tempdir_in(&self.shared)
                .map_err(failed("its folder"))?;
            make(source, making.path(), progress, &self.owner).await?;
            let _ = std::fs::remove_dir_all(&root);
            pu_core::fs_retry::rename(making.path(), &root)
                .map_err(failed("moving it into place"))?;
        }
        let in_use = std::fs::File::create(root.join("in-use")).map_err(failed("its folder"))?;
        FileExt::lock_shared(&in_use).map_err(failed("its folder"))?;
        delete_unused(&self.shared, &source.versions);
        Ok(Kit {
            root,
            _in_use: in_use,
        })
    }
}

/// Holds the lock two daemons' installs share.
async fn lock_file(path: &Path, progress: &Progress) -> SimResult<std::fs::File> {
    let file = std::fs::File::create(path).map_err(failed("its lock"))?;
    let deadline = tokio::time::Instant::now() + LOCK_PATIENCE;
    loop {
        match FileExt::try_lock(&file) {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if tokio::time::Instant::now() < deadline => {
                progress(
                    "Waiting for another PurePoint to install simulator support",
                    None,
                );
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            Err(TryLockError::WouldBlock) => {
                return Err(refused("another install did not finish"));
            }
            Err(TryLockError::Error(error)) => return Err(failed("its lock")(error)),
        }
    }
}

/// Deletes what earlier installs left. The caller holds the lock, so none is under way.
fn delete_cut_short(shared: &Path) {
    let Ok(entries) = std::fs::read_dir(shared) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with(INSTALLING) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Deletes other version sets that no running daemon holds.
fn delete_unused(shared: &Path, keep: &str) {
    let Ok(entries) = std::fs::read_dir(shared) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("node-") || name == keep {
            continue;
        }
        let unused = std::fs::File::open(entry.path().join("in-use"))
            .is_ok_and(|file| FileExt::try_lock(&file).is_ok());
        if unused {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

async fn make(source: &Source, to: &Path, progress: &Progress, owner: &Owner) -> SimResult<()> {
    let unpacked = to.join("node-dist");
    std::fs::create_dir_all(&unpacked).map_err(failed("its folder"))?;
    let archive = to.join("node-archive");
    download(source, &archive, progress).await?;

    progress("Unpacking simulator support", None);
    // Part of macOS, Windows and every Linux; Windows's reads zip files too.
    let mut tar = Command::from(pu_core::process::command(if cfg!(windows) {
        "tar.exe"
    } else {
        "tar"
    }));
    tar.arg("-xf").arg(&archive).arg("-C").arg(&unpacked);
    tar.arg("--strip-components=1");
    let output = procs::run_owned(tar, UNPACK_PATIENCE, owner).await?;
    if !output.ok {
        return Err(refused(output.complaint()));
    }
    std::fs::remove_file(&archive).map_err(failed("cleaning up"))?;

    progress("Downloading simulator support (first use only)", Some(60));
    std::fs::write(to.join("package.json"), &source.package).map_err(failed("its files"))?;
    std::fs::write(to.join("package-lock.json"), &source.lockfile).map_err(failed("its files"))?;
    let (node, npm) = if cfg!(windows) {
        ("node.exe", "node_modules/npm/bin/npm-cli.js")
    } else {
        ("bin/node", "lib/node_modules/npm/bin/npm-cli.js")
    };
    let mut ci = Command::from(pu_core::process::command(unpacked.join(node)));
    procs::clean(&mut ci);
    ci.arg(unpacked.join(npm))
        .args(["ci", "--ignore-scripts", "--no-audit", "--no-fund"])
        .args(["--no-update-notifier", "--loglevel=error"])
        .arg("--cache")
        .arg(to.join("npm-cache"))
        // The person's own npm settings (a registry, a token) are not this install's.
        .arg("--userconfig")
        .arg(to.join("npmrc"))
        .arg("--globalconfig")
        .arg(to.join("npmrc-global"))
        .current_dir(to);
    let output = procs::run_owned(ci, PACKAGES_PATIENCE, owner).await?;
    if !output.ok {
        return Err(refused(output.complaint()));
    }
    // Only Node itself is needed from here on: npm and its headers are most of it.
    pu_core::fs_retry::rename(unpacked.join(node), to.join(node_name())).map_err(failed("Node"))?;
    for left in ["node-dist", "npm-cache"] {
        let _ = std::fs::remove_dir_all(to.join(left));
    }
    Ok(())
}

async fn download(source: &Source, to: &Path, progress: &Progress) -> SimResult<()> {
    let offline = |error: reqwest::Error| refused(format!("the download failed: {error}"));
    let stalled = |_| refused("the download stalled");
    // reqwest has no crypto provider of its own (`rustls-no-provider`).
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .build()
        .map_err(offline)?;
    let message = "Downloading simulator support (first use only)";
    progress(message, Some(0));
    let mut response = tokio::time::timeout(STALLED, client.get(&source.archive).send())
        .await
        .map_err(stalled)?
        .and_then(reqwest::Response::error_for_status)
        .map_err(offline)?;
    let whole = response.content_length().filter(|n| *n > 0);
    let mut file = tokio::fs::File::create(to)
        .await
        .map_err(failed("saving"))?;
    let (mut hash, mut got, mut told) = (Sha256::new(), 0_u64, 0);
    while let Some(chunk) = tokio::time::timeout(STALLED, response.chunk())
        .await
        .map_err(stalled)?
        .map_err(offline)?
    {
        hash.update(&chunk);
        file.write_all(&chunk).await.map_err(failed("saving"))?;
        got += chunk.len() as u64;
        // About half of the whole download, and the only part that can be measured.
        let percent = whole.map_or(0, |whole| (got.min(whole) * 50 / whole) as u8);
        if percent > told {
            told = percent;
            progress(message, Some(percent));
        }
    }
    file.flush().await.map_err(failed("saving"))?;
    let hash: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if hash != source.sha256 {
        let _ = tokio::fs::remove_file(to).await;
        return Err(refused("the download is not what it should be"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_the_pins_should_name_one_version_set_with_every_package_hashed() {
        let package: serde_json::Value = serde_json::from_str(PACKAGE).unwrap();
        let named: Vec<String> = package["dependencies"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, version)| format!("{name}-{}", version.as_str().unwrap()))
            .collect();
        for part in named.iter().chain([&format!("node-{NODE}")]) {
            assert!(VERSIONS.split('_').any(|v| v == part), "{part}");
        }
        let lock: serde_json::Value = serde_json::from_str(LOCKFILE).unwrap();
        for (name, package) in lock["packages"].as_object().unwrap() {
            if name.is_empty() {
                assert_eq!(package["dependencies"], self::package_dependencies());
                continue;
            }
            let hash = package["integrity"].as_str().unwrap_or_default();
            assert!(hash.starts_with("sha512-"), "{name}");
            let from = package["resolved"].as_str().unwrap_or_default();
            assert!(from.starts_with("https://registry.npmjs.org/"), "{name}");
        }
    }

    fn package_dependencies() -> serde_json::Value {
        serde_json::from_str::<serde_json::Value>(PACKAGE).unwrap()["dependencies"].clone()
    }

    #[cfg(unix)]
    mod install {
        use std::os::unix::fs::PermissionsExt;

        use super::*;

        /// A "Node" that is a shell script: `npm ci` makes `node_modules`, and says how
        /// it was called.
        fn archive(dir: &Path, script: &str) -> (Vec<u8>, String) {
            let dist = dir.join("node-v1");
            std::fs::create_dir_all(dist.join("bin")).unwrap();
            let node = dist.join("bin/node");
            std::fs::write(&node, format!("#!/bin/sh\n{script}")).unwrap();
            std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
            let file = dir.join("node.tar.gz");
            let made = std::process::Command::new("tar")
                .arg("-czf")
                .arg(&file)
                .arg("-C")
                .arg(dir)
                .arg("node-v1")
                .status()
                .unwrap();
            assert!(made.success());
            let bytes = std::fs::read(file).unwrap();
            let hash = Sha256::digest(&bytes);
            let hash = hash.iter().map(|b| format!("{b:02x}")).collect();
            (bytes, hash)
        }

        /// Serves `bytes` to every request, counting them.
        async fn site(bytes: Vec<u8>) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = format!("http://{}/node", listener.local_addr().unwrap());
            let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let served = count.clone();
            tokio::spawn(async move {
                while let Ok((mut socket, _)) = listener.accept().await {
                    served.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let mut request = [0; 4096];
                    let _ = tokio::io::AsyncReadExt::read(&mut socket, &mut request).await;
                    let head = format!(
                        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                        bytes.len()
                    );
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(&bytes).await;
                }
            });
            (address, count)
        }

        async fn kits(
            shared: &Path,
            script: &str,
        ) -> (Kits, Arc<std::sync::atomic::AtomicUsize>, tempfile::TempDir) {
            let dir = tempfile::tempdir().unwrap();
            let (bytes, sha256) = archive(dir.path(), script);
            let (archive, count) = site(bytes).await;
            let mut kits = Kits::new(shared.to_path_buf());
            kits.source = Some(Source {
                archive,
                sha256,
                versions: "node-test".into(),
                package: "{}".into(),
                lockfile: "{}".into(),
            });
            (kits, count, dir)
        }

        /// Folders of installs under way or cut short.
        fn installing(shared: &Path) -> Vec<PathBuf> {
            let entries = std::fs::read_dir(shared).unwrap().flatten();
            entries
                .filter(|e| e.file_name().to_string_lossy().starts_with(INSTALLING))
                .map(|e| e.path())
                .collect()
        }

        fn quiet() -> Progress {
            Arc::new(|_: &str, _| {})
        }

        const WORKS: &str = "mkdir node_modules; echo \"$@\" > node_modules/called\n";

        #[tokio::test]
        async fn given_a_first_use_should_install_once_without_install_scripts() {
            let shared = tempfile::tempdir().unwrap();
            let old = shared.path().join("node-old");
            std::fs::create_dir(&old).unwrap();
            std::fs::write(old.join("in-use"), "").unwrap();
            let (kits, count, _dir) = kits(shared.path(), WORKS).await;
            assert_eq!(kits.installed().unwrap_err().code, "SIM_NOT_READY");
            let said = Arc::new(Mutex::new(Vec::new()));
            let progress: Progress = {
                let said = said.clone();
                Arc::new(move |line: &str, percent| {
                    said.lock().unwrap().push((line.to_string(), percent));
                })
            };
            let kit = kits.ready(&progress).await.unwrap();
            let called = std::fs::read_to_string(kit.module("called")).unwrap();
            assert!(called.contains(" ci --ignore-scripts "), "{called}");
            assert!(kit.root.join("node").exists());
            assert!(!kit.root.join("node-dist").exists());
            assert!(installing(shared.path()).is_empty());
            assert!(!old.exists(), "a version set nobody uses is deleted");
            assert!(said.lock().unwrap().iter().any(|(_, p)| *p == Some(50)));
            kits.ready(&progress).await.unwrap();
            // Another daemon finds it there.
            let mut other = Kits::new(shared.path().to_path_buf());
            other.source = kits.source.clone();
            other.ready(&quiet()).await.unwrap();
            assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 1);
        }

        #[tokio::test]
        async fn given_a_version_set_in_use_should_leave_it() {
            let shared = tempfile::tempdir().unwrap();
            let old = shared.path().join("node-old");
            std::fs::create_dir(&old).unwrap();
            let held = std::fs::File::create(old.join("in-use")).unwrap();
            FileExt::lock_shared(&held).unwrap();
            let (kits, _, _dir) = kits(shared.path(), WORKS).await;
            kits.ready(&quiet()).await.unwrap();
            assert!(old.exists());
        }

        #[tokio::test]
        async fn given_an_install_should_be_the_daemons_own_in_a_folder_of_its_own() {
            use crate::engine_state::{EngineState, Limits};
            let shared = tempfile::tempdir().unwrap();
            // Its npm may still run and write there.
            let cut_short = shared.path().join("installing-before");
            std::fs::create_dir(&cut_short).unwrap();
            let s = shared.path().display();
            let script =
                format!("touch {s}/runs; while [ ! -e {s}/go ]; do sleep 0.02; done\n{WORKS}");
            let (kits, _, _dir) = kits(shared.path(), &script).await;
            let home = tempfile::tempdir().unwrap();
            let state = EngineState::open(home.path(), "none", None, Limits::default()).unwrap();
            let owner = Owner::default();
            owner.record_in(state.clone());
            let kits = Arc::new(kits.owned_by(owner));
            let install = tokio::spawn({
                let kits = kits.clone();
                async move { kits.ready(&quiet()).await.map(|_| ()) }
            });
            while !shared.path().join("runs").exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            // A daemon killed now takes npm with it.
            assert_eq!(state.owned_processes().await.unwrap().len(), 1);
            let folders = installing(shared.path());
            assert!(folders.len() == 1 && folders[0] != cut_short, "{folders:?}");
            std::fs::write(shared.path().join("go"), "").unwrap();
            install.await.unwrap().unwrap();
            assert!(installing(shared.path()).is_empty());
        }

        #[tokio::test]
        async fn given_other_bytes_should_run_nothing_and_leave_nothing() {
            let shared = tempfile::tempdir().unwrap();
            let (mut kits, _, _dir) = kits(shared.path(), WORKS).await;
            kits.source.as_mut().unwrap().sha256 = "0".repeat(64);
            let error = kits.ready(&quiet()).await.unwrap_err();
            assert_eq!(error.code, "SIM_INSTALL_FAILED");
            assert!(error.message.contains("not what it should be"));
            assert!(!shared.path().join("node-test").exists());
            assert!(installing(shared.path()).is_empty());
        }

        #[tokio::test]
        async fn given_packages_that_fail_should_say_why_and_install_on_the_next_try() {
            let shared = tempfile::tempdir().unwrap();
            let flag = shared.path().join("tried");
            let script = format!(
                "if [ ! -e {0} ]; then touch {0}; echo 'no such host' >&2; exit 1; fi\n{WORKS}",
                flag.display()
            );
            let (kits, _, _dir) = kits(shared.path(), &script).await;
            let error = kits.ready(&quiet()).await.unwrap_err();
            assert!(error.message.ends_with("no such host"), "{}", error.message);
            assert!(kits.ready(&quiet()).await.is_ok());
        }
    }
}
