use super::*;
use pu_core::conversation::driver::NativeSession;
use pu_core::conversation::{Item, MAX_TRANSCRIPT_ITEMS, Question, QuestionOption, RequestKind};
use pu_core::read::Runtime;

pub(super) enum SessionCommand {
    Switch(SessionTarget),
    Pick,
}

pub(super) struct SessionPicker {
    pub request: RuntimeRequest,
    choices: BTreeMap<String, String>,
}

pub(super) struct SessionListReply {
    pub request_id: String,
    pub generation: u64,
    pub response: Option<oneshot::Sender<Result<Vec<NativeSession>, String>>>,
}

pub(super) fn session_command(message: &UserMessage) -> Result<Option<SessionCommand>, ChatError> {
    let text = message.text.trim();
    let (name, argument) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    let argument = argument.trim();
    let command = match name {
        "/new" | "/clear" if argument.is_empty() => SessionCommand::Switch(SessionTarget::Fresh),
        "/new" | "/clear" => return Err(ChatError::InvalidState(format!("Usage: {name}"))),
        "/resume" if argument.is_empty() => SessionCommand::Pick,
        "/resume" if crate::read_source::valid_session_id(argument) => {
            SessionCommand::Switch(SessionTarget::Resume(argument.to_owned()))
        }
        "/resume" => {
            return Err(ChatError::InvalidState(
                "Usage: /resume <session ID>".into(),
            ));
        }
        _ => return Ok(None),
    };
    if !message.attachments.is_empty() || !message.mentions.is_empty() {
        return Err(ChatError::InvalidState(format!("{name} takes text only.")));
    }
    Ok(Some(command))
}

pub(super) fn switch_in_progress() -> ChatError {
    ChatError::InvalidState("Wait for the native session to finish opening.".into())
}

pub(super) fn picker_in_progress() -> ChatError {
    ChatError::InvalidState("Choose a session or cancel the session picker first.".into())
}

impl ChatSession {
    pub(super) fn check_expected_session(
        inner: &Inner,
        expected: Option<&str>,
    ) -> Result<(), ChatError> {
        if let Some(expected) = expected
            && (!expected.is_empty()).then_some(expected)
                != inner
                    .conversation
                    .snapshot()
                    .thread
                    .native_session_id
                    .as_deref()
        {
            return Err(ChatError::InvalidState(
                "This chat has switched sessions. Send again from the current session.".into(),
            ));
        }
        Ok(())
    }

    pub(super) async fn read_goal_effects(
        &self,
        inner: &mut Inner,
        source: driver::GoalSource,
        turn_id: Option<&str>,
    ) -> (Vec<Effect>, Option<String>) {
        let id = inner
            .conversation
            .snapshot()
            .thread
            .native_session_id
            .clone();
        let cwd = self.launch.cwd.clone();
        let env: Vec<_> = self
            .launch
            .env
            .iter()
            .filter(|(key, _)| {
                matches!(
                    key.as_str(),
                    "HOME"
                        | "USERPROFILE"
                        | "HOMEDRIVE"
                        | "HOMEPATH"
                        | "CLAUDE_CONFIG_DIR"
                        | "XDG_DATA_HOME"
                )
            })
            .cloned()
            .collect();
        let state = tokio::task::spawn_blocking(move || {
            let id = id.ok_or(crate::read_source::SourceError::IdentityUnavailable)?;
            crate::read_source::read_native_goal(source, &id, &cwd, &env)
        })
        .await
        .map_err(|error| error.to_string())
        .and_then(|result| result.map_err(|error| error.to_string()));
        match state {
            Ok(goal) => {
                let mut effects = Vec::new();
                if let Some(turn_id) = turn_id {
                    let text = goal.current.as_ref().map_or_else(
                        || "No goal is set.".into(),
                        |goal| format!("Goal {}: {}", goal.status, goal.objective),
                    );
                    effects.push(Effect::event(Event::Item {
                        item: pu_core::conversation::Item::new(
                            format!("{turn_id}:native-goal"),
                            Some(turn_id.to_owned()),
                            ItemStatus::Completed,
                            ItemBody::Notice {
                                level: NoticeLevel::Info,
                                text,
                            },
                        ),
                    }));
                }
                if inner.conversation.snapshot().session.goal.as_ref() != Some(&goal) {
                    effects.push(Effect::event(Event::SessionInfo {
                        session: Box::new(pu_core::conversation::SessionInfoUpdate {
                            goal: Some(goal),
                            ..Default::default()
                        }),
                    }));
                }
                (effects, None)
            }
            Err(error) => (
                Vec::new(),
                Some(format!("Could not read native goal state: {error}")),
            ),
        }
    }

    pub(super) async fn resolve_native_goal_reads(
        &self,
        inner: &mut Inner,
        effects: &mut Vec<Effect>,
    ) {
        let Some((index, source, turn_id)) =
            effects
                .iter()
                .enumerate()
                .find_map(|(index, effect)| match effect {
                    Effect::NativeGoalRead { source, turn_id } => {
                        Some((index, *source, turn_id.clone()))
                    }
                    _ => None,
                })
        else {
            return;
        };
        let (goal, error) = self.read_goal_effects(inner, source, Some(&turn_id)).await;
        if let Some(error) = error {
            for effect in &mut effects[index..] {
                if let Effect::Event(event) = effect
                    && let Event::TurnEnded {
                        turn_id: id,
                        status,
                        failure,
                        error: detail,
                        ..
                    } = event.as_mut()
                    && id == &turn_id
                {
                    *status = TurnStatus::Failed;
                    *failure = Some(pu_core::conversation::FailureKind::Other);
                    *detail = Some(error);
                    break;
                }
            }
        }
        effects.splice(index..=index, goal);
    }

    pub(super) fn check_session_switch(&self, inner: &Inner) -> Result<(), ChatError> {
        self.check_session_switch_except(inner, None)
    }

    fn check_session_switch_except(
        &self,
        inner: &Inner,
        picker_id: Option<&str>,
    ) -> Result<(), ChatError> {
        if inner.session_switch.is_some() {
            return Err(switch_in_progress());
        }
        if inner.native_list.is_some() {
            return Err(picker_in_progress());
        }
        let snapshot = inner.conversation.snapshot();
        if Self::busy(inner)
            || !inner.queue.is_empty()
            || !snapshot.queued.is_empty()
            || snapshot
                .requests
                .iter()
                .any(|request| Some(request.id.as_str()) != picker_id)
        {
            return Err(ChatError::InvalidState(
                "Finish or remove queued messages and resolve pending requests before switching sessions.".into(),
            ));
        }
        Ok(())
    }

    pub(super) async fn begin_session_command(
        self: &Arc<Self>,
        inner: &mut Inner,
        command: SessionCommand,
        ids: SendIds,
    ) -> Result<oneshot::Receiver<Result<(), ChatError>>, ChatError> {
        self.check_session_switch(inner)?;
        match command {
            SessionCommand::Switch(target) => self.begin_session_switch(inner, target, ids).await,
            SessionCommand::Pick => self.begin_session_picker(inner, ids).await,
        }
    }

    async fn begin_session_picker(
        self: &Arc<Self>,
        inner: &mut Inner,
        ids: SendIds,
    ) -> Result<oneshot::Receiver<Result<(), ChatError>>, ChatError> {
        let (completed, result) = oneshot::channel();
        let request_id = ids.message_id.clone();
        let (generation, loading) = self.load_native_list(inner, request_id.clone()).await?;
        let chat = self.clone();
        tokio::spawn(async move {
            let loaded = loading.await;
            let mut inner = chat.inner.lock().await;
            let picked = chat.complete_session_picker(&mut inner, &request_id, generation, loaded);
            let _ = completed.send(picked);
        });
        Ok(result)
    }

