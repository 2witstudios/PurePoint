//! The daemon owns one Home workspace per account and listener.
use crate::principal::Launcher;
use std::io;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use pu_core::canon::CanonicalPath;
use pu_core::private_fs;
use pu_core::protocol::{Request, Response};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::Engine;

#[derive(Debug, Deserialize, Serialize)]
struct Owner {
    id: String,
    cwd: PathBuf,
    directory: (u64, u64),
}

pub(super) struct MachineHome {
    owner: Owner,
    pub(super) scope: String,
}

#[derive(Deserialize, Serialize)]
struct LaunchReceipt {
    fingerprint: String,
    response: Option<Response>,
}

impl Engine {
    pub(super) async fn open_machine_home(&self) -> Result<&MachineHome, Response> {
        let Some(state) = self.machine_home_state.clone() else {
            return Err(home_error("this daemon has no persistent state directory"));
        };
        let Some(home) = self.home.clone().filter(|home| home.is_absolute()) else {
            return Err(home_error(
                "the daemon account has no absolute Home directory",
            ));
        };
        self.machine_home
            .get_or_try_init(|| async {
                let workspace = tokio::task::spawn_blocking(move || provision(&state, &home))
                    .await
                    .map_err(home_error)?
                    .map_err(home_error)?;
                let result = self.handle_init(&workspace.scope).await;
                if !matches!(result, Response::InitResult { .. }) {
                    return Err(result);
                }
                Ok(workspace)
            })
            .await
    }

    /// The machine Home's scope as it was left, for before it is opened.
    pub(super) fn home_scope_on_disk(&self) -> Option<PathBuf> {
        let state = self.machine_home_state.as_ref()?;
        let owner = std::fs::read(state.join("owner.json")).ok()?;
        let owner: Owner = serde_json::from_slice(&owner).ok()?;
        Some(state.join(owner.id))
    }

    pub(super) async fn restore_machine_home(&self) {
        if let Some(state) = &self.machine_home_state
            && tokio::fs::try_exists(state.join("owner.json"))
                .await
                .unwrap_or(false)
            && let Err(error) = self.open_machine_home().await
        {
            tracing::warn!(?error, "could not restore machine Home");
        }
    }

    pub(super) async fn handle_open_machine_home(&self) -> Response {
        match self.open_machine_home().await {
            Ok(home) => Response::MachineHome {
                scope: home.scope.clone(),
                cwd: home.owner.cwd.to_string_lossy().into_owned(),
                available: self.verify_home(home).await.is_ok(),
            },
            Err(error) => error,
        }
    }

    pub(super) fn machine_home_layout(&self) -> Option<PathBuf> {
        let home = self.machine_home.get()?;
        Some(Path::new(&home.scope).join(".pu/workspaces.json"))
    }

    /// The machine Home's scope, once it has been opened.
    pub(super) fn machine_home_scope(&self) -> Option<String> {
        self.machine_home.get().map(|home| home.scope.clone())
    }

    pub(super) fn is_machine_home(&self, scope: &str) -> bool {
        self.machine_home
            .get()
            .is_some_and(|home| home.scope == scope)
    }

    /// Reject project operations on the private state tree, even before discovery.
    /// Every request asks, so it compares paths and looks none up.
    pub(super) fn is_machine_home_state(&self, scope: &str) -> bool {
        self.machine_home_state
            .as_ref()
            .is_some_and(|state| Path::new(scope).starts_with(state))
    }

    pub(super) fn root_agent_cwd<'a>(&'a self, scope: &'a str) -> &'a str {
        self.machine_home
            .get()
            .filter(|home| home.scope == scope)
            .and_then(|home| home.owner.cwd.to_str())
            .unwrap_or(scope)
    }

