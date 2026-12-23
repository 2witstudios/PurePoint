//! Sending a conversation in batches (contract V7): its items are copied out
//! about 64 KiB at a time, each batch once the last one was taken, while the
//! conversation goes on. Items that changed after they were sent are sent
//! again, and the closing reply carries the last of them with everything
//! else, taken under one lock. So the client ends on one exact revision and
//! the daemon never holds a second copy of the conversation.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use pu_core::conversation::{Item, NoticeLevel};
use pu_core::protocol::{BATCH_BYTES, Response, json_len};

use super::*;
use crate::parts::{Gone, Parts};
use crate::shorten::shortened;

/// Passes over a conversation that keeps changing. The changes made during
/// the last one go in the closing reply, however many they are.
const MOST_PASSES: usize = 4;

/// Which items changed when, kept only while a transfer runs.
#[derive(Default)]
pub(super) struct Changes {
    transfers: Weak<()>,
    /// The revision each item last changed at.
    items: HashMap<String, u64>,
    latest: u64,
    /// The revision at which items were last removed, or all replaced.
    replaced: u64,
}

impl Changes {
    /// Watch for changes until the last returned token is dropped.
    fn watch(&mut self) -> Arc<()> {
        self.transfers.upgrade().unwrap_or_else(|| {
            let token = Arc::new(());
            self.transfers = Arc::downgrade(&token);
            self.items = HashMap::new();
            self.latest = 0;
            token
        })
    }

    /// The items `event` is about to change besides those it names.
    pub(super) fn before(&self, event: &Event, items: &[Item]) -> Vec<String> {
        if !matches!(event, Event::TurnEnded { .. }) || self.transfers.strong_count() == 0 {
            return Vec::new();
        }
        let running = items
            .iter()
            .filter(|item| item.status == ItemStatus::Running);
        running.map(|item| item.id.clone()).collect()
    }

    /// `event` was applied, as `revision`, and changed `also` too.
    pub(super) fn applied(&mut self, event: &Event, revision: u64, also: Vec<String>) {
        if matches!(event, Event::ItemsRemoved { .. } | Event::SnapshotChanged) {
            self.replaced = revision;
        }
        if self.transfers.strong_count() == 0 {
            return;
        }
        let named = match event {
            Event::Item { item } => Some(&item.id),
            Event::TextDelta { item_id, .. } => Some(item_id),
            _ => None,
        };
        for id in also.into_iter().chain(named.cloned()) {
            self.items.insert(id, revision);
            self.latest = revision;
        }
    }

    fn after(&self, item: &Item, revision: u64) -> bool {
        self.items.get(&item.id).is_some_and(|at| *at > revision)
    }
}

/// What part of a conversation to send.
#[derive(Default)]
pub(crate) struct Ask<'a> {
    /// The newest this many items only.
    pub(crate) limit: Option<usize>,
    /// The items before this one only.
    pub(crate) before_item_id: Option<&'a str>,
    /// Show the queue in short.
    pub(crate) queue_preview: bool,
}

/// The end of a transfer.
pub(crate) struct Closing {
    /// The whole state, with the items the batches didn't bring up to date.
    pub(crate) snapshot: Box<Snapshot>,
    /// The first of the items, when batches went before.
    pub(crate) first_item_id: Option<String>,
    /// Every change after `snapshot`.
    pub(crate) updates: broadcast::Receiver<Update>,
}

#[derive(Debug)]
pub(crate) enum TransferError {
    /// `before_item_id` names no item of the conversation.
    NoSuchItem,
    Gone,
}

impl From<Gone> for TransferError {
    fn from(Gone: Gone) -> Self {
        Self::Gone
    }
}

struct Transfer<'a> {
    ask: Ask<'a>,
    _watch: Arc<()>,
    /// The revision the conversation was at when the first pass began.
    began: u64,
    /// This pass sends what changed after this; the first pass, everything.
    since: Option<u64>,
    /// The revision when this pass began.
    pass_began: u64,
    pass: usize,
    /// The last item this pass sent, and where it was.
    cursor: Option<(String, usize)>,
    /// Whether any batch went out, ever and since the last start.
    sent: bool,
    /// The longest item the client can be sent; a longer one is cut to it, so
    /// that it never keeps the rest of the conversation from the client.
    most: usize,
}

enum Step {
    /// The next batch or the closing needs room for this much.
    Room(usize),
    Batch {
        start: bool,
        items: Vec<Item>,
    },
    Close(Closing),
}

