use pu_core::error::PuError;
use pu_core::manifest;
use pu_core::protocol::{AgentStatusReport, Response, WorkspaceAnswer, WorkspaceCommand};
use pu_core::types::{AgentEntry, AgentLocation, AgentStatus, WorktreeEntry};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::Engine;

/// How long a workspace command waits for an app's answer.
const WORKSPACE_ANSWER_TIMEOUT: Duration = Duration::from_secs(5);

/// Commands queued for one app before further ones are refused as busy.
const WORKSPACE_QUEUE: usize = 64;

fn no_app() -> Response {
    Response::Error {
        code: "NO_APP".into(),
        message: "No PurePoint app has this project open, so there is no workspace to change. \
                  Ask the person to open the project in PurePoint."
            .into(),
        detail: None,
    }
}

/// A workspace command on its way to an app.
#[derive(Debug, Clone)]
pub struct WorkspaceRequest {
    pub request_id: String,
    pub caller: Option<String>,
    pub workspace: Option<String>,
    pub command: WorkspaceCommand,
}

impl Engine {
    // --- Workspace ---

    pub(super) async fn handle_subscribe_workspace(&self, _project_root: &str) -> Response {
        // The IPC server registers the stream's receiver before writing this ack.
        Response::WorkspaceSubscribed
    }

    /// Hand `command` to one app showing `project_root` and wait for its answer. With several
    /// apps subscribed (a Mac and an iPad, say), the one subscribed longest gets it, so the
    /// layout changes once and the ids in the answer are the ones on disk.
    pub(super) async fn handle_workspace(
        &self,
        project_root: &str,
        caller: Option<String>,
        workspace: Option<String>,
        command: WorkspaceCommand,
    ) -> Response {
        let seq = self.workspace_seq.fetch_add(1, Ordering::Relaxed);
        let request_id = format!("w{seq}");
        let (answer_tx, answer_rx) = tokio::sync::oneshot::channel();
        self.workspace_waiters
            .lock()
            .unwrap()
            .insert(request_id.clone(), answer_tx);
        let request = WorkspaceRequest {
            request_id: request_id.clone(),
            caller,
            workspace,
            command,
        };
        let answer = match self.deliver_workspace(project_root, request).await {
            Ok(()) => tokio::time::timeout(WORKSPACE_ANSWER_TIMEOUT, answer_rx)
                .await
                .ok()
                .and_then(Result::ok),
            Err(error) => {
                self.workspace_waiters.lock().unwrap().remove(&request_id);
                return error;
            }
        };
        self.workspace_waiters.lock().unwrap().remove(&request_id);
        match answer {
            Some(answer) => Response::WorkspaceResult { answer },
            None => Response::Error {
                code: "NO_ANSWER".into(),
                message: format!(
                    "The PurePoint app did not answer within {}s; the workspace may or may not \
                     have changed. Look at it before you try again.",
                    WORKSPACE_ANSWER_TIMEOUT.as_secs()
                ),
                detail: None,
            },
        }
    }