    pub(super) async fn verify_root_agent_cwd<'a>(
        &'a self,
        scope: &'a str,
    ) -> Result<&'a str, Response> {
        if let Some(home) = self.machine_home.get().filter(|home| home.scope == scope) {
            self.verify_home(home).await?;
        }
        Ok(self.root_agent_cwd(scope))
    }

    async fn verify_home(&self, workspace: &MachineHome) -> Result<(), Response> {
        let home = self
            .home
            .clone()
            .ok_or_else(|| home_error("Home is unavailable"))?;
        let cwd = workspace.owner.cwd.clone();
        // The account's home folder, at the path recorded when Home was first opened. Its
        // (device, inode) identity is not compared: macOS renumbers volumes across restarts and
        // updates, which made Home permanently unavailable on an unchanged folder.
        tokio::task::spawn_blocking(move || {
            if home.canonical()? == cwd {
                directory_identity(&cwd).map(|_| ())
            } else {
                Err(io::Error::other("the account's Home has changed"))
            }
        })
        .await
        .map_err(home_error)?
        .map_err(home_error)
    }

    pub(super) fn agent_storage_roots(&self) -> Vec<String> {
        let mut roots = self.registered_projects();
        roots.extend(self.machine_home.get().map(|home| home.scope.clone()));
        roots
    }

    pub(super) async fn handle_spawn_machine_home(
        &self,
        scope: &str,
        request_id: &str,
        mut launch: Request,
        launched_by: Launcher,
    ) -> Response {
        if request_id.is_empty()
            || request_id.len() > 80
            || !request_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Self::inventory_error(
                "INVALID_ARGUMENT",
                "invalid Home launch request ID".into(),
            );
        }
        let Request::Spawn {
            project_root,
            root,
            worktree: None,
            base: None,
            trigger: None,
            ..
        } = &mut launch
        else {
            return Self::inventory_error(
                "INVALID_ARGUMENT",
                "Home launches require a root agent or terminal".into(),
            );
        };
        if !project_root.is_empty() {
            return Self::inventory_error(
                "INVALID_ARGUMENT",
                "Home launches take their scope from the outer request".into(),
            );
        }
        let home = match self.open_machine_home().await {
            Ok(home) if home.scope == scope => home,
            Ok(_) => {
                return Self::inventory_error(
                    "HOME_SCOPE_CHANGED",
                    "refresh the machine before launching again".into(),
                );
            }
            Err(error) => return error,
        };
        *project_root = home.scope.clone();
        *root = true;

        let fingerprint = match serde_json::to_vec(&launch) {
            Ok(bytes) => base64::engine::general_purpose::STANDARD.encode(Sha256::digest(bytes)),
            Err(error) => return home_error(error),
        };
        let path = Path::new(&home.scope).join("receipts").join(request_id);
        let _admission = self.home_launch_admission.lock().await;
        match tokio::fs::read(&path).await {
            Ok(bytes) => {
                return match serde_json::from_slice::<LaunchReceipt>(&bytes) {
                    Ok(receipt) if receipt.fingerprint == fingerprint => {
                        receipt.response.unwrap_or_else(home_launch_pending)
                    }
                    Ok(_) => Self::inventory_error(
                        "HOME_LAUNCH_CONFLICT",
                        "request ID already used for another launch".into(),
                    ),
                    Err(error) => home_error(error),
                };
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return home_error(error),
        }
        if let Err(error) = self.verify_home(home).await {
            return error;
        }
        let mut receipt = LaunchReceipt {
            fingerprint,
            response: None,
        };
        if let Err(error) = save_receipt(path.clone(), &receipt).await {
            return home_error(error);
        }
        drop(_admission);
        let response = self.dispatch_spawn(launch, None, launched_by).await;
        receipt.response = Some(response.clone());
        if let Err(error) = save_receipt(path, &receipt).await {
            tracing::error!(%error, request_id, "could not complete Home launch receipt");
            return home_launch_pending();
        }
        response
    }
}

/// The Home state folder beside `registry`, by its canonical path. Home may
/// not have made it yet. A link in its place is not followed, so that
/// [`ensure_private_directory`] still refuses it.
pub(super) fn state_folder(registry: &Path) -> PathBuf {
    let state = pu_core::paths::machine_home_state_path(registry);
    let state = match (state.parent().map(Path::canonical), state.file_name()) {
        (Some(Ok(parent)), Some(name)) => parent.join(name),
        _ => state,
    };
    match state.symlink_metadata() {
        Ok(found) if found.is_dir() => state.canonical().unwrap_or(state),
        _ => state,
    }
}

fn home_error(error: impl std::fmt::Display) -> Response {
    Engine::inventory_error(
        "HOME_UNAVAILABLE",
        format!("Machine Home is unavailable: {error}"),
    )
}

fn home_launch_pending() -> Response {
    Engine::inventory_error(
        "HOME_LAUNCH_UNCONFIRMED",
        "This launch may have started. Refresh Home sessions before starting another.".into(),
    )
}

async fn save_receipt(path: PathBuf, receipt: &LaunchReceipt) -> io::Result<()> {
    let bytes = serde_json::to_vec(receipt)?;
    tokio::task::spawn_blocking(move || private_fs::write_private_file(&path, &bytes)).await?
}

fn provision(state: &Path, home: &Path) -> io::Result<MachineHome> {
    ensure_private_directory(state)?;
    let owner_path = state.join("owner.json");
    let owner = match private_fs::open_private_no_follow(&owner_path) {
        Ok(file) => {
            private_fs::check_private_file(&file, &owner_path)?;
            serde_json::from_reader::<_, Owner>(file)?
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let cwd = home.canonical()?;
            let directory = directory_identity(&cwd)?;
            let owner = Owner {
                id: pu_core::id::session_id(),
                cwd,
                directory,
            };
            private_fs::write_private_file(&owner_path, &serde_json::to_vec(&owner)?)?;
            owner
        }
        Err(error) => return Err(error),
    };
    if owner.id.is_empty()
        || !owner
            .id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid Home owner ID",
        ));
    }
    let scope = state.join(&owner.id);
    ensure_private_directory(&scope)?;
    ensure_private_directory(&scope.join("receipts"))?;
    ensure_private_directory(&scope.join(".pu"))?;
    let scope = scope
        .canonical()?
        .into_os_string()
        .into_string()
        .map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "Home storage path is not UTF-8")
        })?;
    Ok(MachineHome { owner, scope })
}

fn ensure_private_directory(path: &Path) -> io::Result<()> {
    match private_fs::create_new_private_dir(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            if !path.symlink_metadata()?.file_type().is_dir() {
                return Err(io::Error::other("Home state must be a private directory"));
            }
            private_fs::check_private(path)
        }
        Err(error) => Err(error),
    }
}

fn directory_identity(path: &Path) -> io::Result<(u64, u64)> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
        options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_dir() || !private_fs::owned_by_current_user(&file)? {
        return Err(io::Error::other(
            "Home must be a directory owned by the daemon account",
        ));
    }
    private_fs::file_identity(&file)
}

#[cfg(all(test, unix))]
mod tests;
