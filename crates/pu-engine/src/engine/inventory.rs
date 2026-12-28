use pu_core::canon::{CanonicalPath, normalize, same_path};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use pu_core::manifest;
use pu_core::protocol::*;
use pu_core::types::{AgentEntry, AgentStatus};

use super::Engine;
use super::fs_ops::is_too_broad_project_root;
use crate::principal::Principal;

/// A removal that would have to stop agents, and may not.
const LIVE_AGENTS: &str = "PROJECT_HAS_LIVE_AGENTS";

#[derive(Clone, Default, serde::Deserialize, serde::Serialize)]
pub(super) struct ProjectRegistry {
    pub(super) registered: Vec<String>,
    removed: Vec<String>,
    /// Observed legacy removals whose tombstones still need to be committed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    legacy_pending: Vec<String>,
    /// The last order a client asked for, kept while it names projects not
    /// registered yet. A client lists a project the moment it opens it, but
    /// it registers only once `Init` finishes; a move made in between places
    /// it on registration instead of being lost. Not saved and not pushed:
    /// it only matters for the seconds an open takes (`REQUESTED_ORDER_TTL`).
    #[serde(skip)]
    requested_order: Option<RequestedOrder>,
    /// The root registered most recently, whatever the order: a clone goes
    /// beside it by default (C5 `SuggestCloneDir`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) last_registered: Option<String>,
}

/// A client's requested project order, and when it asked.
#[derive(Clone, PartialEq)]
struct RequestedOrder {
    roots: Vec<String>,
    at: Instant,
}

/// How long a requested order still places a project that registers late.
/// An open takes seconds; one that never registers must not place the root
/// when it is added again much later.
const REQUESTED_ORDER_TTL: Duration = Duration::from_secs(30);

/// How long a project root's canonical form is reused. Canonicalizing opens
/// the directory and asks for its final path; on a busy Windows machine that
/// one call took 20 ms, and up to 380 ms on CI, in every status call
/// (MESH-ISSUE.52). A root moved or re-pointed within this window is seen
/// at its old canonical form until the window ends.
const CANONICAL_ROOT_TTL: Duration = Duration::from_secs(5);
/// Roots remembered at once; past it the cache starts over.
const CANONICAL_ROOTS: usize = 256;

/// What an update to the project registry changed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RegistryChange {
    /// Nothing: drop the update.
    None,
    /// Only state that is neither saved nor shown to clients.
    InMemory,
    /// What clients see: save it and push it to every subscriber.
    Saved,
}

impl ProjectRegistry {
    /// Where `root` goes when it registers at `now`: before the first
    /// registered project a live requested order puts after it, else at the
    /// end.
    fn registration_index(&self, root: &str, now: Instant) -> usize {
        let Some(requested) = self
            .requested_order
            .as_ref()
            .filter(|requested| now.saturating_duration_since(requested.at) < REQUESTED_ORDER_TTL)
        else {
            return self.registered.len();
        };
        let rank = |root: &str| {
            let key = project_key(root);
            requested
                .roots
                .iter()
                .position(|requested| project_key(requested) == key)
        };
        let Some(own) = rank(root) else {
            return self.registered.len();
        };
        self.registered
            .iter()
            .position(|registered| rank(registered).is_some_and(|other| other > own))
            .unwrap_or(self.registered.len())
    }
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum StoredRegistry {
    Current(ProjectRegistry),
    Legacy(Vec<String>),
}

/// The running agents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct RunningAgents {
    pub count: usize,
    /// Those a restart of the daemon leaves resumable: chats, and terminal
    /// agents with a session to go back to. The rest end for good. `None`
    /// when a project couldn't be read: its agents can't be told apart.
    pub resumable: Option<usize>,
}