impl ChatSession {
    /// Send the items `ask` asks for in batches, as far as they don't fit in
    /// the closing reply.
    pub(crate) async fn transfer(
        &self,
        ask: Ask<'_>,
        parts: &Parts,
    ) -> Result<Closing, TransferError> {
        let (mut room, mut size) = parts.open(BATCH_BYTES).await;
        let mut transfer = {
            let mut inner = self.inner.lock().await;
            let began = inner.conversation.snapshot().revision;
            Transfer {
                ask,
                _watch: inner.changes.watch(),
                began,
                since: None,
                pass_began: began,
                pass: 1,
                cursor: None,
                sent: false,
                most: parts.most_item(),
            }
        };
        loop {
            // In a place for openings, half is for the items and half for the
            // rest of the closing reply; what is longer is cut.
            if let Some(most) = parts.most_opened() {
                transfer.most = transfer.most.min(most - BATCH_BYTES.min(most / 2) - 1);
            }
            let step = {
                let inner = self.inner.lock().await;
                transfer.step(&inner, &self.updates, size)?
            };
            match step {
                Step::Room(bytes) => {
                    drop(room);
                    (room, size) = parts.open(bytes).await;
                }
                Step::Batch { start, items } => {
                    let agent_id = self.agent_id.clone();
                    parts
                        .send(Response::ConversationItems {
                            agent_id,
                            start,
                            items,
                        })
                        .await?;
                    if size > BATCH_BYTES {
                        drop(room);
                        (room, size) = parts.open(BATCH_BYTES).await;
                    }
                }
                Step::Close(closing) => {
                    parts.hold(room);
                    return Ok(closing);
                }
            }
        }
    }
}

