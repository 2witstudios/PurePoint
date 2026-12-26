use std::collections::HashMap;

#[derive(Default)]
pub(super) struct SizeState {
    next: u64,
    owner: Option<u64>,
    claims: HashMap<u64, SizeClaim>,
    tx: Option<tokio::sync::broadcast::Sender<PtySize>>,
    current: PtySize,
}

pub(crate) type PtySize = (u16, u16, Option<String>);

pub(crate) struct AttachmentCursor {
    pub offset: usize,
    pub size: PtySize,
    pub snapshot: bool,
    pub identified: bool,
    /// Sizes reported and not yet passed on, and whether some were missed.
    pub sizes: Vec<PtySize>,
    pub lagged: bool,
}

/// What was to be read takes this many bytes, more than the caller has room
/// for. Nothing was read, and nothing is lost: ask again with room for it.
#[derive(Debug)]
pub(crate) struct NeedsRoom(pub usize);

/// How much of a terminal the caller has room for.
#[derive(Clone, Copy)]
pub(crate) struct OutputRoom {
    pub bytes: usize,
    /// There is no more to be had: leave out a screen's oldest history.
    pub all: bool,
}

impl From<usize> for OutputRoom {
    fn from(bytes: usize) -> Self {
        Self { bytes, all: false }
    }
}

/// The screen as [`OutputBuffer::attach_snapshot`] draws it, if `room` holds
/// it. It is drawn to find that out, and dropped at once when it doesn't fit.
fn screen_within(buffer: &OutputBuffer, room: OutputRoom) -> Result<(Vec<u8>, usize), NeedsRoom> {
    let most = if room.all { room.bytes } else { usize::MAX };
    let (data, offset) = buffer.attach_snapshot_within(most);
    if data.len() > room.bytes {
        // The terminal goes on meanwhile: a little more than it takes now.
        return Err(NeedsRoom(data.len() + data.len() / 4 + 4096));
    }
    Ok((data, offset))
}

pub(crate) struct AttachmentUpdate {
    pub data: Vec<u8>,
    pub sizes: Vec<PtySize>,
    pub resync: bool,
}

impl SizeState {
    fn publish(&mut self, next: PtySize) {
        if self.current != next {
            self.current = next.clone();
            let _ = self.tx.as_ref().unwrap().send(next);
        }
    }
}

struct SizeClaim {
    client_id: Option<String>,
    desired: Option<(u16, u16)>,
    claimed_at: u64,
}

use std::sync::Arc;

use pu_core::paths;
use pu_core::protocol::Response;

use crate::delivery::{DeliveryError, DeliveryOptions, OtherInput, deliver_prompt_watching};
use crate::output_buffer::OutputBuffer;
use crate::pty_manager::Pty;

use super::Engine;

impl Engine {
    /// Put a recording [`crate::test_helpers::Tap`] in front of the agent's
    /// terminal, so a test checks what was typed rather than what was drawn.
    #[cfg(test)]
    pub(crate) async fn tap_pty_for_test(
        &self,
        agent_id: &str,
        tap: impl FnOnce(crate::pty_manager::Pty) -> crate::test_helpers::Tap,
    ) -> std::sync::Arc<crate::test_helpers::Tap> {
        let mut sessions = self.sessions.lock().await;
        let handle = sessions.get_mut(agent_id).expect("a live session");
        let tap = std::sync::Arc::new(tap(handle.pty()));
        handle.set_pty(tap.clone());
        tap
    }

    pub(crate) async fn register_attachment(
        &self,
        agent_id: &str,
        client_id: Option<String>,
    ) -> (u64, tokio::sync::broadcast::Receiver<PtySize>) {
        let mut sizes = self.sizes.lock().await;
        let state = sizes.entry(agent_id.to_string()).or_default();
        state.next += 1;
        let id = state.next;
        state.claims.insert(
            id,
            SizeClaim {
                client_id,
                desired: None,
                claimed_at: 0,
            },
        );
        if state.tx.is_none() {
            let (rows, cols) = self
                .sessions
                .lock()
                .await
                .get(agent_id)
                .map(|h| h.output_buffer.terminal_size())
                .unwrap_or((40, 120));
            state.current = (cols, rows, None);
            state.tx = Some(tokio::sync::broadcast::channel(128).0);
        }
        (id, state.tx.as_ref().unwrap().subscribe())
    }