impl Engine {
    /// Production daemons persist inventory beside their socket. `new()` remains
    /// an isolated, in-memory engine for embedded use and tests.
    pub fn with_project_registry(path: PathBuf) -> std::io::Result<Self> {
        let (mut registry, legacy) = match std::fs::read(&path) {
            Ok(data) => match serde_json::from_slice(&data)? {
                StoredRegistry::Current(registry) => (registry, false),
                StoredRegistry::Legacy(registered) => (
                    ProjectRegistry {
                        registered,
                        ..ProjectRegistry::default()
                    },
                    true,
                ),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                (ProjectRegistry::default(), false)
            }
            Err(e) => return Err(e),
        };
        if registry
            .registered
            .iter()
            .chain(&registry.removed)
            .chain(&registry.legacy_pending)
            .any(|root| !Path::new(root).is_absolute())
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "project registry roots must be absolute",
            ));
        }
        let mut engine = Self::new();
        let count = registry.registered.len();
        registry
            .registered
            .retain(|root| !is_too_broad_project_root(Path::new(root), engine.home.as_deref()));
        if registry.registered.len() != count {
            let result = if legacy {
                write_registry(&path, &registry.registered)
            } else {
                write_registry(&path, &registry)
            };
            if let Err(error) = result {
                tracing::warn!("failed to rewrite project registry: {error}");
            }
        }
        // Keep the stored order; drop repeats an older daemon may have written.
        let mut ordered = Vec::with_capacity(registry.registered.len());
        for root in registry.registered {
            if !ordered.iter().any(|r| same_path(r, &root)) {
                ordered.push(root);
            }
        }
        registry.registered = ordered;
        let needs_prune = legacy || !registry.legacy_pending.is_empty();
        *engine.project_registry.lock().unwrap() = registry;
        // The default daemon's registry sits in `~/.pu/`, so its install ID
        // does too.
        engine.install_id_path = path.parent().map(pu_core::install_id::install_id_path);
        // Read (or create) it now, at startup, never on an async worker.
        engine.install_id();
        engine.machine_home_state = Some(super::machine_home::state_folder(&path));
        engine.project_registry_path = Some(path);
        // Only legacy clients represented removal by deleting a manifest.
        engine.registry_scan_done.send_replace(!needs_prune);
        Ok(engine)
    }

    /// Drops, in the background, registered folders whose manifest older clients
    /// deleted to remove the project. Reads are bounded so a stale network mount
    /// delays nothing but itself; the project stream opens once this finishes.
    /// Does nothing for an engine without a loaded registry.
    pub fn start_registry_prune(self: &std::sync::Arc<Self>) {
        if *self.registry_scan_done.borrow() {
            return;
        }
        let engine = std::sync::Arc::clone(self);
        tokio::spawn(async move { engine.prune_removed_projects().await });
    }

    pub(crate) async fn prune_removed_projects(&self) {
        if *self.registry_scan_done.borrow() {
            return;
        }
        let pending = self.project_registry.lock().unwrap().legacy_pending.clone();
        let known_removals = !pending.is_empty();
        let candidates = if known_removals {
            pending
        } else {
            self.registered_projects()
        };
        let mut reads = tokio::task::JoinSet::new();
        for root in candidates {
            let activity = self.project_activity_lock(&root);
            reads.spawn(async move {
                let activity = tokio::time::timeout(Duration::from_secs(2), activity.lock_owned())
                    .await
                    .ok()?;
                if known_removals {
                    return Some((root, activity));
                }
                let path = PathBuf::from(&root);
                let read = tokio::task::spawn_blocking(move || was_removed(&path));
                let removed = matches!(
                    tokio::time::timeout(Duration::from_secs(2), read).await,
                    Ok(Ok(true))
                );
                removed.then_some((root, activity))
            });
        }
        let mut removed = Vec::new();
        let mut activities = Vec::new();
        while let Some(result) = reads.join_next().await {
            if let Ok(Some((root, activity))) = result {
                removed.push(root);
                activities.push(activity);
            }
        }
        // Keep the project locks from the manifest check through publication.
        // Record the guard under the writer before attempting the disk update,
        // so a failed commit or an unrelated writer cannot lose the observation.
        {
            let _writer = self.project_registry_updates.lock().await;
            let mut registry = self.project_registry.lock().unwrap();
            for root in &removed {
                if !registry.legacy_pending.contains(root) {
                    registry.legacy_pending.push(root.clone());
                }
            }
        }
        if let Err(error) = self
            .unregister_projects(removed, Unregister::LegacyMigration)
            .await
        {
            tracing::warn!("failed to drop removed projects from the registry: {error}");
        }
        drop(activities);
        self.registry_scan_done.send_replace(true);
    }

    /// Resolves once the startup scan has recorded legacy removals. A failed
    /// write leaves guarded roots registered until a later commit can remove them.
    pub(crate) async fn wait_for_registry_scan(&self) {
        let mut ready = self.registry_scan_done.subscribe();
        let _ = ready.wait_for(|ready| *ready).await;
    }

    /// The lock covers process creation and removal for one canonical project.
    pub(super) async fn lock_project(&self, root: &str) -> tokio::sync::OwnedMutexGuard<()> {
        self.project_activity_lock(root).lock_owned().await
    }

    pub(super) fn project_activity_lock(
        &self,
        root: &str,
    ) -> std::sync::Arc<tokio::sync::Mutex<()>> {
        let key = project_key(root);
        let mut locks = self.project_activity.lock().unwrap();
        locks.retain(|_, lock| lock.strong_count() != 0);
        if let Some(lock) = locks.get(&key).and_then(std::sync::Weak::upgrade) {
            lock
        } else {
            let lock = std::sync::Arc::new(tokio::sync::Mutex::new(()));
            locks.insert(key, std::sync::Arc::downgrade(&lock));
            lock
        }
    }

    /// Waits out any process creation or removal holding the project lock,
    /// then reports whether the project has been removed.
    pub(super) async fn project_removed_after_activity(&self, root: &str) -> Option<Response> {
        let _activity = self.lock_project(root).await;
        self.project_removed(root)
    }

    pub(super) fn project_removed(&self, root: &str) -> Option<Response> {
        let key = project_key(root);
        let removed = self
            .project_registry
            .lock()
            .unwrap()
            .removed
            .iter()
            .any(|root| project_key(root) == key);
        removed.then(|| Self::removed_project_error(root))
    }

    pub(super) async fn finish_pending_legacy_removal(&self, root: &str) -> Result<(), Response> {
        let key = project_key(root);
        let pending = self
            .project_registry
            .lock()
            .unwrap()
            .legacy_pending
            .iter()
            .any(|root| project_key(root) == key);
        if !pending {
            return Ok(());
        }
        // The caller holds project activity. An explicit reopen must first
        // commit this tombstone too, before it writes a replacement manifest.
        self.unregister_projects(vec![root.to_owned()], Unregister::Always)
            .await
            .map(|_| ())
            .map_err(|error| Self::inventory_error(
                "PROJECT_REMOVAL_PENDING",
                format!("Could not finish removing {root} from the legacy registry: {error}. The project remains registered. Retry when the registry is writable."),
            ))
    }

    fn removed_project_error(root: &str) -> Response {
        Self::inventory_error(
            "PROJECT_REMOVED",
            format!(
                "{root} was removed. Reopen it with an updated PurePoint app or run `pu projects add` with an updated CLI."
            ),
        )
    }

    /// Mutate a snapshot, persist it, then publish it. A failed write leaves both
    /// registry membership and order unchanged. Readers never wait on disk I/O.
    async fn update_project_registry<T: Send + 'static>(
        &self,
        update: impl FnOnce(&mut ProjectRegistry) -> std::io::Result<(T, RegistryChange)>
        + Send
        + 'static,
    ) -> std::io::Result<T> {
        let lock = self.project_registry_updates.clone().lock_owned().await;
        let registry = self.project_registry.clone();
        let path = self.project_registry_path.clone();
        let changed = self.projects_changed.clone();
        tokio::task::spawn_blocking(move || {
            // Keep serialization and publish even if the caller goes away.
            let _lock = lock;
            let mut next = registry.lock().unwrap().clone();
            let (result, change) = update(&mut next)?;
            match change {
                RegistryChange::None => {}
                RegistryChange::InMemory => *registry.lock().unwrap() = next,
                RegistryChange::Saved => {
                    if let Some(path) = path {
                        write_registry(&path, &next)?;
                    }
                    *registry.lock().unwrap() = next;
                    changed.notify();
                }
            }
            Ok(result)
        })
        .await
        .map_err(std::io::Error::other)?
    }

    /// Registers `root` (see [`Self::register_project_entry`]), then reads
    /// its git identity again, pushing the project list when it changed
    /// other than in `head` since it was last read.
    pub(super) async fn register_project(
        &self,
        root: &str,
        explicit: bool,
    ) -> Result<(), Response> {
        // A read that starts after this point is as good as our own: a
        // client that saw the registration may have made it already.
        let since = self.git_identity_generation();
        self.register_project_entry(root, explicit).await?;
        let path = PathBuf::from(root);
        if let Ok(Ok(canonical)) = tokio::task::spawn_blocking(move || path.canonical()).await {
            let canonical = canonical.to_string_lossy().into_owned();
            if self.registered_projects().contains(&canonical) {
                let (before, after) = self.refresh_git_identity_since(&canonical, since).await;
                // As the watch: a new head alone is not pushed.
                if before
                    .is_some_and(|before| !super::git_identity::same_except_head(&before, &after))
                {
                    // Through the same limiter as the watch (C16 Rev 2.3.1).
                    self.push_identity_change(&canonical);
                }
            }
        }
        Ok(())
    }

    /// Looks the path up afresh: whether a project is new here decides what
    /// adding it may start.
    pub(super) async fn is_registered(&self, root: &str) -> bool {
        let path = PathBuf::from(root);
        let root = match tokio::task::spawn_blocking(move || path.canonical()).await {
            Ok(Ok(canonical)) => canonical.to_string_lossy().into_owned(),
            _ => root.to_owned(),
        };
        let registry = self.project_registry.lock().unwrap();
        registry.registered.iter().any(|r| same_path(r, &root))
    }

    /// [`Self::is_registered`] for a root that is canonical already, as
    /// dispatch hands it on: no path lookup, which every status would wait
    /// for (MESH-ISSUE.52).
    pub(super) fn is_registered_root(&self, root: &str) -> bool {
        let key = project_key(root);
        let registry = self.project_registry.lock().unwrap();
        registry.registered.iter().any(|r| project_key(r) == key)
    }

    /// Only explicit reopen may clear a tombstone, including inside the writer.
    async fn register_project_entry(&self, root: &str, explicit: bool) -> Result<(), Response> {
        let root = root.to_owned();
        let home = self.home.clone();
        self.update_project_registry(move |next| {
            let root = Path::new(&root).canonical()?;
            if is_too_broad_project_root(&root, home.as_deref()) {
                return Ok((Ok(()), RegistryChange::None));
            }
            let root = root.to_string_lossy().into_owned();
            let key = project_key(&root);
            if next
                .legacy_pending
                .iter()
                .any(|root| project_key(root) == key)
            {
                return Ok((
                    Err(Self::inventory_error(
                        "PROJECT_REMOVAL_PENDING",
                        format!("Finish removing {root} before registering it again."),
                    )),
                    RegistryChange::None,
                ));
            }
            if !explicit && next.removed.iter().any(|root| project_key(root) == key) {
                return Ok((
                    Err(Self::removed_project_error(&root)),
                    RegistryChange::None,
                ));
            }
            manifest::read_manifest(Path::new(&root)).map_err(std::io::Error::other)?;
            if next.registered.iter().any(|r| same_path(r, &root)) {
                return Ok((Ok(()), RegistryChange::None));
            }
            next.removed.retain(|root| project_key(root) != key);
            let now = Instant::now();
            let index = next.registration_index(&root, now);
            next.last_registered = Some(root.clone());
            next.registered.insert(index, root);
            let settled = next.requested_order.as_ref().is_some_and(|requested| {
                now.saturating_duration_since(requested.at) >= REQUESTED_ORDER_TTL
                    || requested
                        .roots
                        .iter()
                        .all(|root| next.registered.iter().any(|r| same_path(r, root)))
            });
            if settled {
                next.requested_order = None;
            }
            Ok((Ok(()), RegistryChange::Saved))
        })
        .await
        .map_err(|e| Self::inventory_error("IO_ERROR", e.to_string()))?
    }

    /// Roots left out of the request retain their relative order.
    pub(super) async fn reorder_projects(
        &self,
        roots: Vec<String>,
    ) -> Result<Vec<String>, Response> {
        self.update_project_registry(move |next| {
            let current = &next.registered;
            let mut ordered = Vec::with_capacity(current.len());
            let mut requested = Vec::with_capacity(roots.len());
            let mut names_unregistered = false;
            for root in roots {
                let root = Path::new(&root)
                    .canonical()
                    .unwrap_or_else(|_| normalize(Path::new(&root)));
                match current.iter().find(|r| same_path(r, &root)) {
                    Some(registered) if !ordered.contains(registered) => {
                        ordered.push(registered.clone());
                    }
                    Some(_) => {}
                    None => names_unregistered = true,
                }
                requested.push(root.to_string_lossy().into_owned());
            }
            for root in current {
                if !ordered.contains(root) {
                    ordered.push(root.clone());
                }
            }
            // Only a project still opening needs the request kept; any later
            // move replaces it.
            let requested = names_unregistered.then(|| RequestedOrder {
                roots: requested,
                at: Instant::now(),
            });
            // Keeping the request changes nothing clients see: no save, no push.
            let change = if &ordered != current {
                RegistryChange::Saved
            } else if requested.is_some() || next.requested_order.is_some() {
                RegistryChange::InMemory
            } else {
                RegistryChange::None
            };
            next.registered = ordered.clone();
            next.requested_order = requested;
            Ok((ordered, change))
        })
        .await
        .map_err(|e| Self::inventory_error("IO_ERROR", e.to_string()))
    }

    async fn unregister_projects(
        &self,
        roots: Vec<String>,
        mode: Unregister,
    ) -> std::io::Result<Vec<String>> {
        let removed = self.unregister_project_entries(roots, mode).await?;
        // A removed root's identity and watch go with it, on every removal path.
        self.forget_git_identities(&removed);
        Ok(removed)
    }

    async fn unregister_project_entries(
        &self,
        roots: Vec<String>,
        mode: Unregister,
    ) -> std::io::Result<Vec<String>> {
        self.update_project_registry(move |next| {
            let mut removed = Vec::new();
            next.registered.retain(|root| {
                let remove = roots.iter().any(|r| project_key(r) == project_key(root));
                if remove {
                    removed.push(root.clone());
                }
                !remove
            });
            next.legacy_pending
                .retain(|root| !removed.iter().any(|r| project_key(r) == project_key(root)));
            next.removed.extend(removed.iter().cloned());
            // A removed root, registered or still opening, keeps no requested place.
            let mut forgot = false;
            if let Some(requested) = next.requested_order.as_mut() {
                let before = requested.roots.len();
                requested
                    .roots
                    .retain(|root| !roots.iter().any(|r| project_key(r) == project_key(root)));
                forgot = requested.roots.len() != before;
            }
            // Commit the legacy conversion even if no project needed pruning.
            let change = if !removed.is_empty() || mode == Unregister::LegacyMigration {
                RegistryChange::Saved
            } else if forgot {
                RegistryChange::InMemory
            } else {
                RegistryChange::None
            };
            Ok((removed, change))
        })
        .await
    }

    /// Drop `root` from the requested order. In memory only: it never
    /// touches what is registered, saved or pushed.
    async fn forget_requested_place(&self, root: String) -> std::io::Result<()> {
        self.update_project_registry(move |next| {
            let key = project_key(&root);
            let Some(requested) = next.requested_order.as_mut() else {
                return Ok(((), RegistryChange::None));
            };
            let before = requested.roots.len();
            requested.roots.retain(|r| project_key(r) != key);
            let change = if requested.roots.len() == before {
                RegistryChange::None
            } else {
                RegistryChange::InMemory
            };
            Ok(((), change))
        })
        .await
    }

    /// `RemoveProject` for `principal`. Stopping the project's agents takes
    /// what stopping them directly would: a peer without that removes only a
    /// project where none runs, and is told what is missing otherwise.
    pub(super) async fn remove_project(
        &self,
        principal: &Principal,
        project_root: &str,
        suspend_agents: bool,
    ) -> Response {
        let mut refusal = None;
        if suspend_agents {
            let root = || project_root.to_owned();
            let suspend = Request::Suspend {
                project_root: root(),
                target: SuspendTarget::All,
            };
            let kill = Request::Kill {
                project_root: root(),
                target: KillTarget::All,
                exclude: vec![],
            };
            for stop in [suspend, kill] {
                if refusal.is_none() {
                    refusal = self.authorize_request(principal, &stop).await.err();
                }
            }
        }
        let suspend_agents = suspend_agents && refusal.is_none();
        let response = self
            .handle_remove_project(project_root, suspend_agents)
            .await;
        match (refusal, &response) {
            (Some(refusal), Response::Error { code, .. }) if code == LIVE_AGENTS => *refusal,
            _ => response,
        }
    }

    pub(super) async fn handle_remove_project(
        &self,
        project_root: &str,
        suspend_agents: bool,
    ) -> Response {
        // prepare_request canonicalizes existing roots. Match unavailable roots
        // against the registry as stored.
        let root = normalize(Path::new(project_root))
            .to_string_lossy()
            .into_owned();
        let _activity = self.lock_project(&root).await;
        let Some(root) = self
            .registered_projects()
            .into_iter()
            .find(|r| same_path(r, &root))
        else {
            // Removing a project that is still opening drops its requested
            // place. Its `Init` may register it meanwhile, so this must not
            // touch the registered list, as `unregister_projects` would.
            let _ = self.forget_requested_place(root.clone()).await;
            return Response::ProjectRemoved {
                removed: false,
                project_root: root,
                suspended: vec![],
                killed: vec![],
            };
        };
        let mut live: HashSet<String> = self
            .sessions
            .lock()
            .await
            .iter()
            .filter(|(_, h)| {
                h.project_root
                    .as_deref()
                    .is_some_and(|r| same_path(r, &root))
                    && h.exit_rx.borrow().is_none()
            })
            .map(|(id, _)| id.clone())
            .collect();
        let chats = self.project_chats(&root);
        for chat in &chats {
            if chat.has_live_process().await {
                live.insert(chat.agent_id.clone());
            }
        }

        // A ready chat is a running agent even while its subprocess is lazy.
        let manifest = self.read_manifest_async(&root).await;
        if let Ok(manifest) = &manifest {
            live.extend(
                manifest
                    .all_agents()
                    .into_iter()
                    .filter(|agent| {
                        agent.mode.is_chat() && agent.status.is_alive() && !agent.suspended
                    })
                    .map(|agent| agent.id.clone()),
            );
        }
        if !suspend_agents && !live.is_empty() {
            return Self::inventory_error(
                LIVE_AGENTS,
                format!(
                    "{root} has {} live agents; suspend them first or remove with suspend_agents",
                    live.len()
                ),
            );
        }

        let mut suspended = Vec::new();
        if let Ok(manifest) = manifest {
            let mut resumable: Vec<_> = manifest
                .all_agents()
                .into_iter()
                .filter(|agent| live.contains(&agent.id))
                .map(|agent| agent.id.clone())
                .collect();
            resumable.sort();
            suspended = match self.persist_suspension(&root, &resumable).await {
                Ok(ids) => ids,
                Err(error) => return Self::error_response(&error),
            };
            for id in &suspended {
                live.remove(id);
            }
        }
        let mut killed: Vec<_> = live.into_iter().collect();
        killed.sort();
        let stopped: Vec<_> = suspended.iter().chain(&killed).cloned().collect();
        if !stopped.is_empty() {
            let handles = self.kill_agents(&stopped).await;
            self.stop_chats(&root, &stopped).await;
            let mut remaining = Vec::new();
            for (id, handle) in handles {
                let mut exit = handle.exit_rx.clone();
                let _ = tokio::time::timeout(
                    Duration::from_secs(1),
                    exit.wait_for(|code| code.is_some()),
                )
                .await;
                if exit.borrow().is_none() {
                    remaining.push(id.clone());
                    // Preserve ownership so a subsequent remove can stop it again.
                    self.sessions.lock().await.insert(id, handle);
                }
            }
            for chat in &chats {
                if chat.has_live_process().await {
                    remaining.push(chat.agent_id.clone());
                } else if suspended.contains(&chat.agent_id) {
                    chat.flush(Duration::from_secs(2)).await;
                }
            }
            self.notify_status_change(&root).await;
            if !remaining.is_empty() {
                remaining.sort();
                return Self::inventory_error(
                    "IO_ERROR",
                    format!(
                        "could not confirm these sessions stopped: {}. Project remains registered; saved suspension for [{}]",
                        remaining.join(", "),
                        suspended.join(", ")
                    ),
                );
            }
        }

        match self
            .unregister_projects(vec![root.clone()], Unregister::Always)
            .await
        {
            Ok(removed) => {
                self.retire_project_chats(&root).await;
                Response::ProjectRemoved {
                    removed: !removed.is_empty(),
                    project_root: root,
                    suspended,
                    killed,
                }
            }
            Err(e) => Self::inventory_error(
                "IO_ERROR",
                format!(
                    "could not remove {root} from the registry: {e}. Project remains registered; suspended [{}]; stopped [{}]",
                    suspended.join(", "),
                    killed.join(", ")
                ),
            ),
        }
    }

    pub(super) fn inventory_error(code: &str, message: String) -> Response {
        Response::Error {
            code: code.into(),
            message,
            detail: None,
        }
    }

    /// Empty scope on a targeted legacy operation asks the daemon to resolve
    /// ownership. Bulk operations always require a project.
    /// The canonical form of `root`, reused for [`CANONICAL_ROOT_TTL`];
    /// `None` when it cannot be canonicalized (not cached).
    pub(crate) async fn canonical_root(&self, root: &str) -> Option<String> {
        let now = Instant::now();
        if let Some((canonical, at)) = self
            .canonical_roots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(root)
            && now.duration_since(*at) < CANONICAL_ROOT_TTL
        {
            return Some(canonical.clone());
        }
        let path = PathBuf::from(root);
        let canonical = tokio::task::spawn_blocking(move || path.canonical())
            .await
            .ok()?
            .ok()?
            .to_string_lossy()
            .into_owned();
        let mut roots = self
            .canonical_roots
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if roots.len() >= CANONICAL_ROOTS {
            roots.clear();
        }
        roots.insert(root.to_owned(), (canonical.clone(), now));
        Some(canonical)
    }

    pub(crate) async fn prepare_request(&self, request: &mut Request) -> Result<(), Response> {
        let targeted = match request {
            Request::Read { agent_id: id, .. } => Some(id.clone()),
            Request::Status {
                agent_id: Some(id), ..
            }
            | Request::Resume { agent_id: id, .. }
            | Request::Rename { agent_id: id, .. }
            | Request::AgentTriggersGet { agent_id: id, .. }
            | Request::AgentTriggerAdd { agent_id: id, .. }
            | Request::AgentTriggerAddPreset { agent_id: id, .. }
            | Request::AgentTriggerUpdate { agent_id: id, .. }
            | Request::AgentTriggerSet { agent_id: id, .. }
            | Request::AgentTriggerRemove { agent_id: id, .. }
            | Request::AgentTriggerReport { agent_id: id, .. }
            | Request::AgentPrOfferDismiss { agent_id: id, .. }
            | Request::AgentPrSubscribe { agent_id: id, .. }
            | Request::Kill {
                target: KillTarget::Agent(id),
                ..
            }
            | Request::Suspend {
                target: SuspendTarget::Agent(id),
                ..
            } => Some(id.clone()),
            _ => None,
        };
        let for_every_project = is_for_every_project(request);
        let legacy_root_use = allowed_on_too_broad_root(request);
        let home_operation = matches!(
            request,
            Request::Status { .. }
                | Request::SubscribeStatus { .. }
                | Request::Inventory { .. }
                | Request::Read { .. }
                | Request::Rename { .. }
                | Request::Kill { .. }
                | Request::Suspend { .. }
                | Request::Resume { .. }
                | Request::GetTemplate { .. }
                | Request::GetConfig { .. }
                | Request::AgentHealth { .. }
                | Request::SubscribeWorkspace { .. }
                | Request::Workspace { .. }
                | Request::AnswerWorkspace { .. }
        );
        if let Some(root) = request.project_root_mut() {
            if root.is_empty() {
                let Some(id) = targeted.as_deref() else {
                    if for_every_project {
                        return Ok(());
                    }
                    return Err(Self::inventory_error(
                        "PROJECT_REQUIRED",
                        "this is done in a project, and none was given: open one first".into(),
                    ));
                };
                *root = self.resolve_agent(id, None).await?.0.unwrap_or_default();
                // Standalone shells have no manifest; dispatch their supported
                // targeted operations directly against the owned session.
                if root.is_empty() {
                    return Ok(());
                }
            }
            if let Some(canonical) = self.canonical_root(root).await {
                *root = canonical;
            }
            if self.is_machine_home_state(root) && !(home_operation && self.is_machine_home(root)) {
                return Err(Self::inventory_error(
                    "HOME_SCOPE_REQUIRED",
                    "use the machine Home launcher and lifecycle operations for this scope".into(),
                ));
            }
            check_project_root_scope(root, legacy_root_use, self.home.as_deref())?;
            if let Some(id) = targeted.as_deref() {
                self.validate_live_owner(id, root).await?;
            }
        }
        Ok(())
    }

    /// The project registry push: every registered root and its git
    /// identity, in registry order. Identities come from the cache; removed
    /// roots drop theirs.
    pub async fn project_list(&self) -> Response {
        let projects = self.registered_projects();
        self.forget_unregistered_git_identities(&projects);
        // In parallel, each bounded (see `scan_inventory`).
        let identities = futures_util::future::join_all(projects.iter().map(|root| async move {
            ProjectIdentityEntry {
                project_root: root.clone(),
                identity: self.git_identity(root).await,
            }
        }))
        .await;
        Response::ProjectsChanged {
            projects,
            identities: Some(identities),
        }
    }

    pub(super) async fn inventory(
        &self,
        project_root: Option<String>,
        kind: InventoryKind,
        filter: Option<AgentQueryState>,
    ) -> InventoryReport {
        self.scan_inventory(project_root, kind, filter, true)
            .await
            .0
    }

    /// The agents running in one project, or on the whole machine.
    pub(super) async fn count_running(&self, project_root: Option<String>) -> RunningAgents {
        let (report, resumable) = self
            .scan_inventory(project_root, InventoryKind::Summary, None, false)
            .await;
        RunningAgents {
            count: report.summary.running,
            resumable: report.complete.then_some(resumable),
        }
    }

    /// The inventory, with each screen-aware agent's input `phase` only when
    /// `with_phase`: reading it scans the agent's whole terminal screen. With
    /// it, how many of the running agents a restart leaves resumable.
    async fn scan_inventory(
        &self,
        project_root: Option<String>,
        kind: InventoryKind,
        filter: Option<AgentQueryState>,
        with_phase: bool,
    ) -> (InventoryReport, usize) {
        let project_root = match project_root {
            Some(root) => {
                let path = PathBuf::from(&root);
                Some(
                    tokio::task::spawn_blocking(move || path.canonical())
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_else(|| {
                            normalize(Path::new(&root)).to_string_lossy().into_owned()
                        }),
                )
            }
            None => None,
        };
        let roots = project_root
            .clone()
            .map(|r| vec![r])
            .unwrap_or_else(|| self.registered_projects());
        let mut report = InventoryReport {
            observed_at: chrono::Utc::now(),
            project_root,
            complete: true,
            summary: InventoryCounts::default(),
            projects: Vec::new(),
            agents: Vec::new(),
            worktrees: Vec::new(),
        };
        // Read independently so one slow project cannot block the whole query.
        let mut reads = tokio::task::JoinSet::new();
        for root in roots.iter().cloned() {
            reads.spawn(async move {
                let path = PathBuf::from(&root);
                let read = tokio::task::spawn_blocking(move || manifest::read_manifest(&path));
                let result = match tokio::time::timeout(Duration::from_secs(2), read).await {
                    Ok(Ok(result)) => result.map_err(|e| e.to_string()),
                    Ok(Err(e)) => Err(e.to_string()),
                    Err(_) => Err("project manifest read timed out".into()),
                };
                (root, result)
            });
        }
        let mut manifests = Vec::new();
        while let Some(result) = reads.join_next().await {
            match result {
                Ok(entry) => manifests.push(entry),
                Err(_) => report.complete = false,
            }
        }
        // Reads finish in any order; report projects in registry order.
        manifests.sort_by_key(|(root, _)| roots.iter().position(|r| r == root));
        // A global query read every registered root; a scoped one needs the registry.
        let registered: HashSet<String> = if report.project_root.is_none() {
            manifests.iter().map(|(root, _)| root.clone()).collect()
        } else {
            self.registered_projects().into_iter().collect()
        };
        if report.project_root.is_none() {
            // The registry now, not as the scan began: a project registered
            // meanwhile keeps its identity and watch.
            self.forget_unregistered_git_identities(&self.registered_projects());
        }
        // Cached for registered roots; a miss is read in parallel, each
        // bounded, so one stalled root cannot hold up the rest.
        let mut identities: std::collections::HashMap<String, _> = futures_util::future::join_all(
            manifests
                .iter()
                .map(|(root, _)| async move { (root.clone(), self.git_identity(root).await) }),
        )
        .await
        .into_iter()
        .collect();
        let sessions = self.sessions.lock().await;
        let mut observed_sessions = HashSet::new();
        let mut resumable = 0;
        // Screens whose phase is read once the session lock is released, by
        // index into `report.agents`.
        let mut phase_screens = Vec::new();
        for (root, result) in manifests {
            let identity = identities.remove(&root).unwrap_or_default();
            let project_id = identity.project_id.clone();
            let mut project = ProjectInventoryEntry {
                identity,
                name: Path::new(&root)
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                tcc_protected: pu_core::protocol::tcc_protected_here(&root),
                project_root: root.clone(),
                available: result.is_ok(),
                error: None,
                counts: InventoryCounts {
                    projects: 1,
                    ..Default::default()
                },
            };
            let m = match result {
                Ok(m) => m,
                Err(error) => {
                    report.complete = false;
                    project.error = Some(error);
                    report.projects.push(project);
                    continue;
                }
            };
            let mut add_agent = |agent: &AgentEntry, worktree_id: Option<String>, cwd: &str| {
                let handle = sessions.get(&agent.id).filter(|h| {
                    h.project_root
                        .as_deref()
                        .is_some_and(|r| same_path(r, &root))
                });
                if handle.is_some() {
                    observed_sessions.insert(agent.id.clone());
                }
                let exit_code = handle
                    .map(|h| *h.exit_rx.borrow())
                    .unwrap_or(agent.exit_code);
                let state = if handle.is_some() {
                    if exit_code.is_none() {
                        AgentQueryState::Running
                    } else {
                        AgentQueryState::Broken
                    }
                } else if agent.status == AgentStatus::Broken {
                    AgentQueryState::Broken
                } else if agent.suspended {
                    AgentQueryState::Suspended
                } else if agent.mode.is_chat() && agent.status.is_alive() {
                    // A ready chat is a running agent even while its subprocess is
                    // lazy: it has no terminal session to observe.
                    AgentQueryState::Running
                } else {
                    AgentQueryState::Unknown
                };
                project.counts.agents += 1;
                match state {
                    AgentQueryState::Running => {
                        project.counts.running += 1;
                        // A session with no manifest entry (below) has
                        // nothing to be resumed from.
                        if agent.mode.is_chat() || super::helpers::is_resumable(agent) {
                            resumable += 1;
                        }
                        if agent.agent_type == "terminal" {
                            project.counts.running_terminals += 1;
                        } else {
                            project.counts.running_ai_agents += 1;
                        }
                    }
                    AgentQueryState::Suspended => project.counts.suspended += 1,
                    AgentQueryState::Broken => project.counts.broken += 1,
                    AgentQueryState::Unknown => project.counts.unknown += 1,
                }
                if kind == InventoryKind::Agents && filter.is_none_or(|f| f == state) {
                    if let Some(h) = handle.filter(|h| with_phase && h.screen_aware) {
                        phase_screens.push((report.agents.len(), h.output_buffer.clone()));
                    }
                    report.agents.push(AgentInventoryEntry {
                        mode: agent.mode,
                        signal: self.signal_snapshot(&agent.id, worktree_id.as_deref()),
                        screen_aware: handle.is_some_and(|h| h.screen_aware),
                        phase: None,
                        project_root: Some(root.clone()),
                        cwd: cwd.to_string(),
                        worktree_id,
                        id: agent.id.clone(),
                        name: agent.name.clone(),
                        agent_type: agent.agent_type.clone(),
                        state,
                        pid: handle.map(|h| h.pid),
                        exit_code,
                        idle_seconds: handle.map(|h| h.output_buffer.content_idle_seconds()),
                        started_at: agent.started_at,
                        triggers: agent.summarize_triggers(),
                        role: agent.role.clone(),
                    });
                }
            };
            for agent in m.agents.values() {
                add_agent(agent, None, self.root_agent_cwd(&root));
            }
            for wt in m.worktrees.values() {
                for agent in wt.agents.values() {
                    add_agent(agent, Some(wt.id.clone()), &wt.path);
                }
                if kind == InventoryKind::Worktrees {
                    let mut agent_ids: Vec<_> = wt.agents.keys().cloned().collect();
                    agent_ids.sort();
                    report.worktrees.push(WorktreeInventoryEntry {
                        project_root: root.clone(),
                        id: wt.id.clone(),
                        name: wt.name.clone(),
                        path: wt.path.clone(),
                        branch: wt.branch.clone(),
                        base_branch: wt.base_branch.clone(),
                        parent_worktree_id: wt.parent_worktree_id.clone(),
                        status: wt.status,
                        agent_ids,
                        project_id: project_id.clone(),
                    });
                }
            }
            project.counts.worktrees = m.worktrees.len();
            report.projects.push(project);
        }
        // Live ownership is authoritative even while a project manifest is
        // unavailable, or between process creation and the manifest write.
        let mut standalone = InventoryCounts::default();
        for (id, handle) in sessions.iter().filter(|(id, h)| {
            !observed_sessions.contains(*id)
                && (report.project_root.is_some()
                    || !h
                        .project_root
                        .as_deref()
                        .is_some_and(|root| self.is_machine_home(root)))
                && report
                    .project_root
                    .as_ref()
                    .is_none_or(|r| h.project_root.as_ref() == Some(r))
        }) {
            let exit_code = *handle.exit_rx.borrow();
            let state = if exit_code.is_none() {
                AgentQueryState::Running
            } else {
                AgentQueryState::Broken
            };
            let counts = if let Some(root) = &handle.project_root {
                if let Some(project) = report.projects.iter_mut().find(|p| &p.project_root == root)
                {
                    &mut project.counts
                } else {
                    // A registered project whose manifest could not be read is
                    // missing from the report. An agent in a folder that is not
                    // a registered project counts as standalone.
                    if registered.contains(root) {
                        report.complete = false;
                    }
                    &mut standalone
                }
            } else {
                &mut standalone
            };
            counts.agents += 1;
            if state == AgentQueryState::Running {
                counts.running += 1;
                if handle.agent_type == "terminal" {
                    counts.running_terminals += 1;
                } else {
                    counts.running_ai_agents += 1;
                }
            } else {
                counts.broken += 1;
            }
            if kind == InventoryKind::Agents && filter.is_none_or(|f| f == state) {
                if with_phase && handle.screen_aware {
                    phase_screens.push((report.agents.len(), handle.output_buffer.clone()));
                }
                report.agents.push(AgentInventoryEntry {
                    mode: Default::default(),
                    signal: self.signal_snapshot(id, handle.worktree_id.as_deref()),
                    screen_aware: handle.screen_aware,
                    phase: None,
                    project_root: handle.project_root.clone(),
                    cwd: handle.cwd.clone(),
                    worktree_id: handle.worktree_id.clone(),
                    id: id.clone(),
                    name: handle.name.clone(),
                    agent_type: handle.agent_type.clone(),
                    state,
                    pid: Some(handle.pid),
                    exit_code,
                    idle_seconds: Some(handle.output_buffer.content_idle_seconds()),
                    started_at: handle.started_at,
                    triggers: None,
                    role: None,
                });
            }
        }
        drop(sessions);
        for (index, screen) in phase_screens {
            report.agents[index].phase = Some(screen.input_phase().to_string());
        }
        report.summary = standalone;
        report.summary.projects = report.projects.len();
        for p in &report.projects {
            report.summary.worktrees += p.counts.worktrees;
            report.summary.agents += p.counts.agents;
            report.summary.running += p.counts.running;
            report.summary.suspended += p.counts.suspended;
            report.summary.broken += p.counts.broken;
            report.summary.unknown += p.counts.unknown;
            report.summary.running_ai_agents += p.counts.running_ai_agents;
            report.summary.running_terminals += p.counts.running_terminals;
        }
        report
            .agents
            .sort_by(|a, b| (&a.project_root, &a.id).cmp(&(&b.project_root, &b.id)));
        report
            .worktrees
            .sort_by(|a, b| (&a.project_root, &a.id).cmp(&(&b.project_root, &b.id)));
        (report, resumable)
    }

    pub(super) async fn handle_standalone_request(&self, request: &Request) -> Option<Response> {
        let (root, id) = match request {
            Request::Status {
                project_root,
                agent_id: Some(id),
            }
            | Request::Kill {
                project_root,
                target: KillTarget::Agent(id),
                ..
            }
            | Request::Suspend {
                project_root,
                target: SuspendTarget::Agent(id),
            }
            | Request::Resume {
                project_root,
                agent_id: id,
                op_id: _,
            }
            | Request::Rename {
                project_root,
                agent_id: id,
                ..
            } => (project_root, id),
            _ => return None,
        };
        if !root.is_empty() {
            return None;
        }
        let sessions = self.sessions.lock().await;
        let handle = sessions.get(id)?;
        if handle.project_root.is_some() {
            return None;
        }
        if matches!(request, Request::Status { .. }) {
            let exit_code = *handle.exit_rx.borrow();
            return Some(Response::AgentStatus(AgentStatusReport {
                mode: Default::default(),
                signal: self
                    .signal_snapshot(id, handle.worktree_id.as_deref())
                    .map(Box::new),
                id: id.clone(),
                name: "shell".into(),
                agent_type: "terminal".into(),
                status: crate::agent_monitor::effective_status(exit_code),
                pid: Some(handle.pid),
                exit_code,
                idle_seconds: Some(handle.output_buffer.content_idle_seconds()),
                worktree_id: None,
                started_at: handle.started_at,
                session_id: None,
                prompt: None,
                command: None,
                suspended: false,
                placement: None,
                triggers: None,
                role: None,
                run: Default::default(),
            }));
        }
        drop(sessions);
        if let Request::Kill { exclude, .. } = request {
            if exclude.contains(id) {
                return Some(Response::KillResult {
                    killed: Vec::new(),
                    exit_codes: Default::default(),
                    skipped: vec![id.clone()],
                });
            }
            let handles = self.kill_agents(std::slice::from_ref(id)).await;
            let exit_codes = handles
                .iter()
                .map(|(id, h)| (id.clone(), *h.exit_rx.borrow()))
                .collect();
            return Some(Response::KillResult {
                killed: handles.into_iter().map(|(id, _)| id).collect(),
                exit_codes,
                skipped: Vec::new(),
            });
        }
        Some(Self::inventory_error("UNSUPPORTED_AGENT_OPERATION", "standalone shells support status, logs, send, attach and kill; resumable operations require a project agent".into()))
    }

    async fn validate_live_owner(&self, id: &str, root: &str) -> Result<(), Response> {
        if let Some(handle) = self.sessions.lock().await.get(id)
            && handle.project_root.as_deref() != Some(root)
        {
            return Err(Self::inventory_error(
                "AGENT_OWNERSHIP_CONFLICT",
                format!("agent '{id}' has a live session owned by another scope"),
            ));
        }
        if let Some(chat) = self.live_chat(id)
            && !same_path(&chat.project_root, Path::new(root))
        {
            return Err(Self::inventory_error(
                "AGENT_OWNERSHIP_CONFLICT",
                format!("agent '{id}' has a live chat owned by another scope"),
            ));
        }
        Ok(())
    }

    pub(super) async fn resolve_agent(
        &self,
        id: &str,
        project_root: Option<String>,
    ) -> Result<(Option<String>, Option<String>), Response> {
        let _perf = crate::perf::span("resolve_agent");
        // A live session (PTY or chat) is authoritative for ownership: route by it before
        // reading any manifest. The inventory scan is for agents not running.
        let live = self
            .sessions
            .lock()
            .await
            .get(id)
            .filter(|handle| handle.exit_rx.borrow().is_none())
            .map(|handle| (handle.project_root.clone(), handle.worktree_id.clone()));
        if let Some((owner, worktree)) = live {
            let Some(scope) = project_root.map(PathBuf::from) else {
                return Ok((owner, worktree));
            };
            let scope = tokio::task::spawn_blocking(move || scope.canonical().unwrap_or(scope))
                .await
                .map_err(|e| Self::inventory_error("IO_ERROR", e.to_string()))?;
            if owner.as_ref().is_some_and(|root| same_path(root, &scope)) {
                return Ok((owner, worktree));
            }
            return Err(Self::inventory_error(
                "AGENT_OWNERSHIP_CONFLICT",
                format!("agent '{id}' has a live session owned by another scope"),
            ));
        }
        let project_root = if project_root.is_none() && id.starts_with("ag-home-") {
            self.restore_machine_home().await;
            self.machine_home.get().map(|home| home.scope.clone())
        } else {
            project_root
        };
        let (report, _) = self
            .scan_inventory(project_root, InventoryKind::Agents, None, false)
            .await;
        let matches: Vec<_> = report.agents.iter().filter(|a| a.id == id).collect();
        if matches.len() > 1 {
            return Err(Self::inventory_error(
                "AMBIGUOUS_AGENT",
                format!("agent '{id}' exists in multiple projects; specify a project"),
            ));
        }
        // A readable project that holds the ID owns it: IDs are unique, so a
        // project that can't be read takes nothing from it. Only an ID no
        // readable project holds might be in one that can't be read.
        if matches.is_empty() && !report.complete {
            let unreadable: Vec<&str> = report
                .projects
                .iter()
                .filter(|p| p.error.is_some())
                .map(|p| p.project_root.as_str())
                .collect();
            let message = match unreadable.as_slice() {
                [] => format!(
                    "agent '{id}' was not found, and a project could not be read; specify its project"
                ),
                roots => format!(
                    "agent '{id}' was not found in any readable project; it could be in {}, which can't be read",
                    roots.join(", ")
                ),
            };
            return Err(Self::inventory_error("INVENTORY_INCOMPLETE", message));
        }
        match matches.first() {
            Some(a) => {
                if let Some(root) = &a.project_root {
                    self.validate_live_owner(id, root).await?;
                }
                Ok((a.project_root.clone(), a.worktree_id.clone()))
            }
            None => Err(Self::agent_not_found(id)),
        }
    }

    /// Agent `id`'s mode (C29): from its live session, else `root`'s
    /// manifest; `None` when neither says.
    pub(super) async fn agent_mode(
        &self,
        root: Option<&str>,
        id: &str,
    ) -> Option<pu_core::types::AgentMode> {
        use pu_core::types::AgentMode;
        // A live session says for itself, with or without a manifest.
        if self.live_chat(id).is_some() {
            return Some(AgentMode::Chat);
        }
        if self.sessions.lock().await.contains_key(id) {
            return Some(AgentMode::Terminal);
        }
        let (root, id) = (PathBuf::from(root?), id.to_string());
        tokio::task::spawn_blocking(move || {
            pu_core::manifest::read_manifest(&root)
                .ok()?
                .all_agents()
                .into_iter()
                .find(|agent| agent.id == id)
                .map(|agent| agent.mode)
        })
        .await
        .ok()
        .flatten()
    }
}