impl Transfer<'_> {
    /// What to do next, with room for `room` bytes.
    fn step(
        &mut self,
        inner: &Inner,
        updates: &broadcast::Sender<Update>,
        room: usize,
    ) -> Result<Step, TransferError> {
        let snapshot = inner.conversation.snapshot();
        let changes = &inner.changes;
        if changes.replaced > self.began {
            self.restart(snapshot.revision);
        }
        let end = match self.ask.before_item_id {
            Some(id) => snapshot
                .items
                .iter()
                .position(|item| item.id == id)
                .ok_or(TransferError::NoSuchItem)?,
            None => snapshot.items.len(),
        };
        let first = end - self.ask.limit.map_or(end, |limit| limit.min(end));
        loop {
            let from = self.resume_at(&snapshot.items[..end]).max(first);
            let since = self.since;
            let rest = snapshot.items[from..end]
                .iter()
                .enumerate()
                .filter(|(_, item)| since.is_none_or(|since| changes.after(item, since)));
            // What follows fits in the closing reply, or its first part goes
            // now.
            let mut run: Vec<(usize, (&Item, usize))> = Vec::new();
            let mut bytes = 0;
            let mut more = false;
            let closing = self.pass >= MOST_PASSES;
            for (at, item) in rest {
                let len = self.len(item);
                let fits = bytes + len <= BATCH_BYTES || closing && bytes + len <= self.most;
                if !fits && !run.is_empty() {
                    more = true;
                    break;
                }
                bytes += len;
                run.push((from + at, (item, len)));
            }
            if !more {
                let again: Vec<(&Item, usize)> = if changes.latest > self.pass_began {
                    snapshot.items[first..from.max(first)]
                        .iter()
                        .filter(|item| changes.after(item, self.pass_began))
                        .map(|item| (item, self.len(item)))
                        .collect()
                } else {
                    Vec::new()
                };
                let all = bytes + again.iter().map(|(_, len)| len).sum::<usize>();
                if all <= BATCH_BYTES || run.len() + again.len() <= 1 || closing && all <= self.most
                {
                    let items = again
                        .into_iter()
                        .chain(run.into_iter().map(|(_, item)| item));
                    return Ok(self.close(snapshot, first, items, updates, room));
                }
                if run.is_empty() {
                    // This pass is done; the next one sends what changed.
                    self.since = Some(self.pass_began);
                    self.pass_began = snapshot.revision;
                    self.pass += 1;
                    self.cursor = None;
                    continue;
                }
            }
            if bytes > room {
                return Ok(Step::Room(bytes));
            }
            let (at, (last, _)) = run.last().expect("a batch has items");
            self.cursor = Some((last.id.clone(), *at));
            return Ok(Step::Batch {
                start: !std::mem::replace(&mut self.sent, true),
                items: run.into_iter().map(|(_, item)| self.copy(item)).collect(),
            });
        }
    }

    /// What `item` takes in a batch.
    fn len(&self, item: &Item) -> usize {
        json_len(item).min(self.most) + 1
    }

    /// `item`, of which [`Self::len`] is `len`, as the client gets it.
    fn copy(&self, (item, len): (&Item, usize)) -> Item {
        if len <= self.most {
            return item.clone();
        }
        shortened(item, self.most).unwrap_or_else(|_| {
            let body = ItemBody::Notice {
                level: NoticeLevel::Warning,
                text: format!(
                    "This entry is too large to show here ({} KiB).",
                    json_len(item).div_ceil(1024)
                ),
            };
            Item::new(&item.id, None, item.status, body)
        })
    }

    /// Start over: what was sent is no longer the conversation.
    fn restart(&mut self, revision: u64) {
        self.began = revision;
        self.since = None;
        self.pass_began = revision;
        self.pass = 1;
        self.cursor = None;
        self.sent = false;
    }

    /// Where this pass goes on. Items leave only from the front, so when the
    /// last one sent is gone, every one still here comes after it.
    fn resume_at(&self, items: &[Item]) -> usize {
        let Some((id, at)) = &self.cursor else {
            return 0;
        };
        let near = (*at + 1).min(items.len());
        items[..near]
            .iter()
            .rposition(|item| item.id == *id)
            .map_or(0, |at| at + 1)
    }

    fn close<'i>(
        &self,
        snapshot: &'i Snapshot,
        first: usize,
        items: impl Iterator<Item = (&'i Item, usize)>,
        updates: &broadcast::Sender<Update>,
        room: usize,
    ) -> Step {
        let items: Vec<(&Item, usize)> = items.collect();
        let mut closing = Snapshot {
            schema_version: snapshot.schema_version,
            agent_id: snapshot.agent_id.clone(),
            revision: snapshot.revision,
            thread: snapshot.thread.clone(),
            capabilities: snapshot.capabilities,
            turn: snapshot.turn.clone(),
            items: Vec::new(),
            requests: snapshot.requests.clone(),
            session: snapshot.session.clone(),
            queued: snapshot.queued.clone(),
            queued_total: snapshot.queued_total,
            deliveries: snapshot.deliveries.clone(),
            omitted_items: snapshot.omitted_items,
        };
        if self.ask.limit.is_some() {
            closing.omitted_items += first as u64;
        }
        if self.ask.queue_preview {
            project_queue(&mut closing);
        }
        let mut state = json_len(&closing);
        if state > self.most
            && let Ok(short) = shortened(&closing, self.most)
        {
            closing = short;
            state = json_len(&closing);
        }
        let bytes = state + items.iter().map(|(_, len)| len).sum::<usize>();
        if bytes > room {
            return Step::Room(bytes);
        }
        closing.items = items.into_iter().map(|item| self.copy(item)).collect();
        Step::Close(Closing {
            snapshot: Box::new(closing),
            first_item_id: self
                .sent
                .then(|| snapshot.items.get(first).map(|item| item.id.clone()))
                .flatten(),
            updates: updates.subscribe(),
        })
    }
}

const QUEUE_PREVIEW_ROWS: usize = 64;
const QUEUE_TEXT_BYTES: usize = 512;
const QUEUE_PREVIEW_BYTES: usize = 256 * 1024;

fn project_queue(snapshot: &mut Snapshot) {
    snapshot.queued_total = Some(snapshot.queued.len());
    snapshot.queued.truncate(QUEUE_PREVIEW_ROWS);
    let mut bytes = 2; // JSON array brackets
    let mut count = 0;
    for message in &mut snapshot.queued {
        if message.text.len() > QUEUE_TEXT_BYTES {
            let mut end = QUEUE_TEXT_BYTES;
            while !message.text.is_char_boundary(end) {
                end -= 1;
            }
            message.text.truncate(end);
            message.text.push('…');
        }
        let row_bytes = serde_json::to_vec(message)
            .expect("queue preview rows serialize to JSON")
            .len();
        bytes += row_bytes + usize::from(count > 0);
        if bytes > QUEUE_PREVIEW_BYTES {
            break;
        }
        count += 1;
    }
    snapshot.queued.truncate(count);
}

#[cfg(test)]
mod tests {
    use pu_core::protocol::Batches;

    use super::*;