    /// The start of an attachment, read under one lock with the size it was
    /// drawn at. With `snapshot` it is the screen, which `room` must hold;
    /// otherwise nothing yet, and the cursor stands at the oldest output held.
    pub(crate) async fn attachment_replay(
        &self,
        agent_id: &str,
        buffer: &OutputBuffer,
        snapshot: bool,
        size_rx: &mut tokio::sync::broadcast::Receiver<PtySize>,
        room: impl Into<OutputRoom>,
    ) -> Result<(Vec<u8>, usize, PtySize), NeedsRoom> {
        let sizes = self.sizes.lock().await;
        let (data, offset) = if snapshot {
            screen_within(buffer, room.into())?
        } else {
            (Vec::new(), buffer.held().0)
        };
        // The snapshot includes all size changes up to this capture.
        while let Ok(_) | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) =
            size_rx.try_recv()
        {}
        let size = sizes.get(agent_id).unwrap().current.clone();
        Ok((data, offset, size))
    }

    /// Capture output and geometry under the same lock used by applied resizes.
    /// A geometry change replaces unread old-size bytes with a fresh snapshot.
    /// Reads at most `room` bytes: the cursor says how far it got.
    pub(crate) async fn attachment_update(
        &self,
        agent_id: &str,
        buffer: &OutputBuffer,
        cursor: &mut AttachmentCursor,
        size_rx: &mut tokio::sync::broadcast::Receiver<PtySize>,
        first: Option<Result<PtySize, tokio::sync::broadcast::error::RecvError>>,
        room: impl Into<OutputRoom>,
    ) -> Result<AttachmentUpdate, NeedsRoom> {
        let room = room.into();
        let states = self.sizes.lock().await;
        let AttachmentCursor { sizes, lagged, .. } = cursor;
        match first {
            Some(Ok(size)) => sizes.push(size),
            Some(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => *lagged = true,
            _ => (),
        }
        loop {
            match size_rx.try_recv() {
                Ok(size) => sizes.push(size),
                Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => *lagged = true,
                _ => break,
            }
        }
        let current = &states.get(agent_id).unwrap().current;
        if *lagged && sizes.last() != Some(current) {
            sizes.push(current.clone());
        }
        let geometry_changed = cursor.identified
            && cursor
                .sizes
                .iter()
                .any(|size| size.0 != cursor.size.0 || size.1 != cursor.size.1);
        let mut reset = geometry_changed || (cursor.identified && cursor.lagged);
        let mut read = (Vec::new(), cursor.offset);
        if !reset {
            let (data, offset, gap) = buffer.read_some(cursor.offset, room.bytes);
            reset = cursor.snapshot && gap;
            read = (data, offset);
        }
        if reset {
            drop(read);
            read = screen_within(buffer, room)?;
        }
        let (data, offset) = read;
        let mut sizes = std::mem::take(&mut cursor.sizes);
        cursor.lagged = false;
        cursor.offset = offset;
        cursor.size = current.clone();
        if !cursor.identified {
            sizes.clear();
        }
        Ok(AttachmentUpdate {
            data,
            sizes,
            resync: cursor.snapshot && reset,
        })
    }

    #[cfg(all(test, unix))]
    pub(crate) async fn attachment_size(&self, agent_id: &str) -> PtySize {
        self.sizes
            .lock()
            .await
            .get(agent_id)
            .unwrap()
            .current
            .clone()
    }

    pub(crate) async fn attachment_resize(
        &self,
        agent_id: &str,
        id: u64,
        cols: u16,
        rows: u16,
        explicit: bool,
    ) {
        let mut sizes = self.sizes.lock().await;
        let Some(state) = sizes.get_mut(agent_id) else {
            return;
        };
        let Some(claim) = state.claims.get_mut(&id) else {
            return;
        };
        let dims = (cols.max(1), rows.max(1));
        claim.desired = Some(dims);
        let claiming = explicit || claim.client_id.is_none();
        if !claiming && state.owner != Some(id) {
            return;
        }
        if !matches!(
            self.handle_resize(agent_id, dims.0, dims.1).await,
            Response::Ok
        ) {
            return;
        }
        if claiming {
            state.next += 1;
            state.claims.get_mut(&id).unwrap().claimed_at = state.next;
            state.owner = Some(id);
        }
        let owner = state.claims[&id].client_id.clone();
        state.publish((dims.0, dims.1, owner));
    }

    pub(crate) async fn unregister_attachment(&self, agent_id: &str, id: u64) {
        let mut sizes = self.sizes.lock().await;
        let Some(state) = sizes.get_mut(agent_id) else {
            return;
        };
        state.claims.remove(&id);
        if state.claims.is_empty() {
            sizes.remove(agent_id);
            return;
        }
        if state.owner != Some(id) {
            return;
        }
        let next = state
            .claims
            .iter()
            .filter(|(_, c)| c.desired.is_some() && c.claimed_at > 0)
            .max_by_key(|(_, c)| c.claimed_at)
            .map(|(id, c)| (*id, c.client_id.clone(), c.desired.unwrap()));
        state.owner = None;
        if let Some((next_id, owner, (cols, rows))) = next
            && matches!(self.handle_resize(agent_id, cols, rows).await, Response::Ok)
        {
            state.owner = Some(next_id);
            state.publish((cols, rows, owner));
        }
        if state.owner.is_none() {
            state.publish((state.current.0, state.current.1, None));
        }
    }

    pub(super) async fn handle_logs(
        &self,
        agent_id: &str,
        tail: usize,
        parts: &crate::parts::Parts,
    ) -> Response {
        let buf = {
            let sessions = self.sessions.lock().await;
            match sessions.get(agent_id) {
                Some(handle) => handle.output_buffer.clone(),
                None => return Self::agent_not_found(agent_id),
            }
        };
        // The bytes, the text, and its line with what JSON escapes; more of
        // these is set aside once they are counted.
        let bytes = tail.min(buf.len());
        let logs = || async {
            let data = buf.read_tail(bytes);
            let text = String::from_utf8_lossy(&data);
            if let std::borrow::Cow::Owned(_) = &text {
                tracing::warn!(
                    agent_id,
                    "logs output contained non-UTF-8 bytes (lossy conversion applied)"
                );
            }
            Response::LogsResult {
                agent_id: agent_id.to_string(),
                data: text.into_owned(),
            }
        };
        let logs = parts.sized(bytes.saturating_mul(4), logs).await;
        logs.unwrap_or_else(|too_large| {
            too_large.tell(
                "this much of the terminal's output",
                "ask for a shorter tail",
            )
        })
    }

    pub(super) async fn handle_attach(&self, agent_id: &str) -> Response {
        let sessions = self.sessions.lock().await;
        match sessions.get(agent_id) {
            Some(handle) => Response::AttachReady {
                buffered_bytes: handle.output_buffer.len(),
            },
            None if self.chat(agent_id).await.is_ok() => super::chat::not_a_terminal(agent_id),
            None => Self::agent_not_found(agent_id),
        }
    }

    pub(super) async fn handle_input(&self, agent_id: &str, data: &[u8], submit: bool) -> Response {
        // A chat agent takes submitted text as a message; it has no keys to press.
        if !self.sessions.lock().await.contains_key(agent_id)
            && let Ok(session) = self.chat(agent_id).await
        {
            if !submit {
                return super::chat::not_a_terminal(agent_id);
            }
            let text = String::from_utf8_lossy(data);
            return match self
                .handle_conversation_send(&session.agent_id, &text)
                .await
            {
                Response::ConversationSent { .. } => Response::Ok,
                other => other,
            };
        }
        if submit {
            let text = String::from_utf8_lossy(data);
            return match self.deliver_text(agent_id, &text).await {
                Ok(true) => Response::Ok,
                Ok(false) => Self::agent_not_found(agent_id),
                Err(DeliveryError::Io(e)) => Response::Error {
                    code: "IO_ERROR".into(),
                    message: format!("write failed: {e}"),
                    detail: None,
                },
                // Distinct from DELIVERY_FAILED: the text most likely reached the
                // agent, so callers must not treat it as safe to resend.
                Err(e @ DeliveryError::Unconfirmed) => Response::Error {
                    code: "DELIVERY_UNCONFIRMED".into(),
                    message: format!("{agent_id}: {e}"),
                    detail: None,
                },
                // Neither delivered nor safely undelivered: the box was not seen
                // after Enter, or other input may have emptied it, so the text
                // may never have been submitted.
                Err(e @ (DeliveryError::Unobserved | DeliveryError::Interfered)) => {
                    Response::Error {
                        code: "DELIVERY_UNKNOWN".into(),
                        message: format!("{agent_id}: {e}"),
                        detail: None,
                    }
                }
                Err(e) => Response::Error {
                    code: "DELIVERY_FAILED".into(),
                    message: format!("text was not delivered to {agent_id}: {e}"),
                    detail: None,
                },
            };
        }
        // Clone the PTY Arc under the lock, then drop the lock before the blocking write
        let pty = {
            let sessions = self.sessions.lock().await;
            match sessions.get(agent_id) {
                Some(handle) => handle.pty(),
                None => return Self::agent_not_found(agent_id),
            }
        };
        match self.write_user_input(agent_id, &pty, data).await {
            Ok(()) => Response::Ok,
            Err(e) => Response::Error {
                code: "IO_ERROR".into(),
                message: format!("write failed: {e}"),
                detail: None,
            },
        }
    }

    /// Type `text` into an agent and submit it as one turn. Every text
    /// injection (`pu send`, spawn prompts, triggers) goes through here.
    ///
    /// Agents with a readable input box (Claude) get screen-confirmed delivery
    /// and a loud error if it fails; others get the plain chunked write.
    /// Returns `Ok(false)` if the agent has no session.
    pub(super) async fn deliver_text(
        &self,
        agent_id: &str,
        text: &str,
    ) -> Result<bool, DeliveryError> {
        self.deliverer().deliver(agent_id, text).await
    }

    /// The delivery path detached from `&self`, for work that outlives the
    /// request that started it (the spawn-time prompt).
    pub(super) fn deliverer(&self) -> Deliverer {
        Deliverer {
            state: self.engine_state().cloned(),
            run_states: self.run_states.clone(),
            sessions: self.sessions.clone(),
            delivery_locks: self.delivery_locks.clone(),
            other_input: self.other_input.clone(),
            revocations: self.revocations.clone(),
        }
    }

    pub(crate) async fn handle_legacy_resize(
        &self,
        agent_id: &str,
        cols: u16,
        rows: u16,
    ) -> Response {
        let mut sizes = self.sizes.lock().await;
        let response = self.handle_resize(agent_id, cols.max(1), rows.max(1)).await;
        if matches!(response, Response::Ok)
            && let Some(state) = sizes.get_mut(agent_id)
        {
            state.owner = None;
            state.publish((cols.max(1), rows.max(1), None));
        }
        response
    }

    pub(super) async fn handle_resize(&self, agent_id: &str, cols: u16, rows: u16) -> Response {
        let (pty, buffer) = {
            let sessions = self.sessions.lock().await;
            match sessions.get(agent_id) {
                Some(handle) => (handle.pty(), handle.output_buffer.clone()),
                None => return Self::agent_not_found(agent_id),
            }
        };
        let result = tokio::task::spawn_blocking(move || {
            buffer.resize_transaction(rows, cols, || pty.resize(cols, rows))
        })
        .await
        .unwrap_or_else(|e| Err(std::io::Error::other(e)));
        match result {
            Ok(()) => Response::Ok,
            Err(e) => Response::Error {
                code: "IO_ERROR".into(),
                message: format!("resize failed: {e}"),
                detail: None,
            },
        }
    }

    /// Write data to a PTY via the pty host.
    pub async fn write_to_pty(&self, pty: &Pty, data: &[u8]) -> Result<(), std::io::Error> {
        self.pty_host.write_to_pty(pty, data).await
    }

    /// Writes to `agent_id` from anything but prompt delivery, so a delivery
    /// can tell an Enter that emptied the box from an edit that did.
    pub(crate) fn other_input(&self, agent_id: &str) -> Arc<OtherInput> {
        other_input_of(&self.other_input, agent_id)
    }

    /// Writes input from a person or client (attach streams, raw `input`) to
    /// an agent. Deliberately not serialized with delivery, so keys such as
    /// Esc or Ctrl-C always get through; delivery notices them instead.
    ///
    /// The write is recorded as started before any byte goes out and stays
    /// "landing" until the blocking write returns, so a delivery that begins
    /// while it is in flight never mistakes its effect for a submit. Landing
    /// is marked by a guard inside the blocking task, so it is recorded even
    /// if the caller stops waiting or the write panics.
    pub async fn write_user_input(
        &self,
        agent_id: &str,
        pty: &Pty,
        data: &[u8],
    ) -> Result<(), std::io::Error> {
        struct Landing(Arc<OtherInput>);
        impl Drop for Landing {
            fn drop(&mut self) {
                self.0.landed();
            }
        }
        let other_input = self.other_input(agent_id);
        other_input.started();
        let landing = Landing(other_input);
        let (pty, data) = (pty.clone(), data.to_vec());
        tokio::task::spawn_blocking(move || {
            let _landing = landing;
            pty.write(&data)
        })
        .await
        .map_err(std::io::Error::other)?
    }

    /// Resize a PTY via the pty host.
    pub async fn resize_pty(&self, pty: &Pty, cols: u16, rows: u16) -> Result<(), std::io::Error> {
        self.pty_host.resize_pty(pty, cols, rows).await
    }

    /// Return the output buffer, PTY handle, and exit receiver for an agent,
    /// if it has an active session.
    pub async fn get_attach_handles(
        &self,
        agent_id: &str,
    ) -> Option<(
        Arc<OutputBuffer>,
        Pty,
        tokio::sync::watch::Receiver<Option<i32>>,
    )> {
        let sessions = self.sessions.lock().await;
        sessions
            .get(agent_id)
            .map(|h| (h.output_buffer.clone(), h.pty(), h.exit_rx.clone()))
    }

    /// Exclude relative PATH entries and implicit current-directory lookup for agents.
    pub(super) async fn agent_env(&self) -> Vec<(String, String)> {
        Self::agent_env_from(&self.login_env).await
    }

    pub(crate) async fn agent_env_from(
        login_env: &super::LoginEnvironment,
    ) -> Vec<(String, String)> {
        let mut env = Self::terminal_env_from(login_env).await;
        if let Some((_, path)) = env.iter_mut().find(|(key, _)| key == "PATH") {
            *path =
                std::env::join_paths(std::env::split_paths(path).filter(|dir| dir.is_absolute()))
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
        }
        // User terminals keep these; CLAUDE_CODE_* stays, as on Unix it is
        // the user's own provider config.
        env.retain(|(key, _)| {
            !crate::pty_manager::AGENT_STRIPPED_ENV
                .iter()
                .any(|stripped| key.eq_ignore_ascii_case(stripped))
        });
        #[cfg(windows)]
        {
            env.retain(|(key, _)| !key.eq_ignore_ascii_case("NoDefaultCurrentDirectoryInExePath"));
            env.push(("NoDefaultCurrentDirectoryInExePath".into(), "1".into()));
        }
        env
    }

    pub(super) async fn pty_env(&self, launch_type: &str) -> Vec<(String, String)> {
        if launch_type == "terminal" {
            self.terminal_env().await
        } else {
            self.agent_env().await
        }
    }

    pub(super) async fn spawn_pty(
        &self,
        config: crate::pty_manager::SpawnConfig,
        launch_type: &str,
    ) -> std::io::Result<crate::pty_manager::AgentHandle> {
        if launch_type == "terminal" {
            self.pty_host.spawn_terminal(config).await
        } else {
            self.pty_host.spawn(config).await
        }
    }

    /// Build the usual login environment and tool search path for a user shell.
    pub(super) async fn terminal_env(&self) -> Vec<(String, String)> {
        Self::terminal_env_from(&self.login_env).await
    }

    async fn terminal_env_from(_login_env: &super::LoginEnvironment) -> Vec<(String, String)> {
        #[cfg(unix)]
        let env = _login_env
            .get_or_init(Self::resolve_login_env)
            .await
            .clone();
        #[cfg(windows)]
        let env = {
            // An installer can change the registry PATH while the daemon is running.
            #[cfg(test)]
            if let Some(env) = _login_env.get() {
                return Self::augment_terminal_env(env.clone());
            }
            Self::resolve_login_env().await
        };

        Self::augment_terminal_env(env)
    }

    fn augment_terminal_env(mut env: Vec<(String, String)>) -> Vec<(String, String)> {
        // Of the agent this daemon was started from, if it was.
        env.retain(|(name, _)| {
            ![pu_core::config::RUN_ID_ENV, pu_core::config::CREDENTIAL_ENV].contains(&&**name)
        });
        // Extract login PATH for augmentation
        let login_path = env
            .iter()
            .find(|(k, _)| k == "PATH")
            .map(|(_, v)| v.clone())
            .unwrap_or_default();

        // Append common fallback dirs (guards against missing-binary issues)
        #[cfg(unix)]
        let path = {
            let home = pu_core::paths::home_dir()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            let fallbacks = [
                format!("{home}/.local/bin"),
                format!("{home}/.cargo/bin"),
                "/usr/local/bin".to_string(),
                "/opt/homebrew/bin".to_string(),
            ];
            let mut path = login_path;
            for dir in fallbacks {
                if !path.split(':').any(|p| p == dir) {
                    path = format!("{path}:{dir}");
                }
            }
            // Prepend ~/.pu/bin
            if let Ok(pu_dir) = paths::global_pu_dir() {
                path = format!("{}:{}", pu_dir.join("bin").display(), path);
            }
            path
        };
        // Windows (WINAPP-007): the tool directories, then the registry and
        // daemon PATH already merged by `resolve_login_env`.
        #[cfg(windows)]
        let path = {
            let home = paths::home_from(|key| {
                env.iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(key))
                    .map(|(_, value)| value.into())
            });
            crate::win_env::agent_path(&mut env, home.as_deref(), &login_path)
        };

        // Override PATH, TERM, COLORTERM in the env
        env.retain(|(k, _)| k != "PATH" && k != "TERM" && k != "COLORTERM");
        env.push(("PATH".into(), path));
        env.push(("TERM".into(), "xterm-256color".into()));
        env.push(("COLORTERM".into(), "truecolor".into()));

        env
    }
}