/// Whether the request is for the saved prompts, agents, swarms and trigger
/// presets of every project, so that it needs none. Without a project the
/// lists hold only those.
fn is_for_every_project(request: &Request) -> bool {
    match request {
        Request::ListTemplates { .. }
        | Request::ListAgentDefs { .. }
        | Request::ListSwarmDefs { .. }
        | Request::ListTriggerPresets { .. } => true,
        Request::GetTemplate { scope, .. }
        | Request::GetAgentDef { scope, .. }
        | Request::GetSwarmDef { scope, .. }
        | Request::GetTriggerPreset { scope, .. } => scope.as_deref() != Some("local"),
        Request::SaveTemplate { scope, .. }
        | Request::DeleteTemplate { scope, .. }
        | Request::SaveAgentDef { scope, .. }
        | Request::DeleteAgentDef { scope, .. }
        | Request::SaveSwarmDef { scope, .. }
        | Request::DeleteSwarmDef { scope, .. }
        | Request::SaveTriggerPreset { scope, .. }
        | Request::DeleteTriggerPreset { scope, .. } => scope == "global",
        _ => false,
    }
}

/// Requests that may still name a root too broad to be a project (`/`,
/// `$HOME` or an ancestor). An older version could record agents under
/// `$HOME` through `~/.pu`; these let users see, read and stop
/// them, but nothing new is created there.
fn allowed_on_too_broad_root(request: &Request) -> bool {
    matches!(
        request,
        Request::Status { .. }
            | Request::SubscribeStatus { .. }
            | Request::Read { .. }
            | Request::Kill { .. }
    )
}