    /// Queue `request` on the longest-subscribed live app, forgetting apps that have gone.
    async fn deliver_workspace(
        &self,
        project_root: &str,
        mut request: WorkspaceRequest,
    ) -> Result<(), Response> {
        use tokio::sync::mpsc::error::TrySendError;
        let mut channels = self.workspace_channels.lock().await;
        let Some(apps) = channels.get_mut(project_root) else {
            return Err(no_app());
        };
        while let Some(app) = apps.first() {
            match app.try_send(request) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Full(_)) => {
                    return Err(Response::Error {
                        code: "APP_BUSY".into(),
                        message: "The PurePoint app has too many workspace commands waiting; \
                                  try again in a moment."
                            .into(),
                        detail: None,
                    });
                }
                Err(TrySendError::Closed(back)) => {
                    apps.remove(0);
                    request = back;
                }
            }
        }
        channels.remove(project_root);
        Err(no_app())
    }

    /// Hand a command an app left unread (its stream ended) to the next app, or fail it now.
    pub(crate) async fn redeliver_workspace(&self, project_root: &str, request: WorkspaceRequest) {
        let request_id = request.request_id.clone();
        if let Err(Response::Error {
            code,
            message,
            detail: _,
        }) = self.deliver_workspace(project_root, request).await
        {
            tracing::debug!(%request_id, %code, %message, "workspace command left unanswered");
            self.workspace_waiters.lock().unwrap().remove(&request_id);
        }
    }

    /// An app's answer to request `request_id`; answers to finished requests are dropped.
    pub(crate) fn answer_workspace(&self, request_id: &str, answer: WorkspaceAnswer) {
        if let Some(tx) = self.workspace_waiters.lock().unwrap().remove(request_id) {
            let _ = tx.send(answer);
        }
    }

    /// Register an app's workspace stream for a project (used by the IPC server).
    pub async fn subscribe_workspace(
        &self,
        project_root: &str,
    ) -> tokio::sync::mpsc::Receiver<WorkspaceRequest> {
        let (tx, rx) = tokio::sync::mpsc::channel(WORKSPACE_QUEUE);
        self.workspace_channels
            .lock()
            .await
            .entry(project_root.to_string())
            .or_default()
            .push(tx);
        rx
    }

    // --- Project Registry Push ---

    /// Receiver signalled on every registry change (used by the IPC server).
    pub fn subscribe_projects(&self) -> tokio::sync::broadcast::Receiver<()> {
        self.projects_changed.subscribe()
    }

    // --- Status Push ---

    pub(super) async fn handle_subscribe_status(&self, project_root: &str) -> Response {
        self.ensure_status_channel(project_root).await;
        Response::StatusSubscribed
    }

    async fn ensure_status_channel(&self, project_root: &str) {
        let mut channels = self.status_channels.lock().await;
        channels
            .entry(project_root.to_string())
            .or_insert_with(|| tokio::sync::broadcast::channel(64).0);
    }

    /// A receiver signalled on every state change of a project (the status
    /// feed builds what subscribers are sent from these).
    pub(super) async fn status_change_receiver(
        &self,
        project_root: &str,
    ) -> tokio::sync::broadcast::Receiver<()> {
        let mut channels = self.status_channels.lock().await;
        let tx = channels
            .entry(project_root.to_string())
            .or_insert_with(|| tokio::sync::broadcast::channel(64).0);
        tx.subscribe()
    }

    /// Notify all status subscribers that state has changed.
    pub(super) async fn notify_status_change(&self, project_root: &str) {
        let channels = self.status_channels.lock().await;
        if let Some(tx) = channels.get(project_root) {
            let _ = tx.send(());
        }
    }

    /// Push a status update for an agent's natural exit, record it, then push
    /// again.
    ///
    /// The first push goes out as soon as the exit is seen: the session handle
    /// already reports the exit, so clients learn of it without waiting on the
    /// manifest's fsync, which a busy disk can stretch past 100ms. The second
    /// follows the manifest write: once the session handle is reaped, status
    /// falls back to the manifest, and an entry left at `Running` would make
    /// clients treat the agent as alive and reattach.
    ///
    /// Exits of processes killed by daemon shutdown are not recorded (see
    /// `kill_all_sessions`).
    ///
    /// Only the entry for this exact process lifetime is touched (same agent id
    /// and pid). Kill removes the entry and suspend clears the pid, so an
    /// intentional stop or a resumed process with a new pid is never overwritten.
    pub(super) fn watch_natural_exit(
        &self,
        project_root: &str,
        agent_id: &str,
        pid: u32,
        mut exit_rx: tokio::sync::watch::Receiver<Option<i32>>,
    ) {
        let status_channels = self.status_channels.clone();
        let status_feeds = self.status_feeds.clone();
        let shutdown_killed = self.shutdown_killed.clone();
        let project_root = project_root.to_string();
        let agent_id = agent_id.to_string();
        tokio::spawn(async move {
            // A dropped sender also means the process is gone.
            while exit_rx.borrow_and_update().is_none() {
                if exit_rx.changed().await.is_err() {
                    break;
                }
            }
            // The daemon killed it on the way down: leave the entry Running so
            // the next daemon's init marks it suspended and it resumes.
            if shutdown_killed
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&pid)
            {
                return;
            }
            let exit_code = *exit_rx.borrow();
            let notify = async || {
                if let Some(tx) = status_channels.lock().await.get(&project_root) {
                    let _ = tx.send(());
                }
            };
            notify().await;
            // Clients must not see a dead agent as running for a coalescing window.
            super::status_feed::hurry(&status_feeds, &project_root);

            let pr = project_root.clone();
            tokio::task::spawn_blocking(move || {
                Self::record_natural_exit(Path::new(&pr), &agent_id, pid, exit_code)
            })
            .await
            .ok();

            notify().await;
        });
    }

    /// Record the exit of `agent_id`'s process if it has already ended: called
    /// once a spawn or resume has published the agent. A command that ends in
    /// milliseconds ends before then, and [`Self::watch_natural_exit`] found
    /// no entry to record it in; the next project open would retire it as
    /// broken, with no exit code. Recording twice changes nothing: only the
    /// running entry of that process lifetime is touched.
    pub(super) async fn record_exit_if_ended(&self, project_root: &str, agent_id: &str) {
        let ended = self
            .sessions
            .lock()
            .await
            .get(agent_id)
            .and_then(|h| h.exit_rx.borrow().map(|code| (h.pid, code)));
        let Some((pid, code)) = ended else { return };
        if self
            .shutdown_killed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&pid)
        {
            return;
        }
        let root = project_root.to_owned();
        let agent_id = agent_id.to_owned();
        tokio::task::spawn_blocking(move || {
            Self::record_natural_exit(Path::new(&root), &agent_id, pid, Some(code))
        })
        .await
        .ok();
    }

    fn record_natural_exit(project_root: &Path, agent_id: &str, pid: u32, exit_code: Option<i32>) {
        let is_this_lifetime = |a: &AgentEntry| {
            a.pid == Some(pid) && !a.suspended && matches!(a.status, AgentStatus::Running)
        };
        let Ok(m) = manifest::read_manifest(project_root) else {
            return;
        };
        let current = match m.find_agent(agent_id) {
            Some(AgentLocation::Root(a)) | Some(AgentLocation::Worktree { agent: a, .. }) => a,
            None => return,
        };
        if !is_this_lifetime(current) {
            return;
        }
        manifest::update_manifest(project_root, |mut m| {
            if let Some(agent) = m.find_agent_mut(agent_id)
                && is_this_lifetime(agent)
            {
                // Same status the live view reports for an exited process.
                agent.status = AgentStatus::Broken;
                agent.exit_code = exit_code;
                agent.completed_at = Some(chrono::Utc::now());
            }
            m
        })
        .ok();
    }

    /// Compute a full status report for a project (used by status push and handle_status).
    pub async fn compute_full_status(
        &self,
        project_root: &str,
    ) -> Result<(Vec<WorktreeEntry>, Vec<AgentStatusReport>), PuError> {
        let _perf = crate::perf::span("status_compute");
        let m = self.read_manifest_async(project_root).await?;
        let sessions = self.sessions.lock().await;
        let mut agents: Vec<AgentStatusReport> = m
            .agents
            .values()
            .map(|a| self.build_agent_status_report(a, &sessions, None))
            .collect();
        agents.sort_by_key(|a| a.started_at);
        let worktrees: Vec<WorktreeEntry> = m
            .worktrees
            .into_values()
            .map(|mut wt| {
                for agent in wt.agents.values_mut() {
                    let (status, exit_code, _idle) =
                        self.live_agent_status_sync(&agent.id, agent, &sessions);
                    agent.status = status;
                    agent.exit_code = exit_code;
                    agent.signal = self.signal_snapshot(&agent.id, Some(&wt.id));
                    agent.report_triggers();
                }
                wt
            })
            .collect();
        Ok((worktrees, agents))
    }
}

