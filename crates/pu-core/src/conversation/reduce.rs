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

    /// Apply one event. Returns false when it changed nothing, so callers
    /// need not publish it.
    pub fn apply(&mut self, event: &Event, now_ms: i64) -> bool {
        let changed = match event {
            Event::Unknown => false,
            Event::Thread { thread } => {
                let changed = self.snapshot.thread != *thread;
                self.snapshot.thread = thread.clone();
                changed
            }
            Event::TurnStarted { turn_id } => {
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
                        started_at_ms: now_ms,
                        ended_at_ms: None,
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
                status,
                error,
                failure,
                retry_at_ms,
            } => {
                let ended = self.end_turn(turn_id, *status, error.clone(), now_ms);
                if ended && let Some(turn) = self.snapshot.turn.as_mut() {
                    turn.failure = *failure;
                    turn.retry_at_ms = *retry_at_ms;
                }
                ended
            }
            Event::Capabilities { capabilities } => {
                let changed = self.snapshot.capabilities != *capabilities;
                self.snapshot.capabilities = *capabilities;
                changed
            }
            Event::Item { item } => self.upsert(item),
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
            self.snapshot.revision += 1;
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
            }
        }
        self.snapshot.requests.clear();
        true
    }

    fn upsert(&mut self, item: &Item) -> bool {
        if let Some(&i) = self.index.get(&item.id) {
            if self.snapshot.items[i] == *item {
                return false;
            }
            self.snapshot.items[i] = item.clone();
            return true;
        }
        self.snapshot.items.push(item.clone());
        self.index
            .insert(item.id.clone(), self.snapshot.items.len() - 1);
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
            | ItemBody::UserMessage { text }
            | ItemBody::Notice { text, .. } => text,
            ItemBody::Command { output, .. } | ItemBody::Tool { output, .. } => output,
            ItemBody::FileChange { .. } | ItemBody::Plan { .. } | ItemBody::Unknown => {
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
                turn_id: "t1".into(),
            },
            10,
        );
        c.apply(&message("m1", "partial", ItemStatus::Running), 11);
        c.apply(&request("r1", RequestStatus::Pending), 12);

        // when
        c.apply(
            &Event::TurnEnded {
                failure: Default::default(),
                retry_at_ms: Default::default(),
                turn_id: "t1".into(),
                status: TurnStatus::Interrupted,
                error: None,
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
                turn_id: "t2".into(),
            },
            10,
        );

        // when
        let changed = c.apply(
            &Event::TurnEnded {
                failure: Default::default(),
                retry_at_ms: Default::default(),
                turn_id: "t1".into(),
                status: TurnStatus::Completed,
                error: None,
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
                turn_id: "t1".into(),
            },
            1,
        );

        // when
        c.apply(
            &Event::TurnEnded {
                turn_id: "t1".into(),
                status: TurnStatus::Failed,
                error: Some("limit".into()),
                failure: Some(crate::conversation::FailureKind::UsageLimit),
                retry_at_ms: Some(9_000),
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
}