#[allow(clippy::result_large_err)]
fn check_project_root_scope(
    root: &str,
    legacy_root_use: bool,
    home: Option<&Path>,
) -> Result<(), Response> {
    if legacy_root_use || !is_too_broad_project_root(Path::new(root), home) {
        return Ok(());
    }
    Err(project_root_not_allowed(root))
}

pub(super) fn project_root_not_allowed(root: &str) -> Response {
    Response::Error {
        code: "project_root_not_allowed".into(),
        message: format!(
            "{root} is /, $HOME or an ancestor of $HOME; register a project directory instead"
        ),
        detail: None,
    }
}

/// Existing roots were canonicalized at dispatch. Avoid filesystem I/O
/// while comparing their identities under a registry or activity lock.
fn project_key(root: &str) -> String {
    let path = normalize(Path::new(root));
    let key = path.to_string_lossy().into_owned();
    if cfg!(windows) {
        key.to_lowercase()
    } else {
        key
    }
}

/// A project folder whose manifests are gone was removed by an older client. A
/// missing folder is only unavailable: it may be on an unmounted volume.
/// Only a manifest known to be absent counts: one that cannot be checked (a
/// permission error, a stale network mount) keeps the project.
fn was_removed(root: &Path) -> bool {
    use pu_core::paths::{legacy_manifest_path, manifest_backup_path, manifest_path};

    root.is_dir()
        && [
            manifest_path(root),
            legacy_manifest_path(root),
            manifest_backup_path(root),
        ]
        .iter()
        .all(|path| matches!(path.try_exists(), Ok(false)))
}

/// Whether to write the current registry format even if membership is unchanged.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Unregister {
    Always,
    LegacyMigration,
}