    fn message(id: &str, text: String, status: ItemStatus) -> Item {
        Item::new(id, None, status, ItemBody::AssistantMessage { text })
    }

    /// A conversation of `count` finished messages of `bytes` each.
    fn chat(count: usize, bytes: usize) -> Arc<ChatSession> {
        let thread = Thread {
            driver: DriverKind::Claude,
            native_session_id: None,
            model: None,
            agent_version: None,
        };
        let mut snapshot = Conversation::new("ag-test", thread, Default::default())
            .snapshot()
            .clone();
        snapshot.items = (0..count)
            .map(|i| message(&format!("m{i}"), "x".repeat(bytes), ItemStatus::Completed))
            .collect();
        let launch = crate::chat::fake_launch(std::path::Path::new("/"), "");
        ChatSession::new(
            "ag-test",
            "/project",
            launch,
            Some(snapshot),
            None,
            Arc::new(|| {}),
        )
    }

    async fn apply(chat: &ChatSession, events: impl IntoIterator<Item = Event>) {
        let mut inner = chat.inner.lock().await;
        let effects = events
            .into_iter()
            .map(|event| Effect::Event(Box::new(event)));
        chat.run(&mut inner, effects.collect());
    }

    /// What a client puts together from the transfer, with `between` run
    /// after each batch; and how many batches there were.
    async fn received(
        chat: &ChatSession,
        ask: Ask<'_>,
        between: impl AsyncFnMut(usize),
    ) -> (Snapshot, usize) {
        received_by(None, chat, ask, between).await
    }

