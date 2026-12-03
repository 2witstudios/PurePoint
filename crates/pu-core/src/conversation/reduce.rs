//! Folds [`Event`]s into a [`Snapshot`].

use std::collections::HashMap;

use super::{
    CONVERSATION_SCHEMA_VERSION, Capabilities, Event, Item, ItemBody, ItemStatus, RequestStatus,
    Snapshot, Thread, Turn, TurnStatus,
};

/// Oldest items are dropped past this count so one long session cannot grow
/// the daemon without bound.
const MAX_ITEMS: usize = 5_000;
/// Per-item cap on streamed text and output.
const MAX_TEXT_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Conversation {
    snapshot: Snapshot,
    index: HashMap<String, usize>,
}

impl Conversation {
    pub fn new(agent_id: &str, thread: Thread, capabilities: Capabilities) -> Self {
        Self::from_snapshot(Snapshot {
            schema_version: CONVERSATION_SCHEMA_VERSION,
            agent_id: agent_id.to_owned(),
            revision: 0,
            thread,
            capabilities,
            turn: None,
            items: Vec::new(),
            requests: Vec::new(),
            session: Default::default(),
            queued: Vec::new(),
            queued_total: None,
            deliveries: Default::default(),
            omitted_items: 0,
        })
    }

    /// Continue from a stored snapshot. Nothing was running when it was
    /// stored as far as a new process can know, so open work is closed.
    pub fn from_snapshot(mut snapshot: Snapshot) -> Self {
        if let Some(turn) = snapshot.turn.as_mut()
            && turn.status == TurnStatus::Running
        {
            turn.status = TurnStatus::Interrupted;
        }
        for delivery in snapshot.deliveries.values_mut() {
            if delivery.state == super::DeliveryState::Queued
                && delivery.steer_outcome == Some(super::SteerOutcome::Pending)
            {
                delivery.steer_outcome = Some(super::SteerOutcome::QueuedForNextTurn);
            }
            if matches!(
                delivery.state,
                super::DeliveryState::Starting | super::DeliveryState::Accepted
            ) {
                if !snapshot
                    .items
                    .iter()
                    .any(|item| item.id == delivery.message_id)
                    && let Some(queued) = snapshot
                        .queued
                        .iter()
                        .find(|queued| queued.id == delivery.message_id)
                {
                    let mut item = Item::new(
                        &delivery.message_id,
                        Some(delivery.effective_turn_id().to_owned()),
                        ItemStatus::Completed,
                        ItemBody::UserMessage {
                            text: queued.text.clone(),
                            attachments: None,
                            mentions: None,
                        },
                    );
                    item.sender.clone_from(&queued.sender);
                    snapshot.items.push(item);
                }
                delivery.state = super::DeliveryState::Uncertain;
                if delivery.steer_outcome == Some(super::SteerOutcome::Pending) {
                    delivery.steer_outcome = Some(super::SteerOutcome::Uncertain);
                }
                delivery.error =
                    Some("The daemon restarted before the outcome was recorded.".into());
            }
        }
        for item in &mut snapshot.items {
            if item.status == ItemStatus::Running {
                item.status = ItemStatus::Cancelled;
            }
        }
        snapshot.requests.clear();
        let mut conversation = Self {
            snapshot,
            index: HashMap::new(),
        };
        conversation.reindex();
        conversation
    }

    /// Keep only the queued messages `keep` accepts. For a host restoring a
    /// conversation whose agent process, and with it the agent's own queue,
    /// is gone.
    pub fn retain_queued(&mut self, keep: impl FnMut(&crate::conversation::QueuedMessage) -> bool) {
        self.snapshot.queued.retain(keep);
    }