type OtherInputs = Arc<std::sync::Mutex<HashMap<String, Arc<OtherInput>>>>;

fn other_input_of(inputs: &OtherInputs, agent_id: &str) -> Arc<OtherInput> {
    let mut counts = inputs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    counts.entry(agent_id.to_string()).or_default().clone()
}

/// Types text into an agent as one durable, fenced delivery (C13). Every text
/// injection (`pu send`, spawn prompts, triggers) goes through [`deliver`].
///
/// [`deliver`]: Deliverer::deliver
#[derive(Clone)]
pub(super) struct Deliverer {
    state: Option<crate::engine_state::EngineState>,
    run_states: Arc<std::sync::Mutex<HashMap<String, pu_core::protocol::AgentRunState>>>,
    sessions: Arc<tokio::sync::Mutex<HashMap<String, crate::pty_manager::AgentHandle>>>,
    delivery_locks: Arc<tokio::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
    other_input: OtherInputs,
    revocations: super::mesh::Revocations,
}

impl Deliverer {
    /// Type `text` into an agent and submit it as one turn.
    ///
    /// Agents with a readable input box (Claude) get screen-confirmed delivery
    /// and a loud error if it fails; others get the plain chunked write.
    /// Returns `Ok(false)` if the agent has no session.
    pub(super) async fn deliver(&self, agent_id: &str, text: &str) -> Result<bool, DeliveryError> {
        self.deliver_as("local", agent_id, text).await
    }