    /// [`received`] by a member, on its budget.
    async fn received_by(
        account: Option<pu_transport::mux::ChannelAccount>,
        chat: &ChatSession,
        ask: Ask<'_>,
        mut between: impl AsyncFnMut(usize),
    ) -> (Snapshot, usize) {
        let (parts, mut sent) = Parts::wire(account);
        let mut client = Batches::default();
        let mut batches = 0;
        let mut transfer = std::pin::pin!(chat.transfer(ask, &parts));
        let closing = loop {
            let part = tokio::select! {
                biased;
                Some(part) = sent.recv() => part,
                closing = &mut transfer => break closing.expect("a closing reply"),
            };
            let items = match &*part.response {
                Response::ConversationItems { items, .. } => items,
                other => panic!("unexpected {other:?}"),
            };
            let bytes = json_len(&part.response);
            assert!(
                bytes <= BATCH_BYTES + 256 || items.len() == 1,
                "{bytes} bytes in one batch"
            );
            assert!(client.take(*part.response).is_none());
            batches += 1;
            between(batches).await;
            let _ = part.written.send(());
        };
        let closing = Response::Conversation {
            snapshot: closing.snapshot,
            first_item_id: closing.first_item_id,
        };
        match client.take(closing) {
            Some(Response::Conversation { snapshot, .. }) => (*snapshot, batches),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test]
    async fn given_a_short_conversation_should_send_its_closing_reply_alone() {
        let chat = chat(10, 100);
        let (got, batches) = received(&chat, Ask::default(), async |_| {}).await;
        assert_eq!(batches, 0);
        assert_eq!(got, chat.snapshot().await);
    }

    #[tokio::test]
    async fn given_a_conversation_that_goes_on_should_arrive_as_it_is_at_the_end() {
        let chat = chat(600, 2_000);
        let began = Event::TurnStarted {
            turn_id: "t".into(),
            started_at_ms: None,
        };
        let running = message("live", String::new(), ItemStatus::Running);
        apply(&chat, [began, Event::Item { item: running }]).await;
        let (got, batches) = received(&chat, Ask::default(), async |batch| {
            let mut events = vec![
                Event::TextDelta {
                    item_id: "live".into(),
                    text: format!("part {batch} "),
                },
                Event::Item {
                    item: message(
                        &format!("m{}", batch * 7),
                        format!("changed {batch}"),
                        ItemStatus::Completed,
                    ),
                },
                Event::Item {
                    item: message(&format!("new{batch}"), "new".into(), ItemStatus::Running),
                },
            ];
            if batch == 10 {
                // Closes every running item, sent already or not.
                events.push(Event::TurnEnded {
                    turn_id: "t".into(),
                    status: TurnStatus::Completed,
                    stop_reason: None,
                    ended_at_ms: None,
                    error: None,
                    failure: None,
                    retry_at_ms: None,
                    usage: None,
                });
            }
            apply(&chat, events).await;
        })
        .await;
        assert!(batches >= 18, "{batches} batches");
        assert_eq!(got, chat.snapshot().await);
    }

    #[tokio::test]
    async fn given_items_removed_midway_should_start_over() {
        let chat = chat(200, 2_000);
        let (got, _) = received(&chat, Ask::default(), async |batch| {
            if batch == 3 {
                let item_ids = vec!["m1".into(), "m199".into()];
                apply(&chat, [Event::ItemsRemoved { item_ids }]).await;
            }
        })
        .await;
        assert_eq!(got.items.len(), 198);
        assert_eq!(got, chat.snapshot().await);
    }

    #[tokio::test]
    async fn given_a_limit_should_send_the_newest_as_they_are_at_the_end() {
        let chat = chat(300, 2_000);
        let ask = Ask {
            limit: Some(100),
            ..Ask::default()
        };
        let (got, batches) = received(&chat, ask, async |batch| {
            let item = message(&format!("new{batch}"), "new".into(), ItemStatus::Completed);
            apply(&chat, [Event::Item { item }]).await;
        })
        .await;
        assert!(batches > 0);
        assert_eq!(got, chat.snapshot().await.tail(100));
    }

    #[tokio::test]
    async fn given_an_earlier_page_should_end_before_its_item() {
        let chat = chat(300, 2_000);
        let ask = Ask {
            limit: Some(100),
            before_item_id: Some("m200"),
            ..Ask::default()
        };
        let (got, _) = received(&chat, ask, async |_| {}).await;
        let ids: Vec<_> = got.items.iter().map(|item| item.id.as_str()).collect();
        assert_eq!((ids.len(), ids[0], ids[99]), (100, "m100", "m199"));
        assert_eq!(got.omitted_items, 100);

        let ask = Ask {
            before_item_id: Some("gone"),
            ..Ask::default()
        };
        let refused = chat.transfer(ask, &Parts::collect()).await;
        assert!(matches!(refused, Err(TransferError::NoSuchItem)));
    }

    #[tokio::test]
    async fn given_large_items_that_never_stop_changing_should_still_end() {
        let chat = chat(3, 100_000);
        let (got, batches) = received(&chat, Ask::default(), async |batch| {
            let events = (0..3).map(|i| Event::TextDelta {
                item_id: format!("m{i}"),
                text: format!(" {batch}"),
            });
            apply(&chat, events).await;
        })
        .await;
        assert!(batches <= 3 * MOST_PASSES, "{batches} batches");
        assert_eq!(got, chat.snapshot().await);
    }

    /// An entry longer than the device may have at once arrives cut; it keeps
    /// nothing else of the conversation from it.
    #[tokio::test]
    async fn given_an_item_over_the_budget_should_open_the_conversation_with_it_cut() {
        use pu_transport::budget::{Budget, Limits};
        const MIB: usize = 1024 * 1024;
        let member = Budget::new(Limits::for_memory(0)).member("m-a");
        let (stream, _end) = crate::ipc_server::conn::channel_for(member.clone()).await;
        let account = stream.reader.account();
        account.prove();
        let base = member.used();
        let chat = chat(100, 2_000);
        let long = message("long", "y".repeat(20 * MIB), ItemStatus::Completed);
        let last = message("last", "bye".into(), ItemStatus::Completed);
        let events = [long, last].map(|item| Event::Item { item });
        apply(&chat, events).await;

        let (got, _) = received_by(Some(account), &chat, Ask::default(), async |_| {}).await;

        let whole = chat.snapshot().await;
        assert_eq!(got.items.len(), 102);
        assert_eq!(got.items[..100], whole.items[..100]);
        assert_eq!(got.items[101], whole.items[101]);
        let ItemBody::AssistantMessage { text } = &got.items[100].body else {
            panic!("another kind of item");
        };
        assert!(text.starts_with("yyy"));
        assert!(
            text.contains("is 21 MiB, too large to show here"),
            "how big it is"
        );
        assert!((MIB..4 * MIB).contains(&text.len()), "{}", text.len());
        assert!(member.used() <= base, "{} held", member.used() - base);
    }

    #[tokio::test]
    async fn given_no_transfer_should_keep_no_record_of_changes() {
        let chat = chat(3, 10);
        received(&chat, Ask::default(), async |_| {}).await;
        let delta = Event::TextDelta {
            item_id: "m1".into(),
            text: "more".into(),
        };
        apply(&chat, [delta]).await;
        assert!(chat.inner.lock().await.changes.items.is_empty());
    }
}