    /// Follow a live conversation from a snapshot of it, changing nothing.
    pub fn mirror(snapshot: Snapshot) -> Self {
        let mut conversation = Self {
            snapshot,
            index: HashMap::new(),
        };
        conversation.reindex();
        conversation
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    /// Record a snapshot change that has no corresponding stream event.
    pub fn advance_revision(&mut self) {
        self.snapshot.revision += 1;
    }

    /// Move into a revision range reserved by the daemon.
    pub fn set_revision_floor(&mut self, first: u64) {
        self.snapshot.revision = self.snapshot.revision.max(first);
    }

    pub fn set_capabilities(&mut self, capabilities: Capabilities) {
        self.snapshot.capabilities = capabilities;
    }

    fn reindex(&mut self) {
        self.index = self
            .snapshot
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| (item.id.clone(), i))
            .collect();
    }

    /// The event as [`apply`](Self::apply) stores it: an item carries the
    /// times it started and ended, from the driver, the copy already held, or
    /// `now_ms`, in that order. Publish this, not the driver's event, so
    /// clients hold the daemon's times.
    pub fn stamp(&self, event: Event, now_ms: i64) -> Event {
        match event {
            Event::Item { item } => Event::Item {
                item: self.stamped(item, now_ms),
            },
            Event::TurnStarted {
                turn_id,
                started_at_ms,
            } => Event::TurnStarted {
                turn_id,
                started_at_ms: started_at_ms.or(Some(now_ms)),
            },
            Event::TurnEnded {
                turn_id,
                status,
                ended_at_ms,
                error,
                failure,
                retry_at_ms,
                usage,
                stop_reason,
            } => Event::TurnEnded {
                stop_reason,
                turn_id,
                status,
                ended_at_ms: ended_at_ms.or(Some(now_ms)),
                error,
                failure,
                retry_at_ms,
                usage,
            },
            other => other,
        }
    }

    fn stamped(&self, mut item: Item, now_ms: i64) -> Item {
        let held = self.index.get(&item.id).map(|&i| &self.snapshot.items[i]);
        if item.sender.is_none() {
            item.sender = held.and_then(|item| item.sender.clone());
        }
        if item.started_at_ms.is_none() {
            item.started_at_ms = Some(held.and_then(|h| h.started_at_ms).unwrap_or(now_ms));
        }
        if item.status != ItemStatus::Running && item.ended_at_ms.is_none() {
            item.ended_at_ms = Some(held.and_then(|h| h.ended_at_ms).unwrap_or(now_ms));
        }
        item
    }