    /// Ask for the agent's own sessions: Claude's and pi's from disk, the others'
    /// from the agent (starting a listing-only process when none runs).
    /// Fences `inner.native_list` under `request_id` until
    /// [`Self::release_native_list`].
    async fn load_native_list(
        self: &Arc<Self>,
        inner: &mut Inner,
        request_id: String,
    ) -> Result<
        (
            u64,
            impl std::future::Future<Output = Result<Vec<NativeSession>, String>> + Send + 'static,
        ),
        ChatError,
    > {
        let (response, list) = oneshot::channel();
        let from_disk = match self.launch.kind {
            DriverKind::Claude => Some(Runtime::Claude),
            DriverKind::Pi => Some(Runtime::Pi),
            DriverKind::Codex | DriverKind::Acp => None,
        };
        let initialized = if from_disk.is_some() {
            None
        } else {
            self.ensure_process(inner, Start::List).await?;
            inner
                .process
                .as_ref()
                .map(|process| process.initialized.subscribe())
        };
        let generation = inner.generation;
        inner.native_list = Some(SessionListReply {
            request_id: request_id.clone(),
            generation,
            response: Some(response),
        });
        let chat = self.clone();
        Ok((generation, async move {
            match (from_disk, initialized) {
                (Some(runtime), _) => {
                    let cwd = chat.launch.cwd.clone();
                    let env = chat.launch.env.clone();
                    tokio::task::spawn_blocking(move || {
                        crate::read_source::list_sessions(runtime, &cwd, &env)
                    })
                    .await
                    .map_err(|error| error.to_string())
                    .and_then(|result| result.map_err(|error| error.to_string()))
                }
                (None, None) => Err("The agent's program is not running.".into()),
                (None, Some(initialized)) => match chat
                    .send_native_list(generation, request_id, initialized)
                    .await
                {
                    Ok(()) => match tokio::time::timeout(STARTUP_TIMEOUT, list).await {
                        Ok(Ok(result)) => result,
                        _ => Err("The provider did not return its session list.".into()),
                    },
                    Err(error) => Err(error.to_string()),
                },
            }
        }))
    }

    /// Drop the `request_id` listing fence and any listing-only process.
    /// True when the listing still belongs to the current process.
    fn release_native_list(&self, inner: &mut Inner, request_id: &str, generation: u64) -> bool {
        let owns_fence = inner.native_list.as_ref().is_some_and(|pending| {
            pending.request_id == request_id && pending.generation == generation
        });
        let current = owns_fence && inner.generation == generation && !inner.shutting_down;
        if owns_fence {
            inner.native_list = None;
        }
        if current
            && inner
                .process
                .as_ref()
                .is_some_and(|process| process.start == Start::List)
        {
            self.request_process_stop(Some(generation));
            inner.generation += 1;
            inner.process = None;
        }
        current
    }

    /// The agent's own sessions in this worktree, for a `list_sessions`
    /// action. The list is the one `/resume` offers.
    ///
    /// In its own task: whoever asked may stop waiting, and the list must
    /// still let go of the chat, or it would never take a message again.
    pub(crate) async fn list_native_sessions(
        self: &Arc<Self>,
    ) -> Result<Vec<NativeSession>, ChatError> {
        let chat = Arc::clone(self);
        tokio::spawn(async move { chat.load_native_sessions().await })
            .await
            .unwrap_or(Err(ChatError::NotDelivered))
    }

    async fn load_native_sessions(self: &Arc<Self>) -> Result<Vec<NativeSession>, ChatError> {
        let request_id = format!("list-sessions:{}", pu_core::id::session_id());
        let (generation, loading) = {
            let mut inner = self.inner.lock().await;
            if inner.session_switch.is_some() {
                return Err(switch_in_progress());
            }
            if inner.native_list.is_some() {
                return Err(picker_in_progress());
            }
            self.load_native_list(&mut inner, request_id.clone())
                .await?
        };
        let loaded = loading.await;
        let mut inner = self.inner.lock().await;
        if !self.release_native_list(&mut inner, &request_id, generation) {
            return Err(ChatError::NotDelivered);
        }
        let can_list = matches!(self.launch.kind, DriverKind::Claude | DriverKind::Pi)
            || inner.conversation.snapshot().capabilities.list_sessions;
        match loaded {
            Ok(sessions) => Ok(self.worktree_sessions(sessions).collect()),
            Err(_) if !can_list => Err(ChatError::Unsupported("list_sessions")),
            Err(error) => Err(ChatError::ActionFailed(error)),
        }
    }