    /// [`Self::deliver`] on behalf of `principal` (its key: `local`, or
    /// `peer:<member>`). A delivery is recorded before it is attempted; if
    /// the record cannot be written, a local delivery goes ahead (logged)
    /// and any other principal's is refused (P0 gate A4). A revoked
    /// principal's delivery that has not started when its revocation lands
    /// is refused (`REVOKED`, C20).
    pub(crate) async fn deliver_as(
        &self,
        principal: &str,
        agent_id: &str,
        text: &str,
    ) -> Result<bool, DeliveryError> {
        // A discrete delivery is a durable operation (C13): recorded before
        // it is attempted, and settled as written, partial or unknown.
        let receipt = match &self.state {
            Some(state) => match state.begin_delivery(principal, agent_id, text).await {
                Ok(op_id) => Some(op_id),
                Err(error) if principal == "local" => {
                    tracing::warn!(agent_id, %error, "could not record the delivery");
                    None
                }
                Err(error) => {
                    tracing::warn!(agent_id, principal, %error, "delivery refused: it could not be recorded");
                    return Err(DeliveryError::NotRecorded(error.to_string()));
                }
            },
            None => None,
        };
        let delivered = self
            .deliver_unrecorded(principal, receipt.as_deref(), agent_id, text)
            .await;
        if let (Some(state), Some(op_id)) = (&self.state, receipt) {
            let (outcome, result) = delivery_outcome(&delivered);
            if let Err(error) = state
                .finish_delivery(principal, &op_id, outcome, result)
                .await
            {
                tracing::warn!(agent_id, %error, "could not settle the delivery record");
            }
        }
        delivered
    }