#[cfg(test)]
mod natural_exit_tests {
    use super::*;
    use crate::pty_manager::{AgentHandle, SpawnConfig};
    use pu_core::types::Manifest;
    use tempfile::TempDir;

    fn agent(id: &str, pid: Option<u32>, suspended: bool) -> AgentEntry {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "name": id,
            "agentType": "claude",
            "status": "running",
            "startedAt": "2026-01-01T00:00:00Z",
            "pid": pid,
            "suspended": suspended,
        }))
        .unwrap()
    }

    fn project_with(entry: AgentEntry) -> TempDir {
        let tmp = TempDir::new().unwrap();
        let manifest_path = pu_core::paths::manifest_path(tmp.path());
        std::fs::create_dir_all(manifest_path.parent().unwrap()).unwrap();
        let mut m = Manifest::new(tmp.path().to_string_lossy().into_owned());
        m.agents.insert(entry.id.clone(), entry);
        manifest::write_manifest(tmp.path(), &m).unwrap();
        tmp
    }

    fn read(tmp: &TempDir, id: &str) -> AgentEntry {
        manifest::read_manifest(tmp.path()).unwrap().agents[id].clone()
    }

    #[test]
    fn given_natural_exit_should_persist_broken_with_exit_code() {
        let tmp = project_with(agent("ag-1", Some(42), false));

        Engine::record_natural_exit(tmp.path(), "ag-1", 42, Some(0));

        let a = read(&tmp, "ag-1");
        assert_eq!(a.status, AgentStatus::Broken);
        assert_eq!(a.exit_code, Some(0));
        assert!(a.completed_at.is_some());
    }

    #[test]
    fn given_resumed_process_with_new_pid_should_not_touch_entry() {
        let tmp = project_with(agent("ag-1", Some(99), false));

        Engine::record_natural_exit(tmp.path(), "ag-1", 42, Some(0));

        let a = read(&tmp, "ag-1");
        assert_eq!(a.status, AgentStatus::Running);
        assert_eq!(a.exit_code, None);
    }

    #[test]
    fn given_suspended_agent_should_not_touch_entry() {
        let tmp = project_with(agent("ag-1", None, true));

        Engine::record_natural_exit(tmp.path(), "ag-1", 42, Some(0));

        let a = read(&tmp, "ag-1");
        assert_eq!(a.status, AgentStatus::Running);
        assert!(a.suspended);
    }

    #[test]
    fn given_killed_agent_removed_from_manifest_should_not_recreate_it() {
        let tmp = project_with(agent("ag-1", Some(42), false));
        manifest::update_manifest(tmp.path(), |mut m| {
            m.agents.shift_remove("ag-1");
            m
        })
        .unwrap();

        Engine::record_natural_exit(tmp.path(), "ag-1", 42, Some(0));

        assert!(
            manifest::read_manifest(tmp.path())
                .unwrap()
                .find_agent("ag-1")
                .is_none()
        );
    }

    async fn spawn_process(engine: &Engine, command: &str, args: &[&str]) -> AgentHandle {
        engine
            .pty_host
            .spawn(SpawnConfig {
                command: command.into(),
                args: args.iter().map(|a| a.to_string()).collect(),
                #[cfg(unix)]
                cwd: "/tmp".into(),
                #[cfg(windows)]
                cwd: std::env::temp_dir().display().to_string(),
                env: vec![],
                env_remove: vec![],
                cols: 80,
                rows: 24,
                cgroup_procs: None,
                disclaim: false,
                low_priority: false,
            })
            .await
            .unwrap()
    }

    /// Poll the manifest until `id` reaches `want`, failing after 5s.
    async fn wait_for_status(tmp: &TempDir, id: &str, want: AgentStatus) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while read(tmp, id).status != want {
            assert!(
                tokio::time::Instant::now() < deadline,
                "{id} never reached {want:?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    async fn wait_for_exit(mut rx: tokio::sync::watch::Receiver<Option<i32>>) {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while rx.borrow_and_update().is_none() {
                if rx.changed().await.is_err() {
                    break;
                }
            }
        })
        .await
        .unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_agent_killed_by_shutdown_should_leave_agent_resumable() {
        let engine = Engine::new();
        // Ready output proves the child has exec'd in its own process group.
        // Ignoring TERM forces shutdown through SIGKILL escalation.
        let handle = spawn_process(
            &engine,
            "/bin/sh",
            &["-c", "trap '' TERM; printf ready; exec /bin/sleep 30"],
        )
        .await;
        let mut output = handle.output_buffer.subscribe();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while handle.output_buffer.current_offset() < b"ready".len() {
                output.changed().await.unwrap();
            }
        })
        .await
        .expect("child must establish its process group and TERM handler");
        assert_eq!(handle.output_buffer.read_tail(5), b"ready");
        let pid = handle.pid;
        let exit_rx = handle.exit_rx.clone();
        let tmp = project_with(agent("ag-1", Some(pid), false));
        // A control agent outside shutdown: once its exit is recorded, the
        // watchers have run, so ag-1 staying Running is not just a slow watcher.
        let control = project_with(agent("ag-2", Some(42), false));
        let (control_tx, control_rx) = tokio::sync::watch::channel(None);
        engine.watch_natural_exit(&tmp.path().to_string_lossy(), "ag-1", pid, exit_rx.clone());
        engine.watch_natural_exit(&control.path().to_string_lossy(), "ag-2", 42, control_rx);
        engine.sessions.lock().await.insert("ag-1".into(), handle);

        engine.kill_all_sessions(std::time::Duration::ZERO).await;
        // SIGKILL is asynchronous; shutdown need not have published waitpid yet.
        wait_for_exit(exit_rx.clone()).await;
        assert!(
            exit_rx.borrow().is_some(),
            "shutdown should have stopped ag-1"
        );
        assert_eq!(*exit_rx.borrow(), Some(128 + libc::SIGKILL));
        control_tx.send(Some(0)).unwrap();
        wait_for_status(&control, "ag-2", AgentStatus::Broken).await;

        let a = read(&tmp, "ag-1");
        assert_eq!(a.status, AgentStatus::Running);
        assert_eq!(a.exit_code, None);
    }

    #[tokio::test]
    async fn given_agent_exited_before_shutdown_with_watcher_pending_should_record_broken() {
        let engine = Engine::new();
        #[cfg(unix)]
        let handle = spawn_process(&engine, "/usr/bin/true", &[]).await;
        #[cfg(windows)]
        let handle = spawn_process(&engine, "cmd", &["/d", "/c", "exit 0"]).await;
        let pid = handle.pid;
        let exit_rx = handle.exit_rx.clone();
        let tmp = project_with(agent("ag-1", Some(pid), false));
        wait_for_exit(handle.exit_rx.clone()).await;
        engine.sessions.lock().await.insert("ag-1".into(), handle);

        engine
            .kill_all_sessions(std::time::Duration::from_secs(2))
            .await;
        // The watcher only gets to run after teardown began.
        engine.watch_natural_exit(&tmp.path().to_string_lossy(), "ag-1", pid, exit_rx);

        wait_for_status(&tmp, "ag-1", AgentStatus::Broken).await;
    }

    #[tokio::test]
    async fn given_natural_exit_should_tell_status_subscribers_before_the_manifest_write_lands() {
        let tmp = project_with(agent("ag-1", Some(42), false));
        let engine = Engine::new();
        let root = tmp.path().to_string_lossy().into_owned();
        let mut changes = engine.status_change_receiver(&root).await;
        // A slow disk: the exit's manifest write cannot finish yet.
        let lock = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(pu_core::paths::manifest_lock_path(tmp.path()))
            .unwrap();
        fs4::FileExt::lock(&lock).unwrap();
        let (tx, rx) = tokio::sync::watch::channel(None);
        engine.watch_natural_exit(&root, "ag-1", 42, rx);

        tx.send(Some(0)).unwrap();

        tokio::time::timeout(std::time::Duration::from_secs(2), changes.recv())
            .await
            .expect("subscribers told of the exit without waiting for the write")
            .unwrap();
        assert_eq!(read(&tmp, "ag-1").status, AgentStatus::Running);
        fs4::FileExt::unlock(&lock).unwrap();
        wait_for_status(&tmp, "ag-1", AgentStatus::Broken).await;
    }

    #[tokio::test]
    async fn given_exit_outside_shutdown_should_record_broken() {
        let tmp = project_with(agent("ag-1", Some(42), false));
        let engine = Engine::new();
        let (tx, rx) = tokio::sync::watch::channel(None);
        engine.watch_natural_exit(&tmp.path().to_string_lossy(), "ag-1", 42, rx);

        tx.send(Some(0)).unwrap();

        wait_for_status(&tmp, "ag-1", AgentStatus::Broken).await;
    }
}