    /// Valid, distinct sessions of this worktree, at most 100.
    fn worktree_sessions(
        &self,
        sessions: Vec<NativeSession>,
    ) -> impl Iterator<Item = NativeSession> + '_ {
        let mut seen = std::collections::BTreeSet::new();
        sessions
            .into_iter()
            .filter(move |entry| {
                crate::read_source::valid_session_id(&entry.id)
                    && same_worktree(&entry.cwd, &self.launch.cwd)
                    && seen.insert(entry.id.clone())
            })
            .take(100)
    }

    fn complete_session_picker(
        &self,
        inner: &mut Inner,
        request_id: &str,
        generation: u64,
        loaded: Result<Vec<NativeSession>, String>,
    ) -> Result<(), ChatError> {
        let owns_fence = inner.native_list.as_ref().is_some_and(|pending| {
            pending.request_id == request_id && pending.generation == generation
        });
        let current = owns_fence && inner.generation == generation && !inner.shutting_down;
        let picked = if current {
            loaded.map_err(ChatError::InvalidState).map(|sessions| {
                self.publish_picker(inner, request_id, sessions);
            })
        } else {
            Err(ChatError::NotDelivered)
        };
        self.release_native_list(inner, request_id, generation);
        self.run(
            inner,
            vec![Effect::ControlComplete {
                message_id: request_id.to_owned(),
                error: picked.as_ref().err().map(ToString::to_string),
            }],
        );
        picked
    }

    async fn send_native_list(
        &self,
        generation: u64,
        request_id: String,
        mut initialized: watch::Receiver<bool>,
    ) -> Result<(), ChatError> {
        if !matches!(
            tokio::time::timeout(STARTUP_TIMEOUT, initialized.wait_for(|ready| *ready)).await,
            Ok(Ok(_))
        ) {
            return Err(ChatError::InvalidState(
                "The provider did not initialize for session listing.".into(),
            ));
        }
        let mut inner = self.inner.lock().await;
        if generation != inner.generation
            || !inner.native_list.as_ref().is_some_and(|pending| {
                pending.request_id == request_id && pending.generation == generation
            })
        {
            return Err(ChatError::NotDelivered);
        }
        let process = inner.process.as_mut().ok_or(ChatError::NotDelivered)?;
        let effects = process.driver.list_sessions(request_id)?;
        self.run(&mut inner, effects);
        Ok(())
    }

    fn publish_picker(&self, inner: &mut Inner, request_id: &str, sessions: Vec<NativeSession>) {
        let sessions: Vec<_> = self.worktree_sessions(sessions).collect();
        let mut choices = BTreeMap::new();
        let mut options = Vec::new();
        for entry in sessions {
            let title: String = entry
                .label
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(100)
                .collect();
            let label = if title.is_empty() {
                format!("Session {}", entry.id)
            } else {
                format!("{title} ({})", entry.id)
            };
            choices.insert(label.clone(), entry.id);
            options.push(QuestionOption {
                label,
                description: String::new(),
            });
        }
        if options.is_empty() {
            self.run(
                inner,
                vec![Effect::event(Event::Item {
                    item: pu_core::conversation::Item::new(
                        request_id,
                        None,
                        ItemStatus::Completed,
                        ItemBody::Notice {
                            level: NoticeLevel::Info,
                            text: "No compatible native sessions in this worktree.".into(),
                        },
                    ),
                })],
            );
            return;
        }
        options.push(QuestionOption {
            label: "Cancel".into(),
            description: String::new(),
        });
        let request = RuntimeRequest {
            id: format!("session-picker:{request_id}"),
            turn_id: None,
            item_id: None,
            kind: RequestKind::Question,
            title: "Resume a session".into(),
            detail: String::new(),
            reason: None,
            options: Vec::new(),
            questions: vec![Question {
                id: "session".into(),
                header: String::new(),
                question: "Choose a session in this worktree".into(),
                options,
                multi_select: false,
                allow_custom: false,
                secret: false,
            }],
            status: RequestStatus::Pending,
            server: None,
            url: None,
        };
        inner.session_picker = Some(SessionPicker {
            request: request.clone(),
            choices,
        });
        self.run(inner, vec![Effect::event(Event::Request { request })]);
    }

    pub(super) async fn choose_session(
        self: &Arc<Self>,
        inner: &mut Inner,
        decision: &Decision,
    ) -> Result<Option<oneshot::Receiver<Result<(), ChatError>>>, ChatError> {
        let picker = inner.session_picker.as_ref().expect("checked by caller");
        let choice = match decision.answers.get("session").map(Vec::as_slice) {
            Some([choice]) if choice == "Cancel" => None,
            Some([choice]) => Some(picker.choices.get(choice).cloned().ok_or_else(|| {
                ChatError::InvalidState("Choose a session offered by this picker.".into())
            })?),
            _ => {
                return Err(ChatError::InvalidState(
                    "Choose one session or cancel.".into(),
                ));
            }
        };
        if choice.is_some() {
            self.check_session_switch_except(inner, Some(&picker.request.id))?;
        }
        let mut picker = inner.session_picker.take().expect("checked above");
        picker.request.status = if choice.is_some() {
            RequestStatus::Resolved
        } else {
            RequestStatus::Cancelled
        };
        self.run(
            inner,
            vec![Effect::event(Event::Request {
                request: picker.request,
            })],
        );
        let Some(id) = choice else { return Ok(None) };
        let ids = QueuedEntry::new(Work::Message(UserMessage::default())).ids;
        self.begin_session_switch(inner, SessionTarget::Resume(id), ids)
            .await
            .map(Some)
    }

    pub(super) async fn begin_session_switch(
        self: &Arc<Self>,
        inner: &mut Inner,
        target: SessionTarget,
        ids: SendIds,
    ) -> Result<oneshot::Receiver<Result<(), ChatError>>, ChatError> {
        let current = inner.conversation.snapshot();
        let (completed, result) = oneshot::channel();
        if matches!(&target, SessionTarget::Resume(id) if current.thread.native_session_id.as_ref() == Some(id))
            && inner
                .process
                .as_ref()
                .is_some_and(|process| process.driver.session_opened())
        {
            self.run(
                inner,
                vec![Effect::ControlComplete {
                    message_id: ids.message_id,
                    error: None,
                }],
            );
            let _ = completed.send(Ok(()));
            return Ok(result);
        }
        self.archive_session(inner).await?;
        let archived = match &target {
            SessionTarget::Fresh => None,
            SessionTarget::Resume(id) => self.archived_session(inner, id).await?,
        };
        inner.allow_background_start = false;
        inner.dispatch_queue = false;
        let stopped = self.request_process_stop(Some(inner.generation));
        inner.generation += 1;
        let generation = inner.generation;
        inner.process = None;
        inner.session_switch = Some(SessionSwitch {
            target,
            archived,
            ids,
            staged: Vec::new(),
            completed,
        });
        let session = self.clone();
        tokio::spawn(async move {
            let stopped = if let Some(mut stopped) = stopped {
                matches!(
                    tokio::time::timeout(STOP_GRACE * 3, stopped.wait_for(|done| *done)).await,
                    Ok(Ok(_))
                )
            } else {
                true
            };
            let mut inner = session.inner.lock().await;
            if inner.generation != generation || inner.session_switch.is_none() {
                return;
            }
            if !stopped {
                session.fail_switch(
                    &mut inner,
                    ChatError::InvalidState("The previous provider session did not stop.".into()),
                );
            } else if let Err(error) = session.ensure_process(&mut inner, Start::Switch).await {
                session.fail_switch(&mut inner, error);
            }
        });
        Ok(result)
    }

    async fn archive_session(&self, inner: &mut Inner) -> Result<(), ChatError> {
        let mut snapshot = inner.conversation.snapshot().clone();
        let Some(id) = snapshot
            .thread
            .native_session_id
            .clone()
            .filter(|id| crate::read_source::valid_session_id(id))
        else {
            return Ok(());
        };
        snapshot.deliveries.clear();
        if let Some(store) = &self.store {
            let directory = store.history_path.clone();
            tokio::task::spawn_blocking(move || {
                std::fs::create_dir_all(&directory)?;
                let data = serde_json::to_vec(&snapshot).map_err(std::io::Error::other)?;
                pu_core::private_fs::write_private_file(
                    &directory.join(format!("{id}.json")),
                    &data,
                )
            })
            .await
            .map_err(|error| ChatError::SaveDelivery(error.to_string()))?
            .map_err(|error| ChatError::SaveDelivery(error.to_string()))?;
        } else {
            inner.history.insert(id, snapshot);
        }
        Ok(())
    }

    async fn archived_session(
        &self,
        inner: &mut Inner,
        id: &str,
    ) -> Result<Option<Snapshot>, ChatError> {
        let Some(store) = &self.store else {
            return Ok(inner.history.get(id).cloned());
        };
        let path = store.history_path.join(format!("{id}.json"));
        tokio::task::spawn_blocking(move || {
            let data = match std::fs::read(path) {
                Ok(data) => data,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(ChatError::SaveDelivery(error.to_string())),
            };
            serde_json::from_slice(&data)
                .map(Some)
                .map_err(|error| ChatError::SaveDelivery(error.to_string()))
        })
        .await
        .map_err(|error| ChatError::SaveDelivery(error.to_string()))?
    }

    pub(super) fn fail_switch(&self, inner: &mut Inner, error: ChatError) {
        if let Some(switch) = inner.session_switch.take() {
            self.run(
                inner,
                vec![Effect::ControlComplete {
                    message_id: switch.ids.message_id,
                    error: Some(error.to_string()),
                }],
            );
            let _ = switch.completed.send(Err(error));
        }
    }

    pub(super) async fn handle_switch_line(&self, inner: &mut Inner, effects: Vec<Effect>) -> bool {
        if inner
            .process
            .as_ref()
            .and_then(|process| process.driver.native_cwd())
            .is_some_and(|cwd| !same_worktree(cwd, &self.launch.cwd))
            && inner
                .session_switch
                .as_ref()
                .is_some_and(|switch| matches!(&switch.target, SessionTarget::Resume(_)))
        {
            self.fail_switch(
                inner,
                ChatError::InvalidState("This native session belongs to another worktree.".into()),
            );
            inner.process.take();
            return false;
        }
        let (writes, staged) = effects
            .into_iter()
            .partition(|effect| matches!(effect, Effect::Write(_)));
        let switch = inner.session_switch.as_mut().expect("checked by caller");
        switch.staged.extend(staged);
        self.run(inner, writes);
        let process = inner.process.as_ref().expect("candidate process");
        if process.driver.broken() {
            let error = inner
                .session_switch
                .as_ref()
                .and_then(|switch| {
                    switch.staged.iter().rev().find_map(|effect| match effect {
                        Effect::Event(event) => match event.as_ref() {
                            Event::Item { item } => match &item.body {
                                ItemBody::Notice {
                                    level: NoticeLevel::Error,
                                    text,
                                } => Some(text.clone()),
                                _ => None,
                            },
                            _ => None,
                        },
                        _ => None,
                    })
                })
                .unwrap_or_else(|| "The provider could not open the requested session.".into());
            self.fail_switch(inner, ChatError::InvalidState(error));
            inner.process.take();
            return false;
        }
        if !process.driver.session_opened() {
            return true;
        }
        let mut switch = inner.session_switch.take().expect("checked above");
        match self.commit_switch(inner, &mut switch).await {
            Ok(()) => {
                if let Some(source) = inner
                    .process
                    .as_ref()
                    .and_then(|process| process.driver.goal_source())
                {
                    let (effects, _) = self.read_goal_effects(inner, source, None).await;
                    self.run(inner, effects);
                }
                self.run(
                    inner,
                    vec![Effect::ControlComplete {
                        message_id: switch.ids.message_id,
                        error: None,
                    }],
                );
                let result = self.persist_delivery(inner).await;
                let _ = switch.completed.send(result);
                true
            }
            Err(error) => {
                inner.session_switch = Some(switch);
                self.fail_switch(inner, error);
                // The candidate must exit without normal reopen fallback.
                if let Some(process) = inner.process.take() {
                    drop(process);
                }
                false
            }
        }
    }

    async fn commit_switch(
        &self,
        inner: &mut Inner,
        switch: &mut SessionSwitch,
    ) -> Result<(), ChatError> {
        let process = inner.process.as_ref().expect("candidate process");
        let capabilities = process.driver.capabilities();
        if matches!(switch.target, SessionTarget::Resume(_))
            && process
                .driver
                .native_cwd()
                .is_some_and(|cwd| !same_worktree(cwd, &self.launch.cwd))
        {
            return Err(ChatError::InvalidState(
                "This native session belongs to another worktree.".into(),
            ));
        }
        let thread = switch
            .staged
            .iter()
            .rev()
            .find_map(|effect| {
                let Effect::Event(event) = effect else {
                    return None;
                };
                match event.as_ref() {
                    Event::Thread { thread } if thread.native_session_id.is_some() => {
                        Some(thread.clone())
                    }
                    _ => None,
                }
            })
            .ok_or_else(|| {
                ChatError::InvalidState("The provider did not confirm a session ID.".into())
            })?;
        let id = thread
            .native_session_id
            .as_deref()
            .filter(|id| crate::read_source::valid_session_id(id))
            .ok_or_else(|| {
                ChatError::InvalidState("The provider returned an invalid session ID.".into())
            })?;
        let before = inner.conversation.snapshot().clone();
        match &switch.target {
            SessionTarget::Resume(target) if target != id => {
                return Err(ChatError::InvalidState(
                    "The provider opened a different session than requested.".into(),
                ));
            }
            SessionTarget::Fresh if before.thread.native_session_id.as_deref() == Some(id) => {
                return Err(ChatError::InvalidState(
                    "The provider reused the previous session ID.".into(),
                ));
            }
            _ => {}
        }
        let archived = switch.archived.take();
        let (history, limited) = match &switch.target {
            SessionTarget::Fresh => (Vec::new(), false),
            SessionTarget::Resume(_) if self.launch.kind == DriverKind::Claude => {
                let cwd = self.launch.cwd.clone();
                let id = id.to_owned();
                let env = self.launch.env.clone();
                match tokio::task::spawn_blocking(move || claude_history(&id, &cwd, &env)).await {
                    Ok(Ok(history)) => (history, false),
                    _ if archived.is_some() => (Vec::new(), false),
                    Ok(Err(error)) => return Err(error),
                    Err(error) => return Err(ChatError::InvalidState(error.to_string())),
                }
            }
            SessionTarget::Resume(_) => match switch.staged.iter().find_map(|effect| match effect {
                Effect::NativeHistory { items, limited } => Some((items.clone(), *limited)),
                _ => None,
            }) {
                Some(history) => history,
                None if self.launch.kind == DriverKind::Codex => {
                    return Err(ChatError::InvalidState(
                        "Codex did not return history for this session.".into(),
                    ));
                }
                None => (Vec::new(), false),
            },
        };
        let mut snapshot = archived.unwrap_or_else(|| {
            Conversation::new(&self.agent_id, thread.clone(), capabilities)
                .snapshot()
                .clone()
        });
        snapshot.session.goal = None;
        let append = match native_history_tail(
            &snapshot.items,
            &history,
            self.launch.kind == DriverKind::Codex,
            limited,
        ) {
            Some(append) => append,
            None if self.launch.kind == DriverKind::Codex && (limited || !history.is_empty()) => {
                return Err(ChatError::InvalidState(
                    "The saved transcript cannot be matched to the native Codex history. Open the session in Codex to view its latest history.".into(),
                ));
            }
            None => &[],
        };
        snapshot.items.extend_from_slice(append);
        if self.launch.kind == DriverKind::Codex {
            let notice_id = format!("native-history-limit:{id}");
            let before_removing_notice = snapshot.items.len();
            snapshot.items.retain(|item| item.id != notice_id);
            if limited
                || before_removing_notice != snapshot.items.len()
                || snapshot.items.len() > MAX_TRANSCRIPT_ITEMS
            {
                // The initial page contains the newest items. The notice
                // takes one slot in that same bounded transcript.
                snapshot.items.push(Item::new(
                    notice_id,
                    None,
                    ItemStatus::Completed,
                    ItemBody::Notice {
                        level: NoticeLevel::Info,
                        text: "Earlier Codex history is available in the native session.".into(),
                    },
                ));
            }
        }
        snapshot.retain_latest_items(MAX_TRANSCRIPT_ITEMS);
        snapshot.revision = before.revision;
        snapshot.deliveries.clone_from(&before.deliveries);
        // The mode it was opened in, unless the agent already reported that
        // one. An agent that reports none until it is confirmed keeps the
        // chat showing it.
        let reported = switch.staged.iter().rev().find_map(|effect| match effect {
            Effect::Event(event) => match event.as_ref() {
                Event::SessionInfo { session } => session.current_mode.clone(),
                _ => None,
            },
            _ => None,
        });
        let process = inner.process.as_mut().expect("candidate process");
        if reported.is_some() && reported == process.wanted_mode {
            process.wanted_mode = None;
        }
        let wanted = process.wanted_mode.clone();
        if reported.is_none() && wanted.is_some() {
            snapshot.session.current_mode.clone_from(&wanted);
        }
        let mut selected = Conversation::mirror(snapshot);
        if let Some(window) = &inner.revision_window
            && window.last.saturating_sub(before.revision) <= switch.staged.len() as u64
        {
            let window = window
                .next()
                .map_err(|error| ChatError::SaveDelivery(error.to_string()))?;
            selected.set_revision_floor(window.first);
            inner.revision_window = Some(window);
        }
        for effect in &switch.staged {
            if let Effect::Event(event) = effect
                && !matches!(&**event, Event::Request { request } if pu_core::conversation::is_person_only(&request.id))
            {
                selected.apply(event, chrono::Utc::now().timestamp_millis());
            }
        }
        selected.advance_revision();
        let turn = selected
            .snapshot()
            .turn
            .as_ref()
            .map(|turn| turn.id.clone());
        let previous = std::mem::replace(&mut inner.conversation, selected);
        let previous_turn = inner
            .host_state
            .insert(SESSION_TURN.into(), serde_json::json!(turn));
        let mode = wanted.or_else(|| {
            let session = &inner.conversation.snapshot().session;
            session.current_mode.clone()
        });
        let previous_selection = std::mem::replace(&mut inner.explicit_selection, true);
        if let Err(error) = self.persist_delivery(inner).await {
            inner.conversation = previous;
            match previous_turn {
                Some(turn) => inner.host_state.insert(SESSION_TURN.into(), turn),
                None => inner.host_state.remove(SESSION_TURN),
            };
            inner.explicit_selection = previous_selection;
            return Err(error);
        }
        let selected = inner.conversation.snapshot();
        inner.sent.clear();
        inner.next_open = None;
        inner.recovery = Recovery::for_launch(&self.launch).map(|mut record| {
            record.running = true;
            record.native = Some(id.to_owned());
            record.acknowledged = self.launch.kind != DriverKind::Claude
                || matches!(switch.target, SessionTarget::Resume(_));
            record.prompted = record.acknowledged;
            record.model.clone_from(&selected.session.current_model);
            record.mode = mode;
            record
        });
        self.write_recovery(inner);
        let process = inner.process.as_mut().expect("candidate process");
        process.opened = true;
        process.initialized.send_replace(true);
        let update = Update {
            revision: selected.revision,
            event: Event::SnapshotChanged,
        };
        inner
            .changes
            .applied(&update.event, update.revision, Vec::new());
        inner.recent.clear();
        inner.recent.push_back(update.clone());
        let _ = self.updates.send(update);
        if let Ok(mut summary) = self.summary.lock() {
            *summary = Summary::of(selected);
        }
        (self.on_change)();
        if let Some(changes) = self.trigger_changes.get() {
            let _ = changes.try_send(());
        }
        // Asked in the session that was here before.
        self.withdraw_unseen(inner);
        Ok(())
    }
}