    async fn deliver_unrecorded(
        &self,
        principal: &str,
        receipt: Option<&str>,
        agent_id: &str,
        text: &str,
    ) -> Result<bool, DeliveryError> {
        let _perf = crate::perf::span("deliver_text");
        // Serialize per agent so two senders can't interleave keystrokes.
        let lock = {
            let mut locks = self.delivery_locks.lock().await;
            locks.entry(agent_id.to_string()).or_default().clone()
        };
        let _guard = lock.lock().await;
        // Accepted but not started: a revocation that landed meanwhile fences
        // it (C20).
        if super::mesh::is_revoked(&self.revocations, principal) {
            return Err(DeliveryError::Revoked);
        }
        // From here it is writing: a revocation no longer fails it unwritten
        // (that would misreport text already typed); its next chunk is
        // refused instead, and it ends partial with what was typed.
        if let (Some(state), Some(op_id)) = (&self.state, receipt) {
            match state.start_delivery(principal, op_id).await {
                Ok(true) => {}
                Ok(false) => return Err(DeliveryError::Revoked),
                Err(error) if principal == "local" => {
                    tracing::warn!(agent_id, %error, "could not mark the delivery started");
                }
                Err(error) => return Err(DeliveryError::NotRecorded(error.to_string())),
            }
        }

        let (pty, output, screen_aware) = {
            let sessions = self.sessions.lock().await;
            match sessions.get(agent_id) {
                Some(h) => (h.pty(), h.output_buffer.clone(), h.screen_aware),
                None => return Ok(false),
            }
        };
        // Every chunk carries the run, epoch and writer it was sent for: after
        // a takeover the next one is refused (`STALE_EPOCH`) and the delivery
        // ends partial, never retried (C13).
        let run = self
            .run_states
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(agent_id)
            .cloned()
            .unwrap_or_default();
        let pty = match run.run_id {
            Some(run_id) => crate::pty_manager::FencedPty::wrap(
                pty,
                crate::pty_manager::ChunkFence {
                    run_id,
                    control_epoch: run.control_epoch.unwrap_or(0),
                    writer_id: crate::engine_state::new_id("w"),
                },
            ),
            None => pty,
        };
        let pty = if principal == "local" {
            pty
        } else {
            let revocations = self.revocations.clone();
            let key = principal.to_string();
            crate::pty_manager::RevocablePty::wrap(
                pty,
                std::sync::Arc::new(move || super::mesh::is_revoked(&revocations, &key)),
            )
        };
        let pty_host = crate::pty_manager::NativePtyHost::new();
        if screen_aware {
            deliver_prompt_watching(
                &pty_host,
                &pty,
                &output,
                text,
                &DeliveryOptions::default(),
                &other_input_of(&self.other_input, agent_id),
            )
            .await?;
        } else {
            pty_host.write_chunked_submit(&pty, text.as_bytes()).await?;
        }
        Ok(true)
    }
}