    /// Apply one event. Returns false when it changed nothing, so callers
    /// need not publish it.
    pub fn apply(&mut self, event: &Event, now_ms: i64) -> bool {
        let changed = match event {
            Event::Unknown => false,
            Event::Delivery { delivery } => {
                let key = delivery.request_id.clone();
                if self.snapshot.deliveries.get(&key) == Some(delivery.as_ref()) {
                    false
                } else {
                    self.snapshot
                        .deliveries
                        .insert(key, delivery.as_ref().clone());
                    true
                }
            }
            Event::Thread { thread } => {
                let changed = self.snapshot.thread != *thread;
                self.snapshot.thread = thread.clone();
                changed
            }
            Event::TurnStarted {
                turn_id,
                started_at_ms,
            } => {
                if self
                    .snapshot
                    .turn
                    .as_ref()
                    .is_some_and(|t| t.id == *turn_id && t.status == TurnStatus::Running)
                {
                    false
                } else {
                    self.snapshot.turn = Some(Turn {
                        id: turn_id.clone(),
                        status: TurnStatus::Running,
                        acknowledged: false,
                        failure: None,
                        retry_at_ms: None,
                        error: None,
                        started_at_ms: started_at_ms.unwrap_or(now_ms),
                        ended_at_ms: None,
                        usage: None,
                        stop_reason: None,
                    });
                    true
                }
            }
            Event::TurnAcknowledged { turn_id } => match self.snapshot.turn.as_mut() {
                Some(turn)
                    if turn.id == *turn_id
                        && turn.status == TurnStatus::Running
                        && !turn.acknowledged =>
                {
                    turn.acknowledged = true;
                    true
                }
                _ => false,
            },
            Event::TurnEnded {
                turn_id,
                ended_at_ms,
                status,
                error,
                failure,
                retry_at_ms,
                usage,
                stop_reason,
            } => {
                let ended = self.end_turn(
                    turn_id,
                    *status,
                    error.clone(),
                    ended_at_ms.unwrap_or(now_ms),
                );
                if ended && let Some(turn) = self.snapshot.turn.as_mut() {
                    turn.failure = *failure;
                    turn.retry_at_ms = *retry_at_ms;
                    turn.usage.clone_from(usage);
                    turn.stop_reason.clone_from(stop_reason);
                }
                ended
            }
            Event::Capabilities { capabilities } => {
                let changed = self.snapshot.capabilities != *capabilities;
                self.snapshot.capabilities = *capabilities;
                changed
            }
            Event::Item { item } => {
                let item = self.stamped(item.clone(), now_ms);
                self.upsert(item)
            }
            Event::SessionInfo { session } => self.snapshot.session.merge(session),
            Event::Queued { message } => {
                match self.snapshot.queued.iter_mut().find(|m| m.id == message.id) {
                    Some(held) if held == message => false,
                    Some(held) => {
                        *held = message.clone();
                        true
                    }
                    None => {
                        self.snapshot.queued.push(message.clone());
                        true
                    }
                }
            }
            Event::Unqueued { id } => {
                let before = self.snapshot.queued.len();
                self.snapshot.queued.retain(|m| m.id != *id);
                self.snapshot.queued.len() != before
            }
            Event::TextDelta { item_id, text } => self.append(item_id, text),
            Event::Request { request } => {
                let at = self
                    .snapshot
                    .requests
                    .iter()
                    .position(|r| r.id == request.id);
                match (at, request.status) {
                    (Some(i), RequestStatus::Pending) => {
                        let changed = self.snapshot.requests[i] != *request;
                        self.snapshot.requests[i] = request.clone();
                        changed
                    }
                    (None, RequestStatus::Pending) => {
                        self.snapshot.requests.push(request.clone());
                        true
                    }
                    (Some(i), _) => {
                        self.snapshot.requests.remove(i);
                        true
                    }
                    (None, _) => false,
                }
            }
        };
        if changed {
            self.advance_revision();
        }
        changed
    }

    fn end_turn(
        &mut self,
        turn_id: &str,
        status: TurnStatus,
        error: Option<String>,
        now_ms: i64,
    ) -> bool {
        let Some(turn) = self.snapshot.turn.as_mut() else {
            return false;
        };
        if turn.id != turn_id || turn.status != TurnStatus::Running {
            return false;
        }
        turn.status = status;
        turn.error = error;
        turn.ended_at_ms = Some(now_ms);
        let closed = if status == TurnStatus::Completed {
            ItemStatus::Completed
        } else {
            ItemStatus::Cancelled
        };
        for item in &mut self.snapshot.items {
            if item.status == ItemStatus::Running {
                item.status = closed;
                item.ended_at_ms.get_or_insert(now_ms);
            }
        }
        self.snapshot.requests.clear();
        true
    }

    fn upsert(&mut self, item: Item) -> bool {
        if let Some(&i) = self.index.get(&item.id) {
            if self.snapshot.items[i] == item {
                return false;
            }
            self.snapshot.items[i] = item;
            return true;
        }
        let id = item.id.clone();
        self.snapshot.items.push(item);
        self.index.insert(id, self.snapshot.items.len() - 1);
        if self.snapshot.items.len() > MAX_ITEMS {
            let excess = self.snapshot.items.len() - MAX_ITEMS;
            self.snapshot.items.drain(..excess);
            self.reindex();
        }
        true
    }