fn same_worktree(left: &str, right: &str) -> bool {
    left == right
        || pu_core::canon::canonicalize(left)
            .ok()
            .zip(pu_core::canon::canonicalize(right).ok())
            .is_some_and(|(left, right)| left == right)
}

fn native_history_tail<'a>(
    previous: &[Item],
    native: &'a [Item],
    codex: bool,
    limited: bool,
) -> Option<&'a [Item]> {
    if previous.is_empty() {
        return Some(native);
    }
    fn content(item: &Item) -> Option<(bool, &str)> {
        match &item.body {
            ItemBody::UserMessage { text, .. } => Some((true, text)),
            ItemBody::AssistantMessage { text } => Some((false, text)),
            _ => None,
        }
    }
    if codex {
        let checkpoint = previous.iter().rev().find(|item| content(item).is_some())?;
        let mut matching = native.iter().enumerate().filter(|(_, item)| {
            unscoped_item_id(&item.id) == unscoped_item_id(&checkpoint.id)
                && content(item) == content(checkpoint)
        });
        if let Some((index, _)) = matching.next() {
            return matching.next().is_none().then_some(&native[index + 1..]);
        }
        if limited {
            // Matching text elsewhere in a bounded window does not prove that
            // the archived checkpoint is in that window.
            return None;
        }
    }
    // UI-generated IDs differ from some provider IDs. For complete history,
    // an ordered message match can establish the checkpoint when unique.
    let last: Vec<_> = previous.iter().filter_map(content).rev().take(2).collect();
    let mut checkpoints = native
        .iter()
        .enumerate()
        .filter_map(|(index, item)| content(item).map(|message| (index, message)));
    let mut prior = None;
    let mut cut = None;
    for (index, message) in checkpoints.by_ref() {
        if last.first() == Some(&message)
            && last.get(1).is_none_or(|second| Some(*second) == prior)
            && cut.replace(index + 1).is_some()
        {
            return None;
        }
        prior = Some(message);
    }
    cut.map(|cut| &native[cut..])
}