fn write_registry(path: &Path, projects: &impl serde::Serialize) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("json.tmp");
    let write = || -> std::io::Result<()> {
        use std::io::Write;
        let mut file = std::fs::File::create(&temporary)?;
        file.write_all(&serde_json::to_vec_pretty(projects)?)?;
        file.sync_all()?;
        pu_core::fs_retry::rename(&temporary, path)
    };
    write().inspect_err(|_| {
        let _ = pu_core::fs_retry::remove_file(&temporary);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pu_core::types::{Manifest, WorktreeEntry, WorktreeStatus};

    /// Somebody without a project has the same page of saved items as anybody.
    #[tokio::test]
    async fn given_no_project_should_answer_only_what_is_for_every_project() {
        let tmp = tempfile::TempDir::new().unwrap();
        let engine = Engine::with_project_registry(tmp.path().join("registry.json")).unwrap();
        let takes = async |kind: &str, scope: Option<&str>| {
            let mut request = serde_json::json!({"type": kind, "project_root": "", "name": "x", "swarm_name": "x",
                "description": "", "agent": "", "body": "", "agent_type": "claude", "triggers": []});
            if let Some(scope) = scope {
                request["scope"] = scope.into();
            }
            let mut request = serde_json::from_value(request).unwrap();
            engine.prepare_request(&mut request).await.is_ok()
        };
        for (list, one) in [
            ("list_templates", "template"),
            ("list_agent_defs", "agent_def"),
            ("list_swarm_defs", "swarm_def"),
            ("list_trigger_presets", "trigger_preset"),
        ] {
            assert!(takes(list, None).await, "{list}");
            assert!(takes(&format!("get_{one}"), None).await, "{one}");
            for doing in ["get", "save", "delete"] {
                let kind = format!("{doing}_{one}");
                assert!(takes(&kind, Some("global")).await, "{kind}");
                assert!(!takes(&kind, Some("local")).await, "{kind}");
            }
        }
        assert!(!takes("run_swarm", None).await);
    }

    /// MESH-ISSUE.52: a root's canonical form is looked up once per window,
    /// not per request; a root that cannot be canonicalized is not cached.
    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_root_named_again_within_the_window_should_reuse_its_canonical_form() {
        let tmp = tempfile::TempDir::new().unwrap();
        let (first, second) = (tmp.path().join("first"), tmp.path().join("second"));
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let link = tmp.path().join("project");
        let root = link.to_string_lossy().into_owned();
        let engine = Engine::new();

        assert_eq!(engine.canonical_root(&root).await, None, "missing");
        std::os::unix::fs::symlink(&first, &link).unwrap();
        let canonical = |p: &Path| Some(p.canonical().unwrap().to_string_lossy().into_owned());
        assert_eq!(engine.canonical_root(&root).await, canonical(&first));
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&second, &link).unwrap();
        assert_eq!(
            engine.canonical_root(&root).await,
            canonical(&first),
            "reused within the window"
        );
    }

    async fn init(engine: &Engine, root: &Path) -> String {
        std::fs::create_dir_all(root).unwrap();
        let root = root.canonical().unwrap().to_string_lossy().into_owned();
        assert!(matches!(
            engine
                .handle_request(Request::Init {
                    project_root: root.clone()
                })
                .await,
            Response::InitResult { .. }
        ));
        root
    }

    async fn inventory(engine: &Engine, kind: InventoryKind) -> InventoryReport {
        match engine
            .handle_request(Request::Inventory {
                project_root: None,
                kind,
                state: None,
            })
            .await
        {
            Response::Inventory(report) => report,
            other => panic!("unexpected response: {other:?}"),
        }
    }

    #[tokio::test]
    async fn given_concurrent_registration_should_persist_every_project() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("registry.json");
        let engine = Engine::with_project_registry(path.clone()).unwrap();
        let first = tmp.path().join("first");
        let second = tmp.path().join("second");
        let (first, second) = tokio::join!(init(&engine, &first), init(&engine, &second));
        // Concurrent registrations land in completion order.
        let mut registered = Engine::with_project_registry(path)
            .unwrap()
            .registered_projects();
        registered.sort();
        assert_eq!(registered, vec![first, second]);
    }

    async fn reorder(engine: &Engine, roots: &[&str]) -> Vec<String> {
        match engine
            .handle_request(Request::ReorderProjects {
                project_roots: roots.iter().map(|r| r.to_string()).collect(),
            })
            .await
        {
            Response::ProjectOrder { project_roots } => project_roots,
            other => panic!("unexpected response: {other:?}"),
        }
    }

    #[tokio::test]
    async fn given_registration_should_keep_insertion_order_not_path_order() {
        let tmp = tempfile::TempDir::new().unwrap();
        let engine = Engine::with_project_registry(tmp.path().join("registry.json")).unwrap();
        let zeta = init(&engine, &tmp.path().join("zeta")).await;
        let alpha = init(&engine, &tmp.path().join("alpha")).await;
        assert_eq!(
            engine.registered_projects(),
            vec![zeta.clone(), alpha.clone()]
        );
        let names: Vec<_> = inventory(&engine, InventoryKind::Projects)
            .await
            .projects
            .into_iter()
            .map(|p| p.project_root)
            .collect();
        assert_eq!(names, vec![zeta, alpha]);
    }

    /// A client shows a project the moment it opens it, but the daemon only
    /// registers it once `Init` finishes. A move made in between must hold:
    /// the registration that follows may not append the project at the end
    /// and push the order the user just changed.
    #[tokio::test]
    async fn given_a_reorder_naming_a_project_still_opening_it_registers_in_place() {
        let tmp = tempfile::TempDir::new().unwrap();
        let engine = Engine::with_project_registry(tmp.path().join("registry.json")).unwrap();
        let first = init(&engine, &tmp.path().join("first")).await;
        let opening = tmp.path().join("opening");
        std::fs::create_dir_all(&opening).unwrap();
        let opening_root = opening.canonical().unwrap().to_string_lossy().into_owned();

        assert_eq!(
            reorder(&engine, &[&opening_root, &first]).await,
            vec![first.clone()]
        );
        let opened = init(&engine, &opening).await;

        assert_eq!(engine.registered_projects(), vec![opened, first]);
    }

    #[tokio::test]
    async fn given_a_later_reorder_the_earlier_place_of_an_opening_project_is_dropped() {
        let tmp = tempfile::TempDir::new().unwrap();
        let engine = Engine::with_project_registry(tmp.path().join("registry.json")).unwrap();
        let first = init(&engine, &tmp.path().join("first")).await;
        let second = init(&engine, &tmp.path().join("second")).await;
        let opening = tmp.path().join("opening");
        std::fs::create_dir_all(&opening).unwrap();
        let opening_root = opening.canonical().unwrap().to_string_lossy().into_owned();

        reorder(&engine, &[&opening_root, &first, &second]).await;
        reorder(&engine, &[&second, &first]).await;
        let opened = init(&engine, &opening).await;

        assert_eq!(engine.registered_projects(), vec![second, first, opened]);
    }

    #[tokio::test]
    async fn given_a_reorder_naming_a_project_still_opening_it_lands_between_its_neighbours() {
        let tmp = tempfile::TempDir::new().unwrap();
        let engine = Engine::with_project_registry(tmp.path().join("registry.json")).unwrap();
        let first = init(&engine, &tmp.path().join("first")).await;
        let last = init(&engine, &tmp.path().join("last")).await;
        let opening = tmp.path().join("opening");
        std::fs::create_dir_all(&opening).unwrap();
        let opening_root = opening.canonical().unwrap().to_string_lossy().into_owned();

        reorder(&engine, &[&first, &opening_root, &last]).await;
        let opened = init(&engine, &opening).await;

        assert_eq!(engine.registered_projects(), vec![first, opened, last]);
    }

    fn opening_root(tmp: &tempfile::TempDir) -> (PathBuf, String) {
        let opening = tmp.path().join("opening");
        std::fs::create_dir_all(&opening).unwrap();
        let root = opening.canonical().unwrap().to_string_lossy().into_owned();
        (opening, root)
    }

    /// An open that never registers must not place the root when it is
    /// added again much later.
    #[tokio::test]
    async fn given_a_requested_place_older_than_its_ttl_a_late_registration_goes_last() {
        let tmp = tempfile::TempDir::new().unwrap();
        let engine = Engine::with_project_registry(tmp.path().join("registry.json")).unwrap();
        let first = init(&engine, &tmp.path().join("first")).await;
        let (opening, opening_root) = opening_root(&tmp);
        reorder(&engine, &[&opening_root, &first]).await;

        {
            let mut registry = engine.project_registry.lock().unwrap();
            let requested = registry.requested_order.as_mut().unwrap();
            requested.at = std::time::Instant::now()
                .checked_sub(REQUESTED_ORDER_TTL + Duration::from_secs(1))
                .expect("the clock reaches back past the TTL");
        }
        let opened = init(&engine, &opening).await;

        assert_eq!(engine.registered_projects(), vec![first, opened]);
        assert!(
            engine
                .project_registry
                .lock()
                .unwrap()
                .requested_order
                .is_none()
        );
    }

    #[tokio::test]
    async fn given_a_project_removed_while_opening_its_requested_place_is_dropped() {
        let tmp = tempfile::TempDir::new().unwrap();
        let engine = Engine::with_project_registry(tmp.path().join("registry.json")).unwrap();
        let first = init(&engine, &tmp.path().join("first")).await;
        let (opening, opening_root) = opening_root(&tmp);
        reorder(&engine, &[&opening_root, &first]).await;

        assert!(matches!(
            engine
                .handle_request(Request::RemoveProject {
                    project_root: opening_root.clone(),
                    suspend_agents: false,
                })
                .await,
            Response::ProjectRemoved { removed: false, .. }
        ));
        let opened = init(&engine, &opening).await;

        assert_eq!(engine.registered_projects(), vec![first, opened]);
    }

    #[tokio::test]
    async fn given_a_registered_project_removed_its_requested_place_is_dropped() {
        let tmp = tempfile::TempDir::new().unwrap();
        let engine = Engine::with_project_registry(tmp.path().join("registry.json")).unwrap();
        let first = init(&engine, &tmp.path().join("first")).await;
        let second = init(&engine, &tmp.path().join("second")).await;
        let (_, opening_root) = opening_root(&tmp);
        reorder(&engine, &[&second, &opening_root, &first]).await;

        engine
            .unregister_projects(vec![second.clone()], Unregister::Always)
            .await
            .unwrap();

        let requested = engine
            .project_registry
            .lock()
            .unwrap()
            .requested_order
            .clone();
        assert_eq!(
            requested.map(|requested| requested.roots),
            Some(vec![opening_root, first])
        );
    }

    /// A removal that found the root unregistered may race its `Init`. Dropping
    /// its requested place must leave a registration that landed meanwhile alone.
    #[tokio::test]
    async fn given_a_project_registered_meanwhile_forgetting_its_place_keeps_it_registered() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("registry.json");
        let engine = Engine::with_project_registry(path.clone()).unwrap();
        let first = init(&engine, &tmp.path().join("first")).await;
        let (opening, opening_root) = opening_root(&tmp);
        reorder(&engine, &[&opening_root, &first]).await;
        // `Init` lands between the removal's registry check and its update.
        let opened = init(&engine, &opening).await;
        let saved = std::fs::read(&path).unwrap();
        // The init's own push may trail it by up to a second (the daemon's
        // one-a-second coalescing, MESH-ISSUE.25): let it pass first.
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        let mut pushes = engine.subscribe_projects();

        engine.forget_requested_place(opened.clone()).await.unwrap();

        assert_eq!(engine.registered_projects(), vec![opened.clone(), first]);
        let registry = engine.project_registry.lock().unwrap().clone();
        assert!(!registry.removed.iter().any(|r| same_path(r, &opened)));
        assert_eq!(std::fs::read(&path).unwrap(), saved);
        assert!(pushes.try_recv().is_err());
    }

    /// Keeping a requested place changes nothing clients see. A push, or a
    /// save, would make a client re-sort to the unchanged order and briefly
    /// drop the opening project to the bottom.
    #[tokio::test]
    async fn given_a_reorder_that_only_keeps_a_requested_place_nothing_is_saved_or_pushed() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("registry.json");
        let engine = Engine::with_project_registry(path.clone()).unwrap();
        let first = init(&engine, &tmp.path().join("first")).await;
        let (_, opening_root) = opening_root(&tmp);
        let mut pushes = engine.subscribe_projects();
        std::fs::remove_file(&path).unwrap();

        assert_eq!(
            reorder(&engine, &[&opening_root, &first]).await,
            vec![first.clone()]
        );

        assert!(matches!(
            pushes.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        assert!(!path.exists(), "the registry was written");
        assert!(
            engine
                .project_registry
                .lock()
                .unwrap()
                .requested_order
                .is_some()
        );
    }

    #[tokio::test]
    async fn given_reorder_should_persist_the_order_across_restart() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("registry.json");
        let engine = Engine::with_project_registry(path.clone()).unwrap();
        let a = init(&engine, &tmp.path().join("a")).await;
        let b = init(&engine, &tmp.path().join("b")).await;
        let c = init(&engine, &tmp.path().join("c")).await;
        let order = reorder(&engine, &[&c, &a, &b]).await;
        assert_eq!(order, vec![c.clone(), a.clone(), b.clone()]);
        assert_eq!(engine.registered_projects(), order);
        drop(engine);
        let engine = Engine::with_project_registry(path).unwrap();
        assert_eq!(engine.registered_projects(), vec![c, a, b]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_partial_or_unknown_reorder_should_keep_every_registered_project() {
        let tmp = tempfile::TempDir::new().unwrap();
        let engine = Engine::with_project_registry(tmp.path().join("registry.json")).unwrap();
        let a = init(&engine, &tmp.path().join("a")).await;
        let b = init(&engine, &tmp.path().join("b")).await;
        let c = init(&engine, &tmp.path().join("c")).await;
        let alias = tmp.path().join("alias");
        std::os::unix::fs::symlink(&c, &alias).unwrap();
        let order = reorder(&engine, &["/nowhere", alias.to_str().unwrap(), &c, &b]).await;
        assert_eq!(order, vec![c, b, a]);
    }

    /// `unix` as an absolute path on this platform: as written on Unix, on
    /// drive `C:` on Windows (where `/a` has no drive and is not absolute).
    fn absolute(unix: &str) -> String {
        if cfg!(windows) {
            format!("C:{}", unix.replace('/', "\\"))
        } else {
            unix.to_owned()
        }
    }

    #[tokio::test]
    async fn given_an_existing_registry_file_should_load_in_its_stored_order() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("registry.json");
        let (a, b) = (absolute("/a/project"), absolute("/b/project"));
        std::fs::write(&path, serde_json::to_vec(&[&b, &a, &b]).unwrap()).unwrap();
        let engine = Engine::with_project_registry(path).unwrap();
        assert_eq!(engine.registered_projects(), vec![b, a]);
    }

    #[tokio::test]
    async fn given_registry_write_failure_should_report_failure_and_not_claim_registration() {
        let tmp = tempfile::TempDir::new().unwrap();
        let parent = tmp.path().join("blocked");
        let engine = Engine::with_project_registry(parent.join("registry.json")).unwrap();
        // Loading created the folder for the install ID; replace it with a file.
        let _ = std::fs::remove_dir_all(&parent);
        std::fs::write(&parent, b"not a directory").unwrap();
        let response = engine
            .handle_request(Request::Init {
                project_root: tmp.path().join("project").to_string_lossy().into_owned(),
            })
            .await;
        assert!(matches!(response, Response::Error { code, .. } if code == "IO_ERROR"));
        assert!(engine.registered_projects().is_empty());
    }

    #[tokio::test]
    async fn given_unreadable_live_project_should_still_include_the_owned_agent() {
        let (engine, id, tmp) = crate::test_helpers::init_and_spawn().await;
        std::fs::write(
            pu_core::paths::manifest_path(&tmp.path().join("project")),
            b"corrupt",
        )
        .unwrap();
        let report = inventory(&engine, InventoryKind::Agents).await;
        assert!(!report.complete);
        assert_eq!(report.summary.running, 1);
        assert_eq!(report.agents[0].id, id);
        assert!(report.agents[0].project_root.is_some());
        assert!(report.projects[0].error.is_some());
        assert!(engine.resolve_agent(&id, None).await.is_ok());
        engine.kill_all_sessions(Duration::from_millis(10)).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_registered_projects_should_survive_restart_and_deduplicate_aliases() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("registry.json");
        let engine = Engine::with_project_registry(path.clone()).unwrap();
        let root = init(&engine, &tmp.path().join("project")).await;
        let alias = tmp.path().join("alias");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        engine
            .handle_request(Request::Status {
                project_root: alias.to_string_lossy().into_owned(),
                agent_id: None,
            })
            .await;
        assert_eq!(engine.registered_projects(), vec![root.clone()]);
        drop(engine);
        let engine = Engine::with_project_registry(path).unwrap();
        assert_eq!(engine.registered_projects(), vec![root]);
        assert_eq!(
            inventory(&engine, InventoryKind::Projects)
                .await
                .summary
                .projects,
            1
        );
        assert_eq!(engine.sessions.lock().await.len(), 0);
    }

    #[tokio::test]
    async fn given_home_with_a_manifest_should_never_be_registered() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("registry.json");
        std::fs::create_dir_all(tmp.path().join("home/.pu")).unwrap();
        let home = tmp.path().join("home").canonical().unwrap();
        // `~/.pu` doubles as the global dir, so `$HOME` can look initialized.
        manifest::write_manifest(&home, &Manifest::new(home.to_string_lossy().into_owned()))
            .unwrap();
        let mut engine = Engine::with_project_registry(path.clone()).unwrap();
        engine.home = Some(home.clone());
        for root in [home.clone(), home.parent().unwrap().to_path_buf()] {
            engine
                .register_project(&root.to_string_lossy(), false)
                .await
                .unwrap();
        }
        assert!(engine.registered_projects().is_empty());
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn given_legacy_home_project_requests_should_refuse_changes_but_serve_cleanup() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("registry.json");
        std::fs::create_dir_all(tmp.path().join("home/.pu")).unwrap();
        let home = tmp.path().join("home").canonical().unwrap();
        let root = home.to_string_lossy().into_owned();
        // An older version recorded `$HOME` as a project in the global dir.
        manifest::write_manifest(&home, &Manifest::new(root.clone())).unwrap();
        let before = std::fs::read(pu_core::paths::manifest_path(&home)).unwrap();
        let mut engine = Engine::with_project_registry(path.clone()).unwrap();
        engine.home = Some(home.clone());

        let spawn: Request = serde_json::from_value(serde_json::json!({
            "type": "spawn", "project_root": root, "prompt": "", "agent": "terminal",
        }))
        .unwrap();
        let worktree = Request::CreateWorktree {
            project_root: root.clone(),
            name: Some("wt".into()),
            base: None,
            fetch_base: false,
            allow_local_base: false,
            base_commit: None,
        };
        for refused in [spawn, worktree] {
            let response = engine.handle_request(refused).await;
            assert!(
                matches!(&response, Response::Error { code, .. } if code == "project_root_not_allowed"),
                "{response:?}"
            );
        }
        assert_eq!(
            std::fs::read(pu_core::paths::manifest_path(&home)).unwrap(),
            before,
            "a refused request must not touch the legacy manifest"
        );

        let status = engine
            .handle_request(Request::Status {
                project_root: root.clone(),
                agent_id: None,
            })
            .await;
        assert!(
            matches!(status, Response::StatusReport { .. }),
            "{status:?}"
        );
        assert!(engine.registered_projects().is_empty());
        assert!(!path.exists());
    }

    #[test]
    fn given_too_broad_root_should_refuse_creating_ops_but_allow_legacy_cleanup() {
        let tmp = tempfile::TempDir::new().unwrap();
        let home = tmp.path().canonical().unwrap().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let root = home.to_string_lossy().into_owned();
        let spawn: Request = serde_json::from_value(serde_json::json!({
            "type": "spawn", "project_root": root, "prompt": "",
        }))
        .unwrap();
        for refused in [
            spawn,
            Request::Init {
                project_root: root.clone(),
            },
            Request::CreateWorktree {
                project_root: root.clone(),
                name: None,
                base: None,
                fetch_base: false,
                allow_local_base: false,
                base_commit: None,
            },
        ] {
            let allowed = allowed_on_too_broad_root(&refused);
            assert!(matches!(
                check_project_root_scope(&root, allowed, Some(&home)),
                Err(Response::Error { code, .. }) if code == "project_root_not_allowed"
            ));
        }
        for cleanup in [
            Request::Status {
                project_root: root.clone(),
                agent_id: None,
            },
            Request::Kill {
                project_root: root.clone(),
                target: KillTarget::All,
                exclude: vec![],
            },
        ] {
            let allowed = allowed_on_too_broad_root(&cleanup);
            assert!(check_project_root_scope(&root, allowed, Some(&home)).is_ok());
        }
        // An ordinary project is unaffected.
        let project = home.join("code").to_string_lossy().into_owned();
        assert!(check_project_root_scope(&project, false, Some(&home)).is_ok());
    }

    #[tokio::test]
    async fn given_registry_listing_a_too_broad_root_should_purge_it_on_load() {
        let tmp = tempfile::TempDir::new().unwrap();
        let project = tmp.path().canonical().unwrap().join("project");
        let project = project.to_string_lossy().into_owned();
        let path = tmp.path().join("registry.json");
        let filesystem_root = absolute("/");
        std::fs::write(
            &path,
            serde_json::to_vec(&[filesystem_root.as_str(), project.as_str()]).unwrap(),
        )
        .unwrap();

        let engine = Engine::with_project_registry(path.clone()).unwrap();
        assert_eq!(engine.registered_projects(), vec![project.clone()]);
        let stored: Vec<String> = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(stored, vec![project]);
    }

    #[tokio::test]
    async fn given_invalid_project_should_not_pollute_the_registry() {
        let tmp = tempfile::TempDir::new().unwrap();
        let engine = Engine::new();
        let response = engine
            .handle_request(Request::Status {
                project_root: tmp.path().to_string_lossy().into_owned(),
                agent_id: None,
            })
            .await;
        assert!(matches!(response, Response::Error { .. }));
        assert!(engine.registered_projects().is_empty());
    }

    #[tokio::test]
    async fn given_corrupt_registry_should_report_an_error_instead_of_an_empty_inventory() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("registry.json");
        std::fs::write(&path, b"corrupted").unwrap();
        assert!(Engine::with_project_registry(path).is_err());
    }

    #[tokio::test]
    async fn given_multiple_projects_should_flatten_agents_and_worktrees_with_consistent_counts() {
        let (engine, live_id, tmp) = crate::test_helpers::init_and_spawn().await;
        let first = tmp.path().join("project").canonical().unwrap();
        let second = init(&engine, &tmp.path().join("second")).await;
        let source = manifest::read_manifest(&first).unwrap().agents[&live_id].clone();
        let mut m = manifest::read_manifest(Path::new(&second)).unwrap();
        let mut suspended = source.clone();
        suspended.id = "ag-suspended".into();
        suspended.agent_type = "codex".into();
        suspended.suspended = true;
        suspended.pid = None;
        suspended.prompt = Some("a large private prompt".repeat(100));
        m.agents.insert(suspended.id.clone(), suspended);
        let mut unknown = source.clone();
        unknown.id = "ag-unknown".into();
        m.agents.insert(unknown.id.clone(), unknown);
        let mut broken = source;
        broken.id = "ag-broken".into();
        broken.status = AgentStatus::Broken;
        broken.exit_code = Some(0);
        let mut agents = indexmap::IndexMap::new();
        agents.insert(broken.id.clone(), broken);
        m.worktrees.insert(
            "wt-1".into(),
            WorktreeEntry {
                id: "wt-1".into(),
                name: "feature".into(),
                path: format!("{second}-worktrees/wt-1"),
                branch: "pu/feature".into(),
                base_branch: None,
                parent_worktree_id: None,
                status: WorktreeStatus::Active,
                agents,
                created_at: chrono::Utc::now(),
                merged_at: None,
                error: None,
            },
        );
        manifest::write_manifest(Path::new(&second), &m).unwrap();
        let report = inventory(&engine, InventoryKind::Agents).await;
        assert!(report.complete);
        assert_eq!(report.summary.projects, 2);
        assert_eq!(report.summary.agents, 4);
        assert_eq!(report.summary.running, 1);
        assert_eq!(report.summary.running_terminals, 1);
        assert_eq!(report.summary.running_ai_agents, 0);
        assert_eq!(report.summary.suspended, 1);
        assert_eq!(report.summary.broken, 1);
        assert_eq!(report.summary.unknown, 1);
        assert_eq!(
            report
                .agents
                .iter()
                .filter(|a| a.state == AgentQueryState::Running)
                .count(),
            report.summary.running
        );
        assert!(
            !serde_json::to_string(&report)
                .unwrap()
                .contains("private prompt")
        );
        let filtered = engine
            .inventory(None, InventoryKind::Agents, Some(AgentQueryState::Running))
            .await;
        assert_eq!(filtered.agents.len(), 1);
        assert_eq!(filtered.agents[0].id, live_id);
        let worktrees = inventory(&engine, InventoryKind::Worktrees).await;
        assert_eq!(worktrees.worktrees.len(), 1);
        assert_eq!(worktrees.worktrees[0].project_root, second);
        assert_eq!(worktrees.worktrees[0].agent_ids, vec!["ag-broken"]);
        let summary = inventory(&engine, InventoryKind::Summary).await;
        assert_eq!(summary.summary.agents, 4);
        assert!(summary.agents.is_empty());
        assert!(summary.worktrees.is_empty());
        engine.kill_all_sessions(Duration::from_millis(10)).await;
    }

    #[tokio::test]
    async fn given_a_ready_chat_agent_without_a_session_should_report_it_running() {
        let (engine, live_id, tmp) = crate::test_helpers::init_and_spawn().await;
        let root = tmp.path().join("project").canonical().unwrap();
        let mut m = manifest::read_manifest(&root).unwrap();
        let source = m.agents[&live_id].clone();
        let mut chat = source.clone();
        chat.id = "ag-chat".into();
        chat.agent_type = "claude".into();
        chat.mode = pu_core::types::AgentMode::Chat;
        chat.pid = None;
        m.agents.insert(chat.id.clone(), chat);
        let mut stopped = source.clone();
        stopped.id = "ag-chat-stopped".into();
        stopped.mode = pu_core::types::AgentMode::Chat;
        stopped.status = AgentStatus::Broken;
        m.agents.insert(stopped.id.clone(), stopped);
        let mut parked = source;
        parked.id = "ag-chat-suspended".into();
        parked.mode = pu_core::types::AgentMode::Chat;
        parked.suspended = true;
        m.agents.insert(parked.id.clone(), parked);
        manifest::write_manifest(&root, &m).unwrap();

        let report = inventory(&engine, InventoryKind::Agents).await;
        let state = |id: &str| report.agents.iter().find(|a| a.id == id).unwrap().state;
        assert_eq!(state("ag-chat"), AgentQueryState::Running);
        assert_eq!(state("ag-chat-stopped"), AgentQueryState::Broken);
        assert_eq!(state("ag-chat-suspended"), AgentQueryState::Suspended);
        assert_eq!(report.summary.running, 2);
        assert_eq!(report.summary.running_ai_agents, 1);
        engine.kill_all_sessions(Duration::from_millis(10)).await;
    }

    #[tokio::test]
    async fn given_agent_id_without_scope_should_route_status_and_kill_to_its_project() {
        let (engine, id, tmp) = crate::test_helpers::init_and_spawn().await;
        init(&engine, &tmp.path().join("other")).await;
        let status = engine
            .handle_request(Request::Status {
                project_root: String::new(),
                agent_id: Some(id.clone()),
            })
            .await;
        assert!(matches!(status, Response::AgentStatus(a) if a.id == id));
        let kill = engine
            .handle_request(Request::Kill {
                project_root: String::new(),
                target: KillTarget::Agent(id.clone()),
                exclude: Vec::new(),
            })
            .await;
        assert!(matches!(kill, Response::KillResult { killed, .. } if killed == vec![id.clone()]));
        assert!(!engine.sessions.lock().await.contains_key(&id));
    }

    #[tokio::test]
    async fn given_unavailable_project_should_report_partial_inventory_and_require_scope_for_resolution()
     {
        let (engine, id, tmp) = crate::test_helpers::init_and_spawn().await;
        let missing = init(&engine, &tmp.path().join("missing")).await;
        std::fs::remove_dir_all(&missing).unwrap();
        let report = inventory(&engine, InventoryKind::Agents).await;
        assert!(!report.complete);
        assert_eq!(report.projects.len(), 2);
        assert!(
            report
                .projects
                .iter()
                .any(|p| !p.available && p.error.is_some())
        );
        assert!(engine.resolve_agent(&id, None).await.is_ok());
        assert!(matches!(engine.resolve_agent("ag-unobserved", None).await,
            Err(Response::Error { code, .. }) if code == "INVENTORY_INCOMPLETE"));
        let root = tmp.path().join("project").to_string_lossy().into_owned();
        assert!(engine.resolve_agent(&id, Some(root)).await.is_ok());
        engine.kill_all_sessions(Duration::from_millis(10)).await;
    }

    /// One unreadable project used to refuse every agent ID on
    /// the machine. An ID a readable project holds resolves; one no readable
    /// project holds is refused naming the project it could be in.
    #[tokio::test]
    async fn given_unreadable_project_should_resolve_agents_of_readable_ones_and_name_it_otherwise()
    {
        let tmp = tempfile::TempDir::new().unwrap();
        let engine = Engine::new();
        let readable = init(&engine, &tmp.path().join("readable")).await;
        let unreadable = init(&engine, &tmp.path().join("unreadable")).await;
        // A finished agent: only its manifest entry is left to find it by.
        pu_core::manifest::update_manifest(Path::new(&readable), |mut m| {
            let agent: AgentEntry = serde_json::from_value(serde_json::json!({
                "id": "ag-finished", "name": "x", "agentType": "terminal",
                "status": "broken", "exitCode": 0, "startedAt": chrono::Utc::now(),
            }))
            .unwrap();
            m.agents.insert(agent.id.clone(), agent);
            m
        })
        .unwrap();
        std::fs::write(
            pu_core::paths::manifest_path(Path::new(&unreadable)),
            "{ not a manifest",
        )
        .unwrap();

        let (root, worktree) = engine.resolve_agent("ag-finished", None).await.unwrap();
        assert_eq!(root.as_deref(), Some(readable.as_str()));
        assert_eq!(worktree, None);
        match engine.resolve_agent("ag-elsewhere", None).await {
            Err(Response::Error { code, message, .. }) => {
                assert_eq!(code, "INVENTORY_INCOMPLETE");
                assert!(message.contains(&unreadable), "{message}");
                assert!(!message.contains(&readable), "{message}");
            }
            other => panic!("expected INVENTORY_INCOMPLETE, got {other:?}"),
        }
    }

    /// Replace `root`'s manifest with a FIFO: any read of it blocks until a
    /// writer appears, so a scan of that project shows up as a stall.
    #[cfg(unix)]
    fn block_manifest_reads(root: &Path) -> PathBuf {
        let manifest = pu_core::paths::manifest_path(root);
        std::fs::remove_file(&manifest).unwrap();
        let path = std::ffi::CString::new(manifest.to_string_lossy().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        manifest
    }

    /// Unblock any reader stuck on a [`block_manifest_reads`] FIFO.
    #[cfg(unix)]
    async fn release_manifest_readers(fifo: &Path) {
        use std::os::unix::fs::OpenOptionsExt;
        for _ in 0..20 {
            let _ = std::fs::OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(fifo);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// PERF-AG-5: a targeted command for a live agent resolves its project from
    /// the running sessions; it reads no other project's manifest.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn given_a_live_agent_and_20_projects_should_resolve_from_sessions_without_any_scan() {
        let (engine, id, tmp) = crate::test_helpers::init_and_spawn().await;
        let owner = tmp
            .path()
            .join("project")
            .canonical()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        for n in 0..18 {
            init(&engine, &tmp.path().join(format!("other-{n}"))).await;
        }
        let blocked = init(&engine, &tmp.path().join("blocked")).await;
        assert_eq!(engine.registered_projects().len(), 20);
        let fifo = block_manifest_reads(Path::new(&blocked));

        let started = std::time::Instant::now();
        let resolved =
            tokio::time::timeout(Duration::from_secs(5), engine.resolve_agent(&id, None)).await;
        let resolve_time = started.elapsed();
        let started = std::time::Instant::now();
        let status = tokio::time::timeout(
            Duration::from_secs(5),
            engine.handle_request(Request::Status {
                project_root: String::new(),
                agent_id: Some(id.clone()),
            }),
        )
        .await;
        let status_time = started.elapsed();
        release_manifest_readers(&fifo).await;
        engine.kill_all_sessions(Duration::from_millis(10)).await;

        assert!(
            matches!(&resolved, Ok(Ok((Some(root), None))) if *root == owner),
            "{resolved:?}"
        );
        // A scan would wait out the 2s manifest read timeout of `blocked`.
        assert!(resolve_time < Duration::from_secs(1), "{resolve_time:?}");
        assert!(
            matches!(&status, Ok(Response::AgentStatus(report)) if report.id == id),
            "{status:?}"
        );
        assert!(status_time < Duration::from_secs(1), "{status_time:?}");
    }

    #[tokio::test]
    async fn given_a_screen_aware_agent_should_report_its_input_phase_in_the_inventory() {
        let (engine, id, _tmp) = crate::test_helpers::init_and_spawn().await;
        engine
            .sessions
            .lock()
            .await
            .get_mut(&id)
            .unwrap()
            .screen_aware = true;
        let report = inventory(&engine, InventoryKind::Agents).await;
        engine.kill_all_sessions(Duration::from_millis(10)).await;
        let agent = report.agents.iter().find(|a| a.id == id).unwrap();
        assert!(agent.screen_aware);
        assert!(agent.phase.is_some(), "{agent:?}");
    }

    #[tokio::test]
    async fn given_duplicate_agent_ids_should_route_the_live_process_to_its_owner_and_count_it_once()
     {
        let (engine, id, tmp) = crate::test_helpers::init_and_spawn().await;
        let first = tmp.path().join("project");
        let second = init(&engine, &tmp.path().join("duplicate")).await;
        let source = manifest::read_manifest(&first).unwrap().agents[&id].clone();
        let mut m = Manifest::new(second.clone());
        m.agents.insert(id.clone(), source);
        manifest::write_manifest(Path::new(&second), &m).unwrap();
        // The live session decides which project owns the running process.
        let owner = first.canonical().unwrap().to_string_lossy().into_owned();
        assert!(
            matches!(engine.resolve_agent(&id, None).await, Ok((Some(root), None)) if root == owner)
        );
        assert_eq!(
            inventory(&engine, InventoryKind::Agents)
                .await
                .summary
                .running,
            1
        );
        assert!(
            matches!(engine.resolve_agent(&id, Some(second.clone())).await,
            Err(Response::Error { code, .. }) if code == "AGENT_OWNERSHIP_CONFLICT")
        );
        let result = engine
            .handle_request(Request::Kill {
                project_root: second,
                target: KillTarget::Agent(id.clone()),
                exclude: Vec::new(),
            })
            .await;
        assert!(
            matches!(result, Response::Error { code, .. } if code == "AGENT_OWNERSHIP_CONFLICT")
        );
        assert!(engine.sessions.lock().await.contains_key(&id));
        engine.kill_all_sessions(Duration::from_millis(10)).await;
        // With no live process the durable inventory is ambiguous.
        assert!(
            matches!(engine.resolve_agent(&id, None).await, Err(Response::Error { code, .. }) if code == "AMBIGUOUS_AGENT")
        );
    }

    #[tokio::test]
    async fn given_exited_session_before_reaping_should_not_count_as_running() {
        let (engine, id, _tmp) = crate::test_helpers::init_and_spawn().await;
        let handle = engine.sessions.lock().await;
        let mut exit = handle[&id].exit_rx.clone();
        engine
            .pty_host
            .write_to_pty(&handle[&id].pty(), b"exit\r")
            .await
            .unwrap();
        drop(handle);
        // The shell reads the typed-ahead `exit` once started; pwsh can take
        // several seconds to start when the suite loads the machine.
        tokio::time::timeout(Duration::from_secs(30), async {
            while exit.borrow_and_update().is_none() {
                exit.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
        assert!(engine.sessions.lock().await.contains_key(&id));
        assert_eq!(
            inventory(&engine, InventoryKind::Agents)
                .await
                .summary
                .running,
            0
        );
        assert!(matches!(
            engine.handle_request(Request::Health).await,
            Response::HealthReport { agent_count: 0, .. }
        ));
    }

    #[tokio::test]
    async fn given_missing_manifest_in_current_registry_should_keep_it_registered_after_restart() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("registry.json");
        let engine = Engine::with_project_registry(path.clone()).unwrap();
        let kept = init(&engine, &tmp.path().join("kept")).await;
        let missing = init(&engine, &tmp.path().join("missing")).await;
        std::fs::remove_file(pu_core::paths::manifest_path(Path::new(&missing))).unwrap();
        drop(engine);

        let restarted = Engine::with_project_registry(path).unwrap();
        restarted.prune_removed_projects().await;
        let report = inventory(&restarted, InventoryKind::Projects).await;
        assert!(!report.complete);
        assert_eq!(restarted.registered_projects(), vec![kept, missing.clone()]);
        let unavailable: Vec<_> = report.projects.iter().filter(|p| !p.available).collect();
        assert_eq!(unavailable.len(), 1);
        assert_eq!(unavailable[0].project_root, missing);
    }

    #[tokio::test]
    async fn given_registry_listing_a_project_removed_by_an_older_client_should_drop_it_after_load()
    {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("registry.json");
        let engine = Engine::with_project_registry(path.clone()).unwrap();
        let kept = init(&engine, &tmp.path().join("kept")).await;
        let removed = init(&engine, &tmp.path().join("removed")).await;
        // A missing folder may be an unmounted volume, so it stays.
        let unmounted = tmp.path().join("unmounted").to_string_lossy().into_owned();
        drop(engine);
        std::fs::remove_file(pu_core::paths::manifest_path(Path::new(&removed))).unwrap();
        let mut stored = vec![kept.clone(), removed, unmounted.clone()];
        stored.sort();
        std::fs::write(&path, serde_json::to_vec(&stored).unwrap()).unwrap();

        let engine = Engine::with_project_registry(path.clone()).unwrap();
        engine.prune_removed_projects().await;
        let mut expected = vec![kept, unmounted];
        expected.sort();
        assert_eq!(engine.registered_projects(), expected);
        let on_disk: ProjectRegistry =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(on_disk.registered, expected);
    }

    #[tokio::test]
    async fn given_corrupt_manifest_should_keep_project_registered() {
        let tmp = tempfile::TempDir::new().unwrap();
        let engine = Engine::with_project_registry(tmp.path().join("registry.json")).unwrap();
        let root = init(&engine, &tmp.path().join("project")).await;
        std::fs::write(pu_core::paths::manifest_path(Path::new(&root)), b"corrupt").unwrap();

        let report = inventory(&engine, InventoryKind::Projects).await;
        assert!(!report.complete);
        assert_eq!(report.projects.len(), 1);
        assert!(!report.projects[0].available);
        assert_eq!(engine.registered_projects(), vec![root]);
    }

    #[tokio::test]
    async fn given_v1_or_backup_without_v2_should_keep_projects_during_registry_upgrade() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("registry.json");
        let engine = Engine::with_project_registry(path.clone()).unwrap();
        let v1 = init(&engine, &tmp.path().join("legacy")).await;
        let recoverable = init(&engine, &tmp.path().join("backup-only")).await;
        drop(engine);
        let root = Path::new(&v1);
        let legacy_path = pu_core::paths::legacy_manifest_path(root);
        #[cfg(unix)]
        std::fs::remove_file(&legacy_path).unwrap();
        #[cfg(windows)]
        std::fs::remove_dir(&legacy_path).unwrap();
        std::fs::rename(pu_core::paths::manifest_path(root), legacy_path).unwrap();
        let root = Path::new(&recoverable);
        std::fs::rename(
            pu_core::paths::manifest_path(root),
            pu_core::paths::manifest_backup_path(root),
        )
        .unwrap();
        let registered = vec![v1, recoverable];
        std::fs::write(&path, serde_json::to_vec(&registered).unwrap()).unwrap();

        let engine = Engine::with_project_registry(path).unwrap();
        engine.prune_removed_projects().await;
        let report = inventory(&engine, InventoryKind::Projects).await;
        assert!(!report.complete);
        assert_eq!(report.projects.len(), registered.len());
        for root in registered {
            let project = report
                .projects
                .iter()
                .find(|entry| entry.project_root == root)
                .unwrap();
            assert!(!project.available);
            assert!(
                project
                    .error
                    .as_deref()
                    .is_some_and(|error| error.contains("migrate-worktrees"))
            );
        }
    }

    #[tokio::test]
    async fn given_live_session_in_project_without_manifest_should_keep_it() {
        let (engine, id, tmp) = crate::test_helpers::init_and_spawn().await;
        let root = tmp.path().join("project").canonical().unwrap();
        std::fs::remove_file(pu_core::paths::manifest_path(&root)).unwrap();

        let report = inventory(&engine, InventoryKind::Agents).await;
        let root = root.to_string_lossy().into_owned();
        assert_eq!(report.projects.len(), 1);
        assert_eq!(report.projects[0].project_root, root);
        assert!(report.agents.iter().any(|a| a.id == id));
        assert_eq!(engine.registered_projects(), vec![root]);
        engine.kill_all_sessions(Duration::from_millis(10)).await;
    }

    #[tokio::test]
    async fn given_removed_project_should_only_register_again_on_explicit_reopen() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("registry.json");
        let engine = Engine::with_project_registry(path.clone()).unwrap();
        let root = init(&engine, &tmp.path().join("project")).await;
        assert!(matches!(
            engine.handle_remove_project(&root, false).await,
            Response::ProjectRemoved { removed: true, .. }
        ));
        drop(engine);
        let engine = Engine::with_project_registry(path).unwrap();

        assert!(
            matches!(engine.handle_request(Request::Init { project_root: root.clone() }).await,
            Response::Error { code, .. } if code == "PROJECT_REMOVED")
        );
        assert!(engine.registered_projects().is_empty());
        assert!(matches!(
            engine
                .handle_request(Request::ReopenProject {
                    project_root: root.clone()
                })
                .await,
            Response::InitResult { created: false }
        ));
        assert_eq!(engine.registered_projects(), vec![root]);
    }

    #[tokio::test]
    async fn given_removed_project_should_leave_registry_and_keep_its_files() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("registry.json");
        let engine = Engine::with_project_registry(path.clone()).unwrap();
        let root = init(&engine, &tmp.path().join("project")).await;

        let response = engine
            .handle_request(Request::RemoveProject {
                project_root: root.clone(),
                suspend_agents: false,
            })
            .await;
        assert!(
            matches!(&response, Response::ProjectRemoved { removed: true, project_root, .. } if *project_root == root),
            "{response:?}"
        );
        assert!(pu_core::paths::manifest_path(Path::new(&root)).exists());
        assert!(
            inventory(&engine, InventoryKind::Projects)
                .await
                .projects
                .is_empty()
        );
        drop(engine);
        assert!(
            Engine::with_project_registry(path)
                .unwrap()
                .registered_projects()
                .is_empty()
        );
    }

    /// The machine a project is opened on judges its root: a client on
    /// another OS sends it as typed, and a relative one is refused here, not
    /// taken from the daemon's own folder.
    #[tokio::test]
    async fn given_relative_root_should_refuse_to_open_it() {
        let engine = Engine::new();
        let response = engine
            .handle_request(Request::ReopenProject {
                project_root: "relative/project".into(),
            })
            .await;
        assert!(
            matches!(&response, Response::Error { code, .. } if code == "INVALID_ARGUMENT"),
            "{response:?}"
        );
        assert!(engine.registered_projects().is_empty());
        assert!(!Path::new("relative").exists());
    }

    #[tokio::test]
    async fn given_unregistered_root_should_report_nothing_removed() {
        let tmp = tempfile::TempDir::new().unwrap();
        let response = Engine::new()
            .handle_request(Request::RemoveProject {
                project_root: tmp.path().join("gone").to_string_lossy().into_owned(),
                suspend_agents: false,
            })
            .await;
        assert!(
            matches!(response, Response::ProjectRemoved { removed: false, .. }),
            "{response:?}"
        );
    }

    #[tokio::test]
    async fn given_removed_project_should_not_come_back_when_used() {
        let tmp = tempfile::TempDir::new().unwrap();
        let engine = Engine::new();
        let root = init(&engine, &tmp.path().join("project")).await;
        engine
            .handle_request(Request::RemoveProject {
                project_root: root.clone(),
                suspend_agents: false,
            })
            .await;
        // Another device still watching it must not add it back.
        engine
            .handle_request(Request::Status {
                project_root: root.clone(),
                agent_id: None,
            })
            .await;
        assert!(engine.registered_projects().is_empty());

        assert!(matches!(
            engine
                .handle_request(Request::ReopenProject {
                    project_root: root.clone()
                })
                .await,
            Response::InitResult { created: false }
        ));
        assert_eq!(engine.registered_projects(), vec![root]);
    }

    #[tokio::test]
    async fn given_live_agents_should_refuse_removal_unless_asked_to_suspend_them() {
        let (engine, id, tmp) = crate::test_helpers::init_and_spawn().await;
        let root = tmp
            .path()
            .join("project")
            .canonical()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let refused = engine
            .handle_request(Request::RemoveProject {
                project_root: root.clone(),
                suspend_agents: false,
            })
            .await;
        assert!(
            matches!(&refused, Response::Error { code, .. } if code == "PROJECT_HAS_LIVE_AGENTS"),
            "{refused:?}"
        );
        assert_eq!(engine.registered_projects(), vec![root.clone()]);

        let removed = engine
            .handle_request(Request::RemoveProject {
                project_root: root.clone(),
                suspend_agents: true,
            })
            .await;
        assert!(
            matches!(&removed, Response::ProjectRemoved { removed: true, suspended, .. } if *suspended == vec![id.clone()]),
            "{removed:?}"
        );
        assert!(engine.registered_projects().is_empty());
        let agent = manifest::read_manifest(Path::new(&root)).unwrap().agents[&id].clone();
        assert!(
            agent.suspended,
            "suspended agents can be resumed once the project is added again"
        );
        engine.kill_all_sessions(Duration::from_millis(10)).await;
    }

    #[tokio::test]
    async fn given_remove_waiting_ahead_of_spawn_and_resume_should_reject_both_launches() {
        let (engine, id, tmp) = crate::test_helpers::init_and_spawn().await;
        let root = engine.registered_projects()[0].clone();
        let gate = engine.lock_project(&root).await;
        let spawn: Request = serde_json::from_value(serde_json::json!({
            "type": "spawn", "project_root": root, "agent": "terminal", "prompt": "", "root": true,
        }))
        .unwrap();
        let remove = engine.handle_remove_project(&root, true);
        let launch = engine.handle_prepared_request(spawn);
        let resume = engine.handle_resume(&root, &id, pu_core::types::LaunchedBy::Local);
        tokio::pin!(remove, launch, resume);
        // Queue removal before both launch requests, without depending on sleeps.
        let wait = std::future::poll_fn(|cx| {
            use std::future::Future;
            assert!(remove.as_mut().poll(cx).is_pending());
            assert!(launch.as_mut().poll(cx).is_pending());
            assert!(resume.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        });
        wait.await;
        drop(gate);
        let (removed, launched, resumed) = tokio::join!(remove, launch, resume);
        assert!(
            matches!(&removed, Response::ProjectRemoved { removed: true, suspended, .. }
            if suspended == std::slice::from_ref(&id)),
            "{removed:?}"
        );
        for reply in [launched, resumed] {
            assert!(
                matches!(&reply, Response::Error { code, .. } if code == "PROJECT_REMOVED"),
                "{reply:?}"
            );
        }
        assert!(engine.sessions.lock().await.is_empty());
        let manifest = manifest::read_manifest(&tmp.path().join("project")).unwrap();
        assert_eq!(manifest.agents.len(), 1);
        assert!(manifest.agents[&id].suspended);
    }

    #[tokio::test]
    async fn given_agent_in_an_unregistered_folder_should_count_as_standalone_without_partial_inventory()
     {
        let (engine, id, tmp) = crate::test_helpers::init_and_spawn().await;
        let root = tmp
            .path()
            .join("project")
            .canonical()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        engine
            .unregister_projects(vec![root.clone()], Unregister::Always)
            .await
            .unwrap();
        let report = inventory(&engine, InventoryKind::Agents).await;
        assert!(
            report.complete,
            "an unregistered folder is not a missing project"
        );
        assert!(report.projects.is_empty());
        assert_eq!(report.summary.running, 1);
        assert!(report.agents.iter().any(|a| a.id == id));
        engine.kill_all_sessions(Duration::from_millis(10)).await;
    }

    #[tokio::test]
    async fn given_loaded_registry_should_hold_project_followers_until_removed_projects_are_dropped()
     {
        let tmp = tempfile::TempDir::new().unwrap();
        let registry = tmp.path().join("registry.json");
        std::fs::write(&registry, "[]").unwrap();
        let engine = Engine::with_project_registry(registry).unwrap();
        let wait = Duration::from_millis(50);
        assert!(
            tokio::time::timeout(wait, engine.wait_for_registry_scan())
                .await
                .is_err()
        );
        engine.prune_removed_projects().await;
        assert!(
            tokio::time::timeout(wait, engine.wait_for_registry_scan())
                .await
                .is_ok()
        );
        // An in-memory engine has nothing to prune.
        assert!(
            tokio::time::timeout(wait, Engine::new().wait_for_registry_scan())
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn given_unreadable_manifest_should_preserve_bytes_and_only_stop_on_opt_in() {
        let (engine, id, tmp) = crate::test_helpers::init_and_spawn().await;
        let root = tmp.path().join("project").canonical().unwrap();
        let manifest = pu_core::paths::manifest_path(&root);
        std::fs::write(&manifest, b"corrupt").unwrap();
        let root = root.to_string_lossy().into_owned();
        assert!(matches!(engine.handle_remove_project(&root, false).await,
            Response::Error { code, .. } if code == "PROJECT_HAS_LIVE_AGENTS"));
        assert_eq!(engine.registered_projects(), vec![root.clone()]);
        assert!(engine.sessions.lock().await.contains_key(&id));

        let removed = engine.handle_remove_project(&root, true).await;
        assert!(
            matches!(&removed, Response::ProjectRemoved { removed: true, suspended, killed, .. }
            if suspended.is_empty() && killed == std::slice::from_ref(&id)),
            "{removed:?}"
        );
        assert_eq!(std::fs::read(&manifest).unwrap(), b"corrupt");
        assert!(!engine.sessions.lock().await.contains_key(&id));
    }

    #[tokio::test]
    async fn given_readable_manifest_that_cannot_be_written_should_keep_live_agents_and_registration()
     {
        let (engine, id, tmp) = crate::test_helpers::init_and_spawn().await;
        let root = tmp.path().join("project").canonical().unwrap();
        let manifest = pu_core::paths::manifest_path(&root);
        let lock = pu_core::paths::manifest_lock_path(&root);
        std::fs::remove_file(&lock).unwrap();
        std::fs::create_dir(&lock).unwrap();
        let original = std::fs::read(&manifest).unwrap();
        let root = root.to_string_lossy();
        let failed = engine.handle_remove_project(&root, true).await;
        assert!(matches!(failed, Response::Error { .. }), "{failed:?}");
        assert_eq!(engine.registered_projects(), vec![root.to_string()]);
        assert!(engine.sessions.lock().await.contains_key(&id));
        assert_eq!(std::fs::read(&manifest).unwrap(), original);
        std::fs::remove_dir(&lock).unwrap();
        assert!(matches!(
            engine.handle_remove_project(&root, true).await,
            Response::ProjectRemoved { removed: true, .. }
        ));
    }

    #[tokio::test]
    async fn given_registry_write_failure_after_suspension_should_keep_registration_and_allow_retry()
     {
        let (mut engine, id, tmp) = crate::test_helpers::init_and_spawn().await;
        let path = tmp.path().join("registry.json");
        let root = engine.registered_projects()[0].clone();
        let unrelated = init(&engine, &tmp.path().join("unrelated")).await;
        write_registry(&path, &*engine.project_registry.lock().unwrap()).unwrap();
        engine.project_registry_path = Some(path.clone());
        let blocked = path.with_extension("json.tmp");
        std::fs::create_dir(&blocked).unwrap();

        let failed = engine.handle_remove_project(&root, true).await;
        assert!(
            matches!(&failed, Response::Error { code, message, .. } if code == "IO_ERROR"
            && message.contains(&format!("suspended [{id}]"))),
            "{failed:?}"
        );
        assert!(manifest::read_manifest(Path::new(&root)).unwrap().agents[&id].suspended);
        assert!(!engine.sessions.lock().await.contains_key(&id));
        assert_eq!(
            Engine::with_project_registry(path)
                .unwrap()
                .registered_projects(),
            vec![root.clone(), unrelated.clone()]
        );
        assert_eq!(
            engine.registered_projects(),
            vec![root.clone(), unrelated.clone()]
        );

        std::fs::remove_dir(&blocked).unwrap();
        let retried = engine.handle_remove_project(&root, true).await;
        assert!(
            matches!(&retried, Response::ProjectRemoved { removed: true, suspended, killed, .. }
            if suspended.is_empty() && killed.is_empty()),
            "{retried:?}"
        );
        assert_eq!(engine.registered_projects(), vec![unrelated]);
        assert!(matches!(
            engine.handle_remove_project(&root, true).await,
            Response::ProjectRemoved { removed: false, .. }
        ));
    }

    #[tokio::test]
    async fn given_missing_manifest_should_stop_live_sessions_and_report_them_killed() {
        let (engine, id, tmp) = crate::test_helpers::init_and_spawn().await;
        let root = tmp.path().join("project").canonical().unwrap();
        std::fs::remove_file(pu_core::paths::manifest_path(&root)).unwrap();
        let response = engine
            .handle_request(Request::RemoveProject {
                project_root: root.to_string_lossy().into_owned(),
                suspend_agents: true,
            })
            .await;
        assert!(
            matches!(&response, Response::ProjectRemoved { removed: true, suspended, killed, .. }
                if suspended.is_empty() && *killed == vec![id.clone()]),
            "{response:?}"
        );
        engine.kill_all_sessions(Duration::from_millis(10)).await;
    }

    #[tokio::test]
    async fn given_a_legacy_restore_during_prune_should_not_recreate_a_removed_manifest() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("registry.json");
        let root = tmp.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let root = root.canonical().unwrap();
        let name = root.to_string_lossy().into_owned();
        std::fs::write(&path, serde_json::to_vec(&[&name]).unwrap()).unwrap();
        let engine = std::sync::Arc::new(Engine::with_project_registry(path).unwrap());
        let activity = engine.project_activity_lock(&name);
        let writer = engine.project_registry_updates.lock().await;
        engine.start_registry_prune();
        // Prune has claimed the root but is blocked before publishing removal.
        tokio::time::timeout(Duration::from_secs(2), async {
            while activity.try_lock().is_ok() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("prune must claim project activity before waiting on the writer");
        let legacy_init = engine.handle_prepared_request(Request::Init {
            project_root: name.clone(),
        });
        tokio::pin!(legacy_init);
        std::future::poll_fn(|cx| {
            use std::future::Future;
            assert!(legacy_init.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        assert!(!pu_core::paths::manifest_path(&root).exists());
        drop(writer);
        let response = legacy_init.await;
        assert!(
            matches!(&response, Response::Error { code, .. } if code == "PROJECT_REMOVED"),
            "{response:?}"
        );
        assert!(!pu_core::paths::manifest_path(&root).exists());
        assert!(engine.registered_projects().is_empty());

        // A valid manifest appearing after the caller's first check still
        // cannot bypass the writer's tombstone check.
        std::fs::create_dir(pu_core::paths::pu_dir(&root)).unwrap();
        manifest::write_manifest(&root, &Manifest::new(name.clone())).unwrap();
        assert!(matches!(engine.register_project(&name, false).await,
            Err(Response::Error { code, .. }) if code == "PROJECT_REMOVED"));
        assert!(engine.registered_projects().is_empty());
    }

    #[tokio::test]
    async fn given_failed_startup_prune_should_guard_legacy_init_until_durable_recovery() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("registry.json");
        let root = temp.path().join("legacy-removed");
        std::fs::create_dir(&root).unwrap();
        let root = root.canonical().unwrap();
        let name = root.to_string_lossy().into_owned();
        let unrelated = init(&Engine::new(), &temp.path().join("keep")).await;
        let original = serde_json::to_vec(&[&name, &unrelated]).unwrap();
        std::fs::write(&path, &original).unwrap();
        let blocked = path.with_extension("json.tmp");
        std::fs::create_dir(&blocked).unwrap();

        let engine = std::sync::Arc::new(Engine::with_project_registry(path.clone()).unwrap());
        let writer = engine.project_registry_updates.lock().await;
        let activity = engine.project_activity_lock(&name);
        engine.start_registry_prune();
        tokio::time::timeout(Duration::from_secs(2), async {
            while activity.try_lock().is_ok() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let init_request = Request::Init {
            project_root: name.clone(),
        };
        {
            let queued = engine.handle_prepared_request(init_request.clone());
            tokio::pin!(queued);
            std::future::poll_fn(|cx| {
                use std::future::Future;
                assert!(queued.as_mut().poll(cx).is_pending());
                std::task::Poll::Ready(())
            })
            .await;
            drop(writer);
            let reply = queued.await;
            assert!(
                matches!(&reply, Response::Error { code, message, .. } if code == "PROJECT_REMOVAL_PENDING"
                && message.contains("remains registered")),
                "{reply:?}"
            );
        }
        assert_eq!(
            engine.registered_projects(),
            vec![name.clone(), unrelated.clone()]
        );
        assert_eq!(std::fs::read(&path).unwrap(), original);
        let manifest = pu_core::paths::manifest_path(&root);
        assert!(!manifest.exists());
        assert!(matches!(
            engine.handle_request(Request::ReopenProject { project_root: name.clone() }).await,
            Response::Error { code, .. } if code == "PROJECT_REMOVAL_PENDING"
        ));
        assert!(!manifest.exists());

        std::fs::remove_dir(&blocked).unwrap();
        // A successful unrelated registry update must carry the guard through
        // the format change, even if nobody has retried this root yet.
        engine
            .reorder_projects(vec![unrelated.clone()])
            .await
            .unwrap();
        let persisted: ProjectRegistry =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(persisted.registered, vec![unrelated.clone(), name.clone()]);
        assert_eq!(persisted.legacy_pending, vec![name.clone()]);
        drop(engine);

        let restarted = std::sync::Arc::new(Engine::with_project_registry(path.clone()).unwrap());
        restarted.start_registry_prune();
        assert!(matches!(restarted.handle_request(init_request).await,
            Response::Error { code, .. } if code == "PROJECT_REMOVED"));
        assert!(!manifest.exists());
        assert_eq!(restarted.registered_projects(), vec![unrelated]);
        let persisted: ProjectRegistry =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(persisted.removed, vec![name]);
        assert!(persisted.legacy_pending.is_empty());
    }

    #[tokio::test]
    async fn given_missing_manifest_on_explicit_reopen_should_keep_the_saved_config_bytes() {
        let temp = tempfile::TempDir::new().unwrap();
        let engine = Engine::new();
        let root = init(&engine, &temp.path().join("project")).await;
        let path = Path::new(&root);
        let config = pu_core::paths::config_path(path);
        let original = b"# project-specific settings\r\ndefaultAgent: terminal\r\n";
        std::fs::write(&config, original).unwrap();
        std::fs::remove_file(pu_core::paths::manifest_path(path)).unwrap();
        assert!(matches!(
            engine.handle_remove_project(&root, false).await,
            Response::ProjectRemoved { removed: true, .. }
        ));
        assert!(matches!(
            engine
                .handle_request(Request::ReopenProject {
                    project_root: root.clone()
                })
                .await,
            Response::InitResult { created: true }
        ));
        assert_eq!(std::fs::read(config).unwrap(), original);
        assert_eq!(engine.registered_projects(), vec![root]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_manifest_that_cannot_be_checked_should_keep_the_project_on_prune() {
        use std::os::unix::fs::PermissionsExt;
        // Permissions do not stop root, so the stat would succeed and prove nothing.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let tmp = tempfile::TempDir::new().unwrap();
        let engine = Engine::with_project_registry(tmp.path().join("registry.json")).unwrap();
        let root = init(&engine, &tmp.path().join("project")).await;
        let pu = pu_core::paths::pu_dir(Path::new(&root));
        // An unreadable `.pu/` is not a removed project, whatever the manifest stat says.
        std::fs::set_permissions(&pu, std::fs::Permissions::from_mode(0o000)).unwrap();
        engine.prune_removed_projects().await;
        std::fs::set_permissions(&pu, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(engine.registered_projects(), vec![root]);
    }
}