/// How a delivery ends in its operation record (C13): `written`,
/// `partial{written_bytes}` or `unknown`; `not_delivered` when the text
/// provably never reached the agent.
fn delivery_outcome(
    delivered: &Result<bool, DeliveryError>,
) -> (crate::engine_state::OpState, serde_json::Value) {
    use crate::engine_state::OpState;
    match delivered {
        Ok(true) => (
            OpState::Completed,
            serde_json::json!({ "outcome": "written" }),
        ),
        Ok(false) => (
            OpState::Failed,
            serde_json::json!({ "outcome": "not_delivered", "reason": "no session" }),
        ),
        Err(DeliveryError::Revoked) => (
            OpState::Failed,
            serde_json::json!({
                "outcome": "not_delivered",
                "code": crate::engine_state::codes::REVOKED,
            }),
        ),
        Err(DeliveryError::Io(error))
            if error
                .get_ref()
                .is_some_and(|inner| inner.is::<crate::pty_manager::StaleChunk>()) =>
        {
            let stale = error
                .get_ref()
                .and_then(|inner| inner.downcast_ref::<crate::pty_manager::StaleChunk>())
                .copied()
                .unwrap_or(crate::pty_manager::StaleChunk {
                    code: "",
                    written: 0,
                });
            (
                OpState::Failed,
                serde_json::json!({
                    "outcome": "partial",
                    "written_bytes": stale.written,
                    "reason": stale.code,
                }),
            )
        }
        Err(DeliveryError::Io(error)) => match error
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<crate::pty_manager::PartialWrite>())
        {
            Some(partial) => (
                OpState::Unknown,
                serde_json::json!({ "outcome": "partial", "written_bytes": partial.written }),
            ),
            None => (
                OpState::Unknown,
                serde_json::json!({ "outcome": "unknown", "reason": error.to_string() }),
            ),
        },
        Err(
            error @ (DeliveryError::Unconfirmed
            | DeliveryError::Unobserved
            | DeliveryError::Interfered),
        ) => (
            OpState::Unknown,
            serde_json::json!({ "outcome": "unknown", "reason": error.to_string() }),
        ),
        Err(error) => (
            OpState::Failed,
            serde_json::json!({ "outcome": "not_delivered", "reason": error.to_string() }),
        ),
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use pu_core::protocol::Request;
    #[cfg(unix)]
    use tokio::io::AsyncWriteExt;

    impl super::Engine {
        /// A real screen-aware PTY without shell prompts or SIGWINCH redraws.
        /// Tests may inject output directly while still exercising the real resize ioctl.
        pub(crate) async fn quiet_screen_session() -> (Self, String, tempfile::TempDir) {
            let tmp = tempfile::TempDir::new().unwrap();
            let engine = Self::new();
            let id = "quiet-screen".to_string();
            let mut words = crate::test_helpers::ECHO_COMMAND.split_whitespace();
            let mut session = crate::pty_manager::NativePtyHost::new()
                .spawn(crate::pty_manager::SpawnConfig {
                    command: words.next().unwrap().into(),
                    args: words.map(str::to_owned).collect(),
                    cwd: tmp.path().display().to_string(),
                    env: vec![],
                    env_remove: vec![],
                    cols: 120,
                    rows: 40,
                    cgroup_procs: None,
                    disclaim: false,
                    low_priority: false,
                })
                .await
                .unwrap();
            session.screen_aware = true;
            // conhost repaints its whole screen after every resize (WIN-1.1
            // section 4), so ConPTY is never quiet: give the session a buffer
            // the console's output does not reach. Resizes still go through
            // the real `ResizePseudoConsole`.
            #[cfg(windows)]
            {
                let buffer = crate::output_buffer::OutputBuffer::new();
                buffer.resize_terminal(40, 120);
                session.output_buffer = std::sync::Arc::new(buffer);
            }
            engine.sessions.lock().await.insert(id.clone(), session);
            (engine, id, tmp)
        }
    }

    #[tokio::test]
    async fn agent_environment_filters_path_without_changing_user_terminals() {
        use std::path::Path;

        let engine = super::Engine::new();
        let absolute = tempfile::tempdir().unwrap();
        let path = std::env::join_paths([Path::new("relative-tools"), absolute.path()]).unwrap();
        let env = vec![
            ("PATH".into(), path.to_string_lossy().into_owned()),
            (
                "NoDefaultCurrentDirectoryInExePath".into(),
                "user value".into(),
            ),
        ];
        engine.login_env.set(env).unwrap();

        let shell = engine.terminal_env().await;
        let agent = engine.agent_env().await;
        for (env, relative) in [(&shell, true), (&agent, false)] {
            let path = &env.iter().find(|(key, _)| key == "PATH").unwrap().1;
            let entries: Vec<_> = std::env::split_paths(path).collect();
            assert!(entries.iter().any(|dir| dir == absolute.path()));
            assert_eq!(
                entries.iter().any(|dir| dir == Path::new("relative-tools")),
                relative
            );
        }
        #[cfg(windows)]
        for (env, expected) in [(&shell, "user value"), (&agent, "1")] {
            assert_eq!(
                env.iter()
                    .find(|(key, _)| key == "NoDefaultCurrentDirectoryInExePath")
                    .map(|(_, value)| value.as_str()),
                Some(expected),
            );
        }
    }

    // Windows strips these from terminals too (WINAPP-007).
    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_daemon_started_from_a_claude_shell_should_keep_its_markers_out_of_agents_only()
    {
        // given: NO_COLOR and the nesting marker leak in from the launching
        // shell; CLAUDE_CODE_* is the user's own provider config
        let engine = super::Engine::new();
        engine
            .login_env
            .set(vec![
                ("PATH".into(), "/usr/bin".into()),
                ("NO_COLOR".into(), "1".into()),
                ("CLAUDECODE".into(), "1".into()),
                ("CLAUDE_CODE_USE_BEDROCK".into(), "1".into()),
            ])
            .unwrap();
        let has = |env: &[(String, String)], key: &str| env.iter().any(|(k, _)| k == key);

        // when
        let shell = engine.terminal_env().await;
        let agent = engine.agent_env().await;

        // then: agents lose the leaked markers, user terminals keep them,
        // and provider config reaches both
        assert_eq!(
            (has(&agent, "NO_COLOR"), has(&agent, "CLAUDECODE")),
            (false, false)
        );
        assert_eq!(
            (has(&shell, "NO_COLOR"), has(&shell, "CLAUDECODE")),
            (true, true)
        );
        assert_eq!(
            (
                has(&agent, "CLAUDE_CODE_USE_BEDROCK"),
                has(&shell, "CLAUDE_CODE_USE_BEDROCK")
            ),
            (true, true)
        );
    }

    #[tokio::test]
    async fn given_raw_and_attach_input_should_count_as_other_input_for_that_agent_only() {
        // given
        let (engine, id, _tmp) = super::Engine::quiet_screen_session().await;
        let count = |agent: &str| engine.other_input(agent).snapshot();
        let pty = engine.sessions.lock().await[&id].pty();
        // when: a raw `input` request and an attach stream's input
        let raw = engine.handle_input(&id, b"x", false).await;
        engine.write_user_input(&id, &pty, b"y").await.unwrap();
        // then: delivery to this agent can see both edits, both have landed,
        // and other agents are unaffected.
        assert!(matches!(raw, pu_core::protocol::Response::Ok), "{raw:?}");
        assert_eq!(count(&id), (2, 0));
        assert_eq!(count("another-agent"), (0, 0));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn given_concurrent_claims_and_snapshot_should_pair_screen_with_matching_geometry() {
        let (engine, id, _tmp) = super::Engine::quiet_screen_session().await;
        let engine = std::sync::Arc::new(engine);
        let (_, mut sizes) = engine.register_attachment(&id, Some("viewer".into())).await;
        let (buffer, _, _) = engine.get_attach_handles(&id).await.unwrap();
        let writer_engine = engine.clone();
        let writer_buffer = buffer.clone();
        let writer_id = id.clone();
        let task = tokio::spawn(async move {
            for n in 0..50 {
                // Same serialization boundary as an applied claim; redraw is
                // deliberately immediate after ioctl to stress snapshot capture.
                let mut states = writer_engine.sizes.lock().await;
                let (cols, rows) = if n % 2 == 0 { (80, 24) } else { (120, 40) };
                writer_engine.handle_resize(&writer_id, cols, rows).await;
                writer_buffer.write(b"\x1b[999;999HZ");
                states
                    .get_mut(&writer_id)
                    .unwrap()
                    .publish((cols, rows, Some("owner".into())));
                drop(states);
                tokio::task::yield_now().await;
            }
        });
        // Wait for at least one completed redraw before racing subsequent ones.
        sizes.recv().await.unwrap();
        for _ in 0..50 {
            let (data, _, (cols, rows, _)) = engine
                .attachment_replay(&id, &buffer, true, &mut sizes, usize::MAX)
                .await
                .unwrap();
            let mut parser = vt100::Parser::new(rows, cols, 0);
            parser.process(&data);
            assert_eq!(
                parser.screen().cell(rows - 1, cols - 1).unwrap().contents(),
                "Z"
            );
            tokio::task::yield_now().await;
        }
        task.await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_disconnected_prompt_waiting_for_readiness_should_never_type_when_box_appears() {
        let engine = super::Engine::new();
        let id = "cancel-test".to_string();
        let tmp = tempfile::TempDir::new().unwrap();
        let mut cat = crate::pty_manager::NativePtyHost::new()
            .spawn(crate::pty_manager::SpawnConfig {
                command: "/bin/cat".into(),
                args: vec![],
                cwd: tmp.path().display().to_string(),
                env: vec![],
                env_remove: vec![],
                cols: 120,
                rows: 40,
                cgroup_procs: None,
                disclaim: false,
                low_priority: false,
            })
            .await
            .unwrap();
        cat.screen_aware = true;
        engine.sessions.lock().await.insert(id.clone(), cat);
        let (buffer, _, _) = engine.get_attach_handles(&id).await.unwrap();
        let socket = tmp.path().join("cancel.sock");
        let server = crate::ipc_server::IpcServer::bind(&socket, engine).unwrap();
        let server_task = tokio::spawn(server.run());
        let mut client = tokio::net::UnixStream::connect(&socket).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        buffer.write(b"\x1b[2J\x1b[Hloading");
        let request = Request::Input {
            agent_id: id,
            data: b"MUST_NOT_TYPE".to_vec(),
            submit: true,
            cancel_on_disconnect: true,
        };
        client
            .write_all(format!("{}\n", serde_json::to_string(&request).unwrap()).as_bytes())
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        drop(client);
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        buffer.write("\x1b[2J\x1b[H────────\r\n❯ \r\n────────\r\n".as_bytes());
        let offset = buffer.current_offset();
        // Longer than readiness settle and Enter's pre-submit delay.
        tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
        assert_eq!(
            buffer.current_offset(),
            offset,
            "canceled prompt wrote after readiness returned"
        );
        server_task.abort();
    }
}