fn unscoped_item_id(id: &str) -> &str {
    id.split_once(':').map_or(id, |(_, native)| native)
}

/// The history of a Claude session a chat resumes: the session it opened,
/// or for a fork its source, through the assistant message it was cut at
/// (`--resume-session-at`). Claude replays none of it over stream-json, so
/// the host reads it from the transcript.
pub(super) fn claude_resumed_history(
    session_id: &str,
    native_at: Option<&str>,
    cwd: &str,
    env: &[(String, String)],
) -> Result<Vec<Item>, ChatError> {
    let mut items = claude_history(session_id, cwd, env)?;
    if let Some(at) = native_at {
        // `history:<session>:<uuid>`, or `…:<uuid>:<block>` for a message
        // made of content blocks.
        let (whole, block) = (format!(":{at}"), format!(":{at}:"));
        let end = items
            .iter()
            .rposition(|item| item.id.ends_with(&whole) || item.id.contains(&block))
            .ok_or_else(|| {
                ChatError::InvalidState("The fork point is not in the Claude session.".into())
            })?;
        items.truncate(end + 1);
    }
    Ok(items)
}

fn claude_history(
    id: &str,
    cwd: &str,
    env: &[(String, String)],
) -> Result<Vec<pu_core::conversation::Item>, ChatError> {
    use pu_core::conversation::ToolCategory;
    use pu_core::read::RecordKind;

    let transcript = crate::read_source::resolve_exact(Runtime::Claude, id, cwd, env)
        .and_then(|binding| crate::read_source::read_jsonl(&binding))
        .map_err(|error| {
            ChatError::InvalidState(format!(
                "Could not read the Claude session history: {error}"
            ))
        })?;
    let mut items: Vec<Item> = Vec::new();
    let mut tool_calls = BTreeMap::new();
    let mut turn_id = None;
    for record in transcript.records {
        let item_id = format!("history:{id}:{}", record.id);
        let body = match record.kind {
            RecordKind::User => {
                let text = record.text;
                // The daemon's sender context rides along as its own text
                // block for the model; it was never part of what was said.
                if text.starts_with("<local-command-caveat>")
                    || text.starts_with(pu_core::conversation::input::SENDER_CONTEXT_PREFIX)
                {
                    continue;
                }
                turn_id = Some(item_id.clone());
                ItemBody::UserMessage {
                    text,
                    attachments: None,
                    mentions: None,
                    rewind: None,
                    review: None,
                }
            }
            RecordKind::Assistant => ItemBody::AssistantMessage { text: record.text },
            RecordKind::ToolCall => {
                if let Some(tool_id) = record.tool_call_id {
                    tool_calls.insert(tool_id, items.len());
                }
                let name = record.tool_name.unwrap_or_else(|| "Tool".into());
                ItemBody::Tool {
                    title: name.clone(),
                    name,
                    category: ToolCategory::Other,
                    input: record.text,
                    output: String::new(),
                }
            }
            RecordKind::ToolResult => {
                if let Some(index) = record.tool_call_id.and_then(|id| tool_calls.get(&id))
                    && let Some(item) = items.get_mut(*index)
                    && let ItemBody::Tool { output, .. } = &mut item.body
                {
                    *output = record.text;
                    if record.is_error == Some(true) {
                        item.status = ItemStatus::Failed;
                    }
                }
                continue;
            }
            RecordKind::Notice => ItemBody::Notice {
                level: NoticeLevel::Info,
                text: record.text,
            },
            RecordKind::Terminal => continue,
        };
        items.push(Item::new(
            item_id,
            turn_id.clone(),
            ItemStatus::Completed,
            body,
        ));
    }
    Ok(items)
}

#[cfg(all(test, unix))]
pub(super) mod tests {
    use super::*;

    /// LIVE through the daemon (`claude-live-verify.md`): `list_sessions`,
    /// `open_session` on the listed session, what the opened chat showed, and
    /// a turn in it; with the Claude transcript `open_session` read.
    const LIVE_OPEN: &str =
        include_str!("../../pu-core/tests/fixtures/conversation/live/claude-daemon-open.ndjson");
    const LIVE_OPEN_TRANSCRIPT: &str = include_str!(
        "../../pu-core/tests/fixtures/conversation/live/claude-daemon-open-transcript.jsonl"
    );