    fn append(&mut self, item_id: &str, text: &str) -> bool {
        if text.is_empty() {
            return false;
        }
        let Some(&i) = self.index.get(item_id) else {
            return false;
        };
        let target = match &mut self.snapshot.items[i].body {
            ItemBody::AssistantMessage { text }
            | ItemBody::Reasoning { text }
            | ItemBody::UserMessage { text, .. }
            | ItemBody::Notice { text, .. } => text,
            ItemBody::Command { output, .. } | ItemBody::Tool { output, .. } => output,
            ItemBody::FileChange { .. }
            | ItemBody::Plan { .. }
            | ItemBody::WebSearch { .. }
            | ItemBody::Compaction { .. }
            | ItemBody::Subagent { .. }
            | ItemBody::Unknown => {
                return false;
            }
        };
        if target.len() >= MAX_TEXT_BYTES {
            return false;
        }
        target.push_str(text);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::{DriverKind, RequestKind, RuntimeRequest};

    fn conversation() -> Conversation {
        Conversation::new(
            "ag-1",
            Thread {
                agent_version: Default::default(),
                driver: DriverKind::Claude,
                native_session_id: None,
                model: None,
            },
            Capabilities::default(),
        )
    }

    fn message(id: &str, text: &str, status: ItemStatus) -> Event {
        Event::Item {
            item: Item {
                id: id.into(),
                turn_id: Some("t1".into()),
                status,
                body: ItemBody::AssistantMessage { text: text.into() },
                parent_item_id: None,
                sender: None,
                started_at_ms: None,
                ended_at_ms: None,
            },
        }
    }

    fn request(id: &str, status: RequestStatus) -> Event {
        Event::Request {
            request: RuntimeRequest {
                id: id.into(),
                turn_id: Some("t1".into()),
                item_id: None,
                kind: RequestKind::Command,
                title: "Run a command".into(),
                detail: String::new(),
                options: vec![],
                questions: vec![],
                status,
            },
        }
    }

    #[test]
    fn given_turn_times_on_the_wire_should_ignore_the_local_clock_when_folding() {
        let mut conversation = conversation();
        let started =
            serde_json::from_str(r#"{"type":"turn_started","turn_id":"t","started_at_ms":100}"#)
                .unwrap();
        let ended = serde_json::from_str(
            r#"{"type":"turn_ended","turn_id":"t","status":"completed","ended_at_ms":500}"#,
        )
        .unwrap();
        conversation.apply(&started, 1000);
        conversation.apply(&message("running", "streaming", ItemStatus::Running), 200);
        conversation.apply(&ended, 1000);
        assert_eq!(conversation.snapshot().items[0].ended_at_ms, Some(500));
        let turn = conversation.snapshot().turn.as_ref().unwrap();
        assert_eq!((turn.started_at_ms, turn.ended_at_ms), (100, Some(500)));
    }

    #[test]
    fn given_two_events_for_one_item_should_keep_one_item_with_the_latest_content() {
        // given
        let mut c = conversation();

        // when
        c.apply(&message("m1", "he", ItemStatus::Running), 1);
        c.apply(&message("m1", "hello", ItemStatus::Completed), 2);

        // then
        assert_eq!(c.snapshot().items.len(), 1);
        assert_eq!(
            c.snapshot().items[0].body,
            ItemBody::AssistantMessage {
                text: "hello".into()
            }
        );
    }

    #[test]
    fn given_an_identical_event_should_report_no_change_and_keep_the_revision() {
        // given
        let mut c = conversation();
        c.apply(&message("m1", "hello", ItemStatus::Completed), 1);
        let revision = c.snapshot().revision;

        // when
        let changed = c.apply(&message("m1", "hello", ItemStatus::Completed), 2);

        // then
        assert!(!changed);
        assert_eq!(c.snapshot().revision, revision);
    }

    #[test]
    fn given_text_deltas_should_append_to_the_item_they_name() {
        // given
        let mut c = conversation();
        c.apply(&message("m1", "", ItemStatus::Running), 1);

        // when
        for part in ["po", "ng"] {
            c.apply(
                &Event::TextDelta {
                    item_id: "m1".into(),
                    text: part.into(),
                },
                2,
            );
        }

        // then
        assert_eq!(
            c.snapshot().items[0].body,
            ItemBody::AssistantMessage {
                text: "pong".into()
            }
        );
    }

    #[test]
    fn given_a_delta_for_an_unknown_item_should_change_nothing() {
        // given
        let mut c = conversation();

        // when
        let changed = c.apply(
            &Event::TextDelta {
                item_id: "ghost".into(),
                text: "x".into(),
            },
            1,
        );

        // then
        assert!(!changed);
    }

    #[test]
    fn given_a_turn_that_ends_should_close_its_running_items_and_drop_pending_requests() {
        // given
        let mut c = conversation();
        c.apply(
            &Event::TurnStarted {
                started_at_ms: None,
                turn_id: "t1".into(),
            },
            10,
        );
        c.apply(&message("m1", "partial", ItemStatus::Running), 11);
        c.apply(&request("r1", RequestStatus::Pending), 12);

        // when
        c.apply(
            &Event::TurnEnded {
                stop_reason: None,
                ended_at_ms: None,
                failure: Default::default(),
                retry_at_ms: Default::default(),
                turn_id: "t1".into(),
                status: TurnStatus::Interrupted,
                error: None,
                usage: None,
            },
            20,
        );

        // then
        let s = c.snapshot();
        assert_eq!(s.turn.as_ref().unwrap().status, TurnStatus::Interrupted);
        assert_eq!(s.turn.as_ref().unwrap().ended_at_ms, Some(20));
        assert_eq!(s.items[0].status, ItemStatus::Cancelled);
        assert!(s.requests.is_empty());
    }

    #[test]
    fn given_an_end_for_a_turn_that_is_not_current_should_change_nothing() {
        // given
        let mut c = conversation();
        c.apply(
            &Event::TurnStarted {
                started_at_ms: None,
                turn_id: "t2".into(),
            },
            10,
        );

        // when
        let changed = c.apply(
            &Event::TurnEnded {
                stop_reason: None,
                ended_at_ms: None,
                failure: Default::default(),
                retry_at_ms: Default::default(),
                turn_id: "t1".into(),
                status: TurnStatus::Completed,
                error: None,
                usage: None,
            },
            20,
        );

        // then
        assert!(!changed);
        assert!(c.snapshot().is_running());
    }

    #[test]
    fn given_a_resolved_request_should_remove_only_that_request() {
        // given
        let mut c = conversation();
        c.apply(&request("r1", RequestStatus::Pending), 1);
        c.apply(&request("r2", RequestStatus::Pending), 2);

        // when
        c.apply(&request("r1", RequestStatus::Resolved), 3);

        // then
        let ids: Vec<&str> = c
            .snapshot()
            .requests
            .iter()
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(ids, ["r2"]);
    }

    #[test]
    fn given_a_stored_snapshot_with_open_work_should_reopen_with_that_work_closed() {
        // given
        let mut c = conversation();
        c.apply(
            &Event::TurnStarted {
                started_at_ms: None,
                turn_id: "t1".into(),
            },
            1,
        );
        c.apply(&message("m1", "partial", ItemStatus::Running), 2);
        c.apply(&request("r1", RequestStatus::Pending), 3);

        // when
        let reopened = Conversation::from_snapshot(c.snapshot().clone());

        // then
        let s = reopened.snapshot();
        assert!(!s.is_running());
        assert_eq!(s.items[0].status, ItemStatus::Cancelled);
        assert!(s.requests.is_empty());
    }

    #[test]
    fn given_more_items_than_the_cap_should_drop_the_oldest_and_still_update_the_rest() {
        // given
        let mut c = conversation();
        for n in 0..MAX_ITEMS + 3 {
            c.apply(&message(&format!("m{n}"), "x", ItemStatus::Completed), 1);
        }

        // when
        let last = format!("m{}", MAX_ITEMS + 2);
        c.apply(&message(&last, "updated", ItemStatus::Completed), 2);

        // then
        let s = c.snapshot();
        assert_eq!(s.items.len(), MAX_ITEMS);
        assert_eq!(s.items[0].id, "m3");
        assert_eq!(
            s.items.last().unwrap().body,
            ItemBody::AssistantMessage {
                text: "updated".into()
            }
        );
    }

    #[test]
    fn given_a_turn_should_be_unacknowledged_until_the_agent_takes_its_message_once() {
        // given
        let mut c = conversation();
        c.apply(
            &Event::TurnStarted {
                started_at_ms: None,
                turn_id: "t1".into(),
            },
            1,
        );
        assert!(!c.snapshot().turn.as_ref().unwrap().acknowledged);
        let taken = Event::TurnAcknowledged {
            turn_id: "t1".into(),
        };

        // when
        let first = c.apply(&taken, 2);
        let again = c.apply(&taken, 3);
        let other = c.apply(
            &Event::TurnAcknowledged {
                turn_id: "t0".into(),
            },
            4,
        );

        // then
        assert!(first);
        assert!(!again && !other, "only the first one is a change");
        assert!(c.snapshot().turn.as_ref().unwrap().acknowledged);
    }

    #[test]
    fn given_a_turn_that_fails_should_keep_why_and_when_to_retry() {
        // given
        let mut c = conversation();
        c.apply(
            &Event::TurnStarted {
                started_at_ms: None,
                turn_id: "t1".into(),
            },
            1,
        );

        // when
        c.apply(
            &Event::TurnEnded {
                stop_reason: None,
                ended_at_ms: None,
                turn_id: "t1".into(),
                status: TurnStatus::Failed,
                error: Some("limit".into()),
                failure: Some(crate::conversation::FailureKind::UsageLimit),
                retry_at_ms: Some(9_000),
                usage: None,
            },
            2,
        );

        // then
        let turn = c.snapshot().turn.as_ref().unwrap();
        assert_eq!(
            turn.failure,
            Some(crate::conversation::FailureKind::UsageLimit)
        );
        assert_eq!(turn.retry_at_ms, Some(9_000));
    }

    #[test]
    fn given_capabilities_the_agent_reports_should_replace_the_assumed_ones_once() {
        // given
        let mut c = conversation();
        let mut capabilities = c.snapshot().capabilities;
        capabilities.resume = !capabilities.resume;
        let event = Event::Capabilities { capabilities };

        // when
        let first = c.apply(&event, 1);
        let again = c.apply(&event, 2);

        // then
        assert!(first && !again);
        assert_eq!(c.snapshot().capabilities, capabilities);
    }

    #[test]
    fn given_a_limit_should_keep_the_newest_items_and_count_the_rest() {
        // given
        let mut c = conversation();
        for n in 0..5 {
            c.apply(&message(&format!("m{n}"), "x", ItemStatus::Completed), 1);
        }
        let whole = c.snapshot().clone();

        // when
        let tail = whole.clone().tail(2);
        let all = whole.clone().tail(10);

        // then
        let ids: Vec<&str> = tail.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["m3", "m4"]);
        assert_eq!(tail.omitted_items, 3);
        assert_eq!(tail.revision, whole.revision);
        assert_eq!(all, whole);
    }

    fn session(update: crate::conversation::SessionInfoUpdate) -> Event {
        Event::SessionInfo {
            session: Box::new(update),
        }
    }

    #[test]
    fn given_a_partial_session_update_should_change_only_the_fields_it_names() {
        // given
        use crate::conversation::{Account, ModelOption, SessionInfoUpdate};
        let mut c = conversation();
        c.apply(
            &session(SessionInfoUpdate {
                title: Some("Fix the parser".into()),
                models: Some(vec![ModelOption {
                    id: "opus".into(),
                    label: "Opus".into(),
                    description: None,
                }]),
                current_model: Some("opus".into()),
                account: Some(Account {
                    label: "me@example.com".into(),
                    plan: None,
                }),
                ..Default::default()
            }),
            1,
        );

        // when
        let changed = c.apply(
            &session(SessionInfoUpdate {
                current_model: Some("sonnet".into()),
                ..Default::default()
            }),
            2,
        );

        // then
        let info = &c.snapshot().session;
        assert!(changed);
        assert_eq!(info.current_model.as_deref(), Some("sonnet"));
        assert_eq!(info.title.as_deref(), Some("Fix the parser"));
        assert_eq!(info.models.len(), 1);
        assert_eq!(info.account.as_ref().unwrap().label, "me@example.com");
    }

    #[test]
    fn given_a_session_update_that_says_nothing_new_should_report_no_change() {
        // given
        use crate::conversation::SessionInfoUpdate;
        let mut c = conversation();
        let update = session(SessionInfoUpdate {
            title: Some("t".into()),
            ..Default::default()
        });
        c.apply(&update, 1);
        let revision = c.snapshot().revision;

        // when
        let again = c.apply(&update, 2);
        let empty = c.apply(&session(SessionInfoUpdate::default()), 3);

        // then
        assert!(!again && !empty);
        assert_eq!(c.snapshot().revision, revision);
    }

    #[test]
    fn given_queued_messages_should_keep_them_in_order_replace_by_id_and_drop_unqueued() {
        // given
        use crate::conversation::QueuedMessage;
        let mut c = conversation();
        let queued = |id: &str, text: &str| Event::Queued {
            message: QueuedMessage {
                sender: None,
                id: id.into(),
                text: text.into(),
                state: Default::default(),
            },
        };

        // when
        c.apply(&queued("q1", "one"), 1);
        c.apply(&queued("q2", "two"), 2);
        c.apply(&queued("q1", "one, edited"), 3);
        let same = c.apply(&queued("q1", "one, edited"), 4);
        let removed = c.apply(&Event::Unqueued { id: "q2".into() }, 5);
        let missing = c.apply(&Event::Unqueued { id: "q9".into() }, 6);

        // then
        assert!(!same && removed && !missing);
        assert_eq!(
            c.snapshot().queued,
            [QueuedMessage {
                sender: None,
                id: "q1".into(),
                text: "one, edited".into(),
                state: crate::conversation::QueueState::Held,
            }]
        );
    }

    #[test]
    fn given_an_item_should_stamp_when_it_was_first_seen_and_when_it_stopped_running() {
        // given
        let mut c = conversation();

        // when
        c.apply(&message("m1", "he", ItemStatus::Running), 10);
        c.apply(&message("m1", "hel", ItemStatus::Running), 20);
        let running = c.snapshot().items[0].clone();
        c.apply(&message("m1", "hello", ItemStatus::Completed), 30);
        c.apply(&message("m1", "hello!", ItemStatus::Completed), 40);

        // then
        let item = &c.snapshot().items[0];
        assert_eq!(running.started_at_ms, Some(10));
        assert_eq!(running.ended_at_ms, None);
        assert_eq!(item.started_at_ms, Some(10));
        assert_eq!(item.ended_at_ms, Some(30), "the first time it ended");
    }

    #[test]
    fn given_an_item_with_its_own_times_should_keep_them() {
        // given
        let mut c = conversation();
        let mut item = Item::new(
            "m1",
            None,
            ItemStatus::Completed,
            ItemBody::Reasoning { text: "x".into() },
        );
        item.started_at_ms = Some(3);
        item.ended_at_ms = Some(7);

        // when
        c.apply(&Event::Item { item: item.clone() }, 100);

        // then
        assert_eq!(c.snapshot().items[0], item);
    }

    #[test]
    fn given_an_unchanged_item_resent_without_times_should_report_no_change() {
        // given
        let mut c = conversation();
        c.apply(&message("m1", "hello", ItemStatus::Completed), 10);

        // when
        let changed = c.apply(&message("m1", "hello", ItemStatus::Completed), 20);

        // then
        assert!(!changed);
    }

    #[test]
    fn given_a_stamped_event_should_carry_exactly_what_apply_stores() {
        // given
        let mut c = conversation();
        c.apply(&message("m1", "he", ItemStatus::Running), 10);

        // when
        let stamped = c.stamp(message("m1", "hello", ItemStatus::Completed), 25);
        c.apply(&stamped, 25);

        // then
        let Event::Item { item } = stamped else {
            panic!("an item event stays an item event");
        };
        assert_eq!(item, c.snapshot().items[0]);
        assert_eq!((item.started_at_ms, item.ended_at_ms), (Some(10), Some(25)));
        let other = Event::TurnStarted {
            started_at_ms: None,
            turn_id: "t".into(),
        };
        let stamped = c.stamp(other, 1);
        c.apply(&stamped, 500);
        assert_eq!(c.snapshot().turn.as_ref().unwrap().started_at_ms, 1);
        assert!(matches!(
            stamped,
            Event::TurnStarted {
                started_at_ms: Some(1),
                ..
            }
        ));
    }

    #[test]
    fn given_a_turn_that_ends_should_stamp_the_items_it_closes_and_keep_its_usage() {
        // given
        use crate::conversation::Usage;
        let mut c = conversation();
        c.apply(
            &Event::TurnStarted {
                started_at_ms: None,
                turn_id: "t1".into(),
            },
            1,
        );
        c.apply(&message("m1", "partial", ItemStatus::Running), 2);
        let usage = Usage {
            total: Some(crate::conversation::TokenCounts {
                output_tokens: 42,
                ..Default::default()
            }),
            cost: Some(crate::conversation::Cost {
                amount: 0.5,
                currency: "USD".into(),
            }),
            ..Default::default()
        };

        // when
        c.apply(
            &Event::TurnEnded {
                stop_reason: None,
                ended_at_ms: None,
                turn_id: "t1".into(),
                status: TurnStatus::Completed,
                error: None,
                failure: None,
                retry_at_ms: None,
                usage: Some(usage.clone()),
            },
            9,
        );

        // then
        let s = c.snapshot();
        assert_eq!(s.items[0].ended_at_ms, Some(9));
        assert_eq!(s.turn.as_ref().unwrap().usage, Some(usage));
    }

    #[test]
    fn given_text_for_an_item_without_text_should_change_nothing() {
        // given
        let mut c = conversation();
        for (id, body) in [
            (
                "w",
                ItemBody::WebSearch {
                    query: "q".into(),
                    results: vec![],
                },
            ),
            ("c", ItemBody::Compaction { summary: None }),
            (
                "s",
                ItemBody::Subagent {
                    title: "t".into(),
                    agent: None,
                },
            ),
        ] {
            c.apply(
                &Event::Item {
                    item: Item::new(id, None, ItemStatus::Running, body),
                },
                1,
            );
        }

        // when
        let changed: Vec<bool> = ["w", "c", "s"]
            .iter()
            .map(|id| {
                c.apply(
                    &Event::TextDelta {
                        item_id: (*id).into(),
                        text: "x".into(),
                    },
                    2,
                )
            })
            .collect();

        // then
        assert_eq!(changed, [false, false, false]);
    }

    #[test]
    fn given_the_newer_item_bodies_should_project_onto_read_records() {
        // given
        use crate::conversation::{WebResult, to_read_records};
        use crate::read::RecordKind;
        let mut c = conversation();
        for (id, body) in [
            (
                "w",
                ItemBody::WebSearch {
                    query: "rust serde".into(),
                    results: vec![WebResult {
                        title: "Serde".into(),
                        url: "https://serde.rs".into(),
                    }],
                },
            ),
            ("c", ItemBody::Compaction { summary: None }),
            (
                "s",
                ItemBody::Subagent {
                    title: "Explore the parser".into(),
                    agent: Some("Explore".into()),
                },
            ),
        ] {
            c.apply(
                &Event::Item {
                    item: Item::new(id, None, ItemStatus::Completed, body),
                },
                1,
            );
        }

        // when
        let records = to_read_records(c.snapshot());

        // then
        let summary: Vec<(RecordKind, &str)> =
            records.iter().map(|r| (r.kind, r.text.as_str())).collect();
        assert_eq!(
            summary,
            [
                (RecordKind::ToolCall, "rust serde"),
                (RecordKind::ToolResult, "Serde https://serde.rs"),
                (RecordKind::Notice, "Conversation compacted"),
                (RecordKind::ToolCall, "Explore the parser"),
                (RecordKind::ToolResult, ""),
            ]
        );
        assert_eq!(records[3].tool_name.as_deref(), Some("Explore"));
    }
}