    #[test]
    fn given_the_live_open_session_capture_should_read_back_what_the_opened_chat_showed() {
        // given: the capture, and the transcript where Claude keeps the session
        let lines: Vec<serde_json::Value> = LIVE_OPEN
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let call = |name: &str| {
            lines
                .iter()
                .find(|line| line["call"] == name)
                .unwrap_or_else(|| panic!("no {name} call"))
        };
        let listed = call("listed")["sessions"].as_array().unwrap();
        assert_eq!(listed.len(), 1);
        let id = listed[0]["id"].as_str().unwrap();
        let opened = lines
            .iter()
            .find(|line| line["action"]["type"] == "open_session")
            .unwrap();
        assert_eq!(
            opened["action"]["session_id"], id,
            "opens the listed session"
        );
        let argv: Vec<&str> = call("launch")["argv"]
            .as_array()
            .unwrap()
            .iter()
            .map(|arg| arg.as_str().unwrap())
            .collect();
        let resume = argv.iter().position(|arg| *arg == "--resume").unwrap();
        assert_eq!(argv[resume + 1], id, "Claude resumes that session");
        let shown: Vec<&str> = call("opened")["user_messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|text| text.as_str().unwrap())
            .collect();
        let config = tempfile::tempdir().unwrap();
        let projects = config.path().join("projects").join("-work");
        std::fs::create_dir_all(&projects).unwrap();
        std::fs::write(projects.join(format!("{id}.jsonl")), LIVE_OPEN_TRANSCRIPT).unwrap();
        let env = vec![
            ("HOME".to_owned(), "/home/user".to_owned()),
            (
                "CLAUDE_CONFIG_DIR".to_owned(),
                config.path().to_string_lossy().into_owned(),
            ),
        ];

        // when
        let items = claude_resumed_history(id, None, "/work", &env).unwrap();

        // then: the host reads back exactly what the opened chat showed
        let said: Vec<&str> = items
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::UserMessage { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(said, shown);
        let question = "A bat and a ball cost $1.10 in total. The bat costs $1.00 more than \
                        the ball. How much does the ball cost? Answer in one sentence.";
        assert_eq!(said, ["Reply with just the word ok", question, question]);
        let replies: Vec<&str> = items
            .iter()
            .filter_map(|item| match &item.body {
                ItemBody::AssistantMessage { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(replies.first(), Some(&"ok"));
        assert_eq!(replies.len(), 3, "{replies:?}");
        assert!(replies[1..].iter().all(|reply| reply.contains("$0.05")));

        // and Claude itself resumed it: asked what came before, it knew
        let recall = lines
            .iter()
            .find(|line| line["call"] == "api_request")
            .unwrap();
        assert!(
            recall["last_user"]
                .as_str()
                .unwrap()
                .contains("what was my previous question about")
        );
        assert!(
            recall["reply"]["text"]
                .as_str()
                .unwrap()
                .to_lowercase()
                .contains("bat")
        );
    }

    #[test]
    fn given_a_claude_fork_should_copy_its_source_history_through_the_fork_point() {
        // given: a Claude session on disk with two exchanges
        let config = tempfile::tempdir().unwrap();
        let cwd = "/work/project";
        let folder: String = cwd
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let dir = config.path().join("projects").join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        let source = "11111111-1111-4111-8111-111111111111";
        let record = |uuid: &str, parent: Option<&str>, kind: &str, content: serde_json::Value| {
            serde_json::json!({"type": kind, "uuid": uuid, "parentUuid": parent, "cwd": cwd,
                "sessionId": source, "message": {"role": kind, "content": content}})
            .to_string()
        };
        let text = |t: &str| serde_json::json!([{"type": "text", "text": t}]);
        let lines = [
            record("u1", None, "user", "Say hi".into()),
            record("a1", Some("u1"), "assistant", text("hi")),
            // As the daemon sends it: the message, then its sender context,
            // which is for the model, not the transcript.
            record(
                "u2",
                Some("a1"),
                "user",
                serde_json::json!([{"type": "text", "text": "Say bye"}, {"type": "text",
                    "text": "PurePoint sender context (informational): {\"source\":\"cli\"}"}]),
            ),
            record("a2", Some("u2"), "assistant", text("bye")),
        ];
        std::fs::write(dir.join(format!("{source}.jsonl")), lines.join("\n") + "\n").unwrap();
        let env = vec![
            ("HOME".to_owned(), "/home/user".to_owned()),
            (
                "CLAUDE_CONFIG_DIR".to_owned(),
                config.path().to_string_lossy().into_owned(),
            ),
        ];
        let texts = |items: Vec<Item>| -> Vec<String> {
            items
                .into_iter()
                .filter_map(|item| match item.body {
                    ItemBody::UserMessage { text, .. } | ItemBody::AssistantMessage { text } => {
                        Some(text)
                    }
                    _ => None,
                })
                .collect()
        };

        // then: a whole fork copies everything, a cut one stops at its point
        let whole = claude_resumed_history(source, None, cwd, &env).unwrap();
        assert_eq!(texts(whole), ["Say hi", "hi", "Say bye", "bye"]);
        let cut = claude_resumed_history(source, Some("a1"), cwd, &env).unwrap();
        assert_eq!(texts(cut), ["Say hi", "hi"]);
        assert!(claude_resumed_history(source, Some("missing"), cwd, &env).is_err());
    }
    use serde_json::json;

    /// A stand-in Codex that keeps its sessions by number.
    pub(crate) const CODEX: &str = r#"
count_file="$PWD/count"
count=0
if [ -f "$count_file" ]; then read -r count < "$count_file"; fi
count=$((count + 1))
printf '%s\n' "$count" > "$count_file"
while IFS= read -r frame; do
    printf '%s\n' "$frame" >> "$PWD/frames"
    id=$(printf '%s\n' "$frame" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
    case "$frame" in
        *'"method":"initialize"'*) printf '{"id":%s,"result":{}}\n' "$id" ;;
        *'"method":"thread/start"'*)
            if [ ! -f "$PWD/hold-candidate" ]; then
                printf '{"id":%s,"result":{"thread":{"id":"native-%s"}}}\n' "$id" "$count"
            fi
            ;;
        *'"method":"thread/name/set"'*) printf '{"id":%s,"result":{}}\n' "$id" ;;
        *'"method":"thread/read"'*'native-1'*)
            printf '{"id":%s,"result":{"thread":{"id":"native-1","cwd":"%s"}}}\n' "$id" "$PWD"
            ;;
        *'"method":"thread/read"'*)
            printf '{"id":%s,"error":{"message":"Unknown thread"}}\n' "$id"
            ;;
        *'"method":"thread/resume"'*'native-1'*)
            printf '{"id":%s,"result":{"thread":{"id":"native-1","turns":[{"id":"original","items":[{"id":"u","type":"userMessage","content":[{"type":"text","text":"first"}]},{"id":"a","type":"agentMessage","text":"first response"}]}]}}}\n' "$id"
            ;;
        *'"method":"thread/resume"'*'native-2'*)
            printf '{"id":%s,"result":{"thread":{"id":"native-2","turns":[]}}}\n' "$id"
            ;;
        *'"method":"thread/resume"'*)
            printf '{"id":%s,"error":{"message":"Unknown thread"}}\n' "$id"
            ;;
        *'"method":"thread/list"'*)
            printf '{"id":%s,"result":{"data":[{"id":"native-1","cwd":"%s","name":"First"},{"id":"foreign","cwd":"/elsewhere","name":"Outside"}]}}\n' "$id" "$PWD"
            ;;
        *'"method":"turn/start"'*'"text":"hold"'*)
            printf '{"id":%s,"result":{"turn":{"id":"active"}}}\n' "$id"
            printf '%s\n' '{"method":"turn/started","params":{"turn":{"id":"active"}}}'
            printf '%s\n' '{"id":7,"method":"item/commandExecution/requestApproval","params":{"turnId":"active","itemId":"tool","command":"true"}}'
            ;;
        *'"method":"turn/start"'*)
            printf '{"id":%s,"result":{"turn":{"id":"original"}}}\n' "$id"
            printf '%s\n' '{"method":"turn/started","params":{"turn":{"id":"original"}}}'
            printf '%s\n' '{"method":"item/completed","params":{"item":{"id":"a","type":"agentMessage","text":"first response"}}}'
            printf '%s\n' '{"method":"turn/completed","params":{"turn":{"id":"original","status":"completed"}}}'
            ;;
        *'"method":"turn/interrupt"'*)
            printf '{"id":%s,"result":{}}\n' "$id"
            printf '%s\n' '{"method":"turn/completed","params":{"turn":{"id":"active","status":"interrupted"}}}'
            ;;
    esac
done
"#;

    fn fixture(path: &Path, stored: Option<StoredConversation>) -> Arc<ChatSession> {
        let store = path.join("chat.json");
        let cwd = path.to_string_lossy().into_owned();
        ChatSession::from_store(
            "agent",
            &cwd,
            Launch {
                started_by: Vec::new(),
                access: Default::default(),
                kind: DriverKind::Codex,
                command: "sh".into(),
                project_program: false,
                args: vec!["-c".into(), CODEX.into()],
                cwd: cwd.clone(),
                env: vec![("PATH".into(), "/usr/bin:/bin".into())],
                env_remove: Vec::new(),
                permission: PermissionMode::AgentDefault,
                codex_sandbox: None,
                model: None,
                session_id: None,
                version: None,
                version_note: None,
                remote_control: None,
                allow_safety_checks: false,
                known_agent: None,
                launch_notes: Vec::new(),
                workspace_context: None,
                tools: None,
                origin: None,
                host_capabilities: Default::default(),
                idle_stop: Some(super::IDLE_STOP),
                disclaim: false,
            },
            stored,
            Some(store),
            Arc::new(|| {}),
            None,
        )
    }

    async fn until(chat: &ChatSession, done: impl Fn(&Snapshot) -> bool) -> Snapshot {
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let snapshot = chat.snapshot().await;
                if done(&snapshot) {
                    return snapshot;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("fixture did not settle")
    }

    #[tokio::test]
    async fn given_a_native_list_reply_should_fence_admission_until_picker_publication() {
        let dir = tempfile::tempdir().unwrap();
        let chat = fixture(dir.path(), None);
        let (response, received) = oneshot::channel();
        let (generation, request_id) = {
            let mut inner = chat.inner.lock().await;
            let generation = inner.generation;
            let request_id = "first-list".to_owned();
            inner.native_list = Some(SessionListReply {
                request_id: request_id.clone(),
                generation,
                response: Some(response),
            });
            chat.run(
                &mut inner,
                vec![Effect::NativeSessions {
                    request_id: request_id.clone(),
                    result: Ok(vec![NativeSession {
                        id: "native-1".into(),
                        cwd: chat.launch.cwd.clone(),
                        label: "First".into(),
                        updated_at_ms: None,
                        created_at_ms: None,
                    }]),
                }],
            );
            (generation, request_id)
        };
        // The native reply has arrived. The picker task is held at the
        // publication boundary while regular admissions race it.
        let sessions = received.await.unwrap();
        assert!(chat.send("ordinary racing send").await.is_err());
        assert!(chat.send("/new").await.is_err());
        assert!(chat.send("/resume").await.is_err());

        let mut inner = chat.inner.lock().await;
        chat.complete_session_picker(&mut inner, &request_id, generation, sessions)
            .unwrap();
        assert_eq!(inner.conversation.snapshot().requests.len(), 1);
        let (response, _reply) = oneshot::channel();
        inner.generation += 1;
        inner.native_list = Some(SessionListReply {
            request_id: "next-list".into(),
            generation: inner.generation,
            response: Some(response),
        });
        assert!(
            chat.complete_session_picker(&mut inner, &request_id, generation, Ok(Vec::new()))
                .is_err()
        );
        assert_eq!(inner.native_list.as_ref().unwrap().request_id, "next-list");
    }

    #[tokio::test]
    async fn given_a_list_sessions_action_should_return_this_worktrees_sessions_and_stop_the_lister()
     {
        // given: no process runs yet
        let dir = tempfile::tempdir().unwrap();
        let chat = fixture(dir.path(), None);

        // when
        let sessions = chat.list_native_sessions().await.unwrap();

        // then: the session from another directory is left out, and the
        // listing-only process and its fence are gone
        let ids: Vec<&str> = sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["native-1"]);
        assert_eq!(sessions[0].label, "First");
        let inner = chat.inner.lock().await;
        assert!(inner.native_list.is_none());
        assert!(inner.process.is_none());
        drop(inner);
        assert!(chat.send("first").await.is_ok(), "sending works again");
    }

    /// It never opens the chat's session, so it does not say that the agent
    /// can: a restored chat has the ID of one from before.
    #[tokio::test]
    async fn given_a_process_that_only_lists_sessions_should_not_count_as_an_open_one() {
        let dir = tempfile::tempdir().unwrap();
        let chat = fixture(dir.path(), None);
        chat.send("first").await.unwrap();
        until(&chat, |snapshot| {
            snapshot
                .turn
                .as_ref()
                .is_some_and(|turn| turn.status == TurnStatus::Completed)
        })
        .await;
        assert!(chat.open_model().await.is_some());
        chat.stop().await;
        assert!(chat.open_model().await.is_none());

        let mut ready = {
            let mut inner = chat.inner.lock().await;
            chat.ensure_process(&mut inner, Start::List).await.unwrap();
            inner.process.as_ref().unwrap().initialized.subscribe()
        };
        tokio::time::timeout(Duration::from_secs(8), ready.wait_for(|ready| *ready))
            .await
            .expect("the lister did not start")
            .unwrap();

        let saved = chat.snapshot().await.thread.native_session_id;
        assert_eq!(saved.as_deref(), Some("native-1"));
        assert!(chat.open_model().await.is_none());
    }

    #[tokio::test]
    async fn given_a_scoped_resume_picker_should_reload_the_exact_session_and_no_other_history() {
        let dir = tempfile::tempdir().unwrap();
        let chat = fixture(dir.path(), None);
        chat.send("first").await.unwrap();
        let original = until(&chat, |snapshot| {
            snapshot
                .turn
                .as_ref()
                .is_some_and(|turn| turn.status == TurnStatus::Completed)
        })
        .await;
        assert_eq!(
            original.thread.native_session_id.as_deref(),
            Some("native-1")
        );

        chat.send("/new").await.unwrap();
        let fresh = chat.snapshot().await;
        assert_eq!(fresh.thread.native_session_id.as_deref(), Some("native-2"));
        assert!(fresh.items.is_empty());
        assert!(
            chat.submit_message_bound(
                UserMessage {
                    text: "from a composer with no native ID".into(),
                    ..Default::default()
                },
                Some(""),
            )
            .await
            .is_err()
        );
        {
            let inner = chat.inner.lock().await;
            assert!(ChatSession::check_expected_session(&inner, None).is_ok());
        }
        assert!(
            chat.updates_since(original.revision, false, usize::MAX)
                .await
                .is_none()
        );
        chat.stop().await;
        drop(chat);

        let stored =
            StoredConversation::decode(&std::fs::read(dir.path().join("chat.json")).unwrap())
                .unwrap();
        let chat = fixture(dir.path(), Some(stored));
        chat.send("/resume").await.unwrap();
        let snapshot = chat.snapshot().await;
        let request = &snapshot.requests[0];
        let choices: Vec<_> = request.questions[0]
            .options
            .iter()
            .map(|option| option.label.clone())
            .collect();
        assert_eq!(choices, ["First (native-1)", "Cancel"]);
        let choose = Decision {
            answers: BTreeMap::from([("session".into(), vec![choices[0].clone()])]),
            ..Default::default()
        };
        chat.respond(&request.id, &choose).await.unwrap();
        let resumed = chat.snapshot().await;
        assert_eq!(
            resumed.thread.native_session_id.as_deref(),
            Some("native-1")
        );
        assert_eq!(resumed.items, original.items);
        assert!(chat.respond(&request.id, &choose).await.is_err());
        assert!(chat.send("/resume absent").await.is_err());
        assert_eq!(
            chat.snapshot().await.thread.native_session_id,
            resumed.thread.native_session_id
        );
        let messages = std::fs::read_to_string(dir.path().join("frames")).unwrap();
        assert_eq!(
            messages
                .lines()
                .filter(|line| line.contains("\"method\":\"turn/start\""))
                .count(),
            1
        );
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_a_durable_empty_codex_selection_should_ignore_a_stale_recovery_record() {
        let dir = tempfile::tempdir().unwrap();
        let chat = fixture(dir.path(), None);
        chat.send("original").await.unwrap();
        until(&chat, |snapshot| {
            snapshot
                .turn
                .as_ref()
                .is_some_and(|turn| turn.status == TurnStatus::Completed)
        })
        .await;
        let recovery = chat.store.as_ref().unwrap().recovery_path.clone();
        let original_record = std::fs::read(&recovery).unwrap();
        chat.send("/new").await.unwrap();
        assert_eq!(
            chat.snapshot().await.thread.native_session_id.as_deref(),
            Some("native-2")
        );
        chat.stop().await;
        drop(chat);
        std::fs::write(recovery, original_record).unwrap();
        let stored =
            StoredConversation::decode(&std::fs::read(dir.path().join("chat.json")).unwrap())
                .unwrap();
        let chat = fixture(dir.path(), Some(stored));
        chat.send("first in empty session").await.unwrap();
        let snapshot = until(&chat, |snapshot| {
            snapshot
                .turn
                .as_ref()
                .is_some_and(|turn| turn.status == TurnStatus::Completed)
        })
        .await;
        assert_eq!(
            snapshot.thread.native_session_id.as_deref(),
            Some("native-2")
        );
        assert!(snapshot.items.iter().any(|item| matches!(&item.body,
            ItemBody::UserMessage { text, .. } if text == "first in empty session")));
        let frames = std::fs::read_to_string(dir.path().join("frames")).unwrap();
        assert!(frames.lines().any(|line| {
            let frame: serde_json::Value = serde_json::from_str(line).unwrap();
            frame["method"] == "thread/resume" && frame["params"]["threadId"] == "native-2"
        }));
        chat.stop().await;
    }

    #[tokio::test]
    async fn given_a_stop_while_switching_should_cancel_the_waiting_provider_start() {
        let dir = tempfile::tempdir().unwrap();
        let chat = fixture(dir.path(), None);
        let (stop, stop_requested) = oneshot::channel();
        let (done, exited) = watch::channel(false);
        let completion = {
            let mut inner = chat.inner.lock().await;
            *chat.control.lock().unwrap() = Some(Control {
                generation: inner.generation,
                stop: Some(stop),
                done: exited,
            });
            let ids = QueuedEntry::new(Work::Message(UserMessage::default())).ids;
            chat.begin_session_switch(&mut inner, SessionTarget::Fresh, ids)
                .await
                .unwrap()
        };
        stop_requested.await.unwrap();
        let stopper = tokio::spawn({
            let chat = chat.clone();
            async move { chat.stop().await }
        });
        assert!(completion.await.unwrap().is_err());
        assert!(!stopper.is_finished());
        done.send_replace(true);
        stopper.await.unwrap();
        assert!(chat.inner.lock().await.process.is_none());
        assert!(!dir.path().join("frames").exists());
    }

    #[tokio::test]
    async fn given_a_started_switch_cancelled_by_stop_should_fence_its_already_read_reply() {
        let dir = tempfile::tempdir().unwrap();
        let chat = fixture(dir.path(), None);
        chat.send("original").await.unwrap();
        let original = until(&chat, |snapshot| {
            snapshot
                .turn
                .as_ref()
                .is_some_and(|turn| turn.status == TurnStatus::Completed)
        })
        .await;
        std::fs::write(dir.path().join("hold-candidate"), "").unwrap();
        let switch = tokio::spawn({
            let chat = chat.clone();
            async move {
                chat.submit_tracked_bound(
                    "cancelled-switch",
                    "new".into(),
                    UserMessage {
                        text: "/new".into(),
                        ..Default::default()
                    },
                    SubmitMode::Fifo,
                    Some("native-1"),
                )
                .await
            }
        });
        let frame = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let written = std::fs::read_to_string(dir.path().join("frames")).unwrap();
                if let Some(request) = written
                    .lines()
                    .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                    .filter(|frame| frame["method"] == "thread/start")
                    .nth(1)
                {
                    break serde_json::to_vec(&json!({
                        "id": request["id"], "result": { "thread": {"id": "native-late"} }
                    }))
                    .unwrap();
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let (stop, stopped) = oneshot::channel();
        let (done, exited) = watch::channel(false);
        // Hold actual process termination so it cannot mask frame admission.
        let mut control = {
            let mut held = chat.control.lock().unwrap();
            let generation = held.as_ref().unwrap().generation;
            held.replace(Control {
                generation,
                stop: Some(stop),
                done: exited,
            })
            .unwrap()
        };
        let (read, is_read) = oneshot::channel();
        let (deliver, may_deliver) = oneshot::channel();
        let late_frame = tokio::spawn({
            let chat = chat.clone();
            let generation = control.generation;
            async move {
                read.send(()).unwrap();
                may_deliver.await.unwrap();
                let mut failed_open = false;
                chat.handle_line(generation, &frame, &mut failed_open, true)
                    .await
            }
        });
        is_read.await.unwrap();
        let stopper = tokio::spawn({
            let chat = chat.clone();
            async move { chat.stop().await }
        });
        stopped.await.unwrap();
        let receipt = switch.await.unwrap().unwrap();
        assert_eq!(receipt.state, DeliveryState::Failed);
        let cancelled = chat.snapshot().await;
        assert_eq!(
            cancelled.thread.native_session_id,
            original.thread.native_session_id
        );
        assert_eq!(cancelled.items, original.items);
        deliver.send(()).unwrap();
        let accepted = late_frame.await.unwrap();
        assert_eq!(chat.snapshot().await, cancelled);
        assert!(!accepted);
        done.send_replace(true);
        stopper.await.unwrap();
        let _ = control.stop.take().unwrap().send(());
        tokio::time::timeout(Duration::from_secs(5), control.done.wait_for(|done| *done))
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn given_a_failed_first_control_save_should_settle_its_receipt_without_starting() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.json");
        std::fs::create_dir(&path).unwrap();
        let chat = fixture(dir.path(), None);
        let message = UserMessage {
            text: "/new".into(),
            ..Default::default()
        };
        assert!(matches!(
            chat.submit_tracked_bound(
                "new",
                "same".into(),
                message.clone(),
                SubmitMode::Fifo,
                None
            )
            .await,
            Err(ChatError::SaveDelivery(_))
        ));
        let failed = &chat.snapshot().await.deliveries["new"];
        assert_eq!(failed.state, DeliveryState::Failed);
        std::fs::remove_dir(&path).unwrap();
        // The writer may have attempted the terminal revision while the
        // fixture was still blocked. A later flush writes that receipt.
        let store = chat.store.as_ref().unwrap();
        store.latest.send_modify(|_| {});
        let revision = chat.snapshot().await.revision;
        tokio::time::timeout(
            Duration::from_secs(2),
            store
                .saved
                .clone()
                .wait_for(|state| state.revision >= revision),
        )
        .await
        .unwrap()
        .unwrap();
        let receipt = chat
            .submit_tracked_bound("new", "same".into(), message, SubmitMode::Fifo, None)
            .await
            .unwrap();
        assert_eq!(receipt.state, DeliveryState::Failed);
        assert!(!dir.path().join("frames").exists());
    }

    #[tokio::test]
    async fn given_held_input_and_approval_should_refuse_switch_and_fence_stale_requests() {
        let dir = tempfile::tempdir().unwrap();
        let chat = fixture(dir.path(), None);
        chat.send("hold").await.unwrap();
        let waiting = until(&chat, |snapshot| !snapshot.requests.is_empty()).await;
        let approval = &waiting.requests[0];
        chat.send("only in the old session").await.unwrap();
        let queued = chat.snapshot().await.queued[0].id.clone();
        assert!(chat.send("/new").await.is_err());
        chat.unqueue(&queued).await.unwrap();
        assert!(chat.send("/resume native-2").await.is_err());
        chat.interrupt().await.unwrap();
        until(&chat, |snapshot| {
            !snapshot.is_running() && snapshot.requests.is_empty()
        })
        .await;

        let tracked = chat
            .submit_tracked_bound(
                "switch",
                "new".into(),
                UserMessage {
                    text: "/new".into(),
                    ..Default::default()
                },
                SubmitMode::Fifo,
                Some("native-1"),
            )
            .await
            .unwrap();
        assert_eq!(tracked.state, DeliveryState::Completed);
        let decision: Decision = serde_json::from_value(json!({"option_id":"accept"})).unwrap();
        assert!(chat.respond(&approval.id, &decision).await.is_err());
        let stale = chat
            .submit_message_bound(
                UserMessage {
                    text: "stale".into(),
                    ..Default::default()
                },
                Some("native-1"),
            )
            .await;
        assert!(stale.is_err());
        let frames = std::fs::read_to_string(dir.path().join("frames")).unwrap();
        assert!(!frames.contains("only in the old session"));
        assert!(!frames.contains("stale"));
        chat.stop().await;
    }
}
