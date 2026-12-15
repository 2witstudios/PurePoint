//! Status push: one build per project per change, shared by every subscriber.
//!
//! Anything that changes an agent's state signals the project's change
//! channel (`notify_status_change`). Each project with subscribers has one
//! feed task that turns those signals into a serialised `StatusEvent` line
//! and publishes it to every subscriber at once, instead of every subscriber
//! reading the manifest and building the same report itself.
//!
//! The first change after a quiet spell is built at once (leading edge), so a
//! single change reaches clients as fast as the build allows. Changes that
//! arrive within [`STATUS_COALESCE`] of a build are folded into one more
//! build at the end of that window, so a burst costs two builds, not one per
//! change per subscriber.

use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::Duration;

use pu_core::protocol::Response;
use tokio::sync::{broadcast, watch};

use super::Engine;

/// How long after a build further changes are collected into the next one.
pub(crate) const STATUS_COALESCE: Duration = Duration::from_millis(50);

/// One built status event, ready to write to any subscriber.
#[derive(Debug)]
pub struct StatusFrame {
    /// Builds this feed has published, this one included.
    pub build: u64,
    /// The `StatusEvent` response as one JSON line, newline included.
    pub line: Vec<u8>,
}

pub type StatusReceiver = watch::Receiver<Option<Arc<StatusFrame>>>;
type FrameSender = Arc<watch::Sender<Option<Arc<StatusFrame>>>>;

/// One project's live feed.
#[derive(Clone)]
pub(super) struct Feed {
    tx: FrameSender,
    /// Ends the current coalescing window early (see [`hurry`]).
    urgent: Arc<tokio::sync::Notify>,
}

/// The live feed of each project that has subscribers.
pub(super) type StatusFeeds = Arc<std::sync::Mutex<HashMap<String, Feed>>>;

/// Builds the project's next status without waiting out the coalescing
/// window, for a change clients must not see late: an agent's exit. Signal
/// the change channel first; this only cuts the wait short.
pub(super) fn hurry(feeds: &StatusFeeds, project_root: &str) {
    if let Some(feed) = feeds
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(project_root)
    {
        feed.urgent.notify_one();
    }
}

impl Engine {
    /// Subscribes to a project's status events. The receiver's next value is
    /// a status built after this call, then one per (coalesced) change.
    pub async fn subscribe_status(self: &Arc<Self>, project_root: &str) -> StatusReceiver {
        let existing = {
            let mut feeds = self.status_feeds.lock().unwrap_or_else(|e| e.into_inner());
            match feeds.get(project_root) {
                Some(feed) => Err(feed.tx.subscribe()),
                None => {
                    let feed = Feed {
                        tx: Arc::new(watch::Sender::new(None)),
                        urgent: Arc::default(),
                    };
                    let rx = feed.tx.subscribe();
                    feeds.insert(project_root.to_owned(), feed.clone());
                    Ok((feed, rx))
                }
            }
        };
        match existing {
            // A joining client is owed the state as it is now (another
            // process may have written the manifest since the last change).
            Err(rx) => {
                self.notify_status_change(project_root).await;
                rx
            }
            Ok((feed, rx)) => {
                // Subscribed before the first build, so no change is missed.
                let changes = self.status_change_receiver(project_root).await;
                tokio::spawn(run_feed(
                    Arc::downgrade(self),
                    project_root.to_owned(),
                    feed,
                    changes,
                    self.status_feeds.clone(),
                ));
                rx
            }
        }
    }

    /// Builds the status event clients are pushed. The status stream leaves
    /// out each agent's `prompt`: no client reads it there, and it is often
    /// the largest field. `pu status` still reports it.
    async fn build_status_line(&self, project_root: &str) -> Option<Vec<u8>> {
        let (mut worktrees, mut agents) = self.compute_full_status(project_root).await.ok()?;
        for agent in &mut agents {
            agent.prompt = None;
        }
        for agent in worktrees.iter_mut().flat_map(|w| w.agents.values_mut()) {
            agent.prompt = None;
        }
        let mut line = serde_json::to_vec(&Response::StatusEvent { worktrees, agents }).ok()?;
        line.push(b'\n');
        Some(line)
    }
}

async fn run_feed(
    engine: Weak<Engine>,
    project_root: String,
    feed: Feed,
    mut changes: broadcast::Receiver<()>,
    feeds: StatusFeeds,
) {
    let Feed { tx, urgent } = feed;
    let mut build = 0;
    let mut pending = true;
    loop {
        if !pending {
            tokio::select! {
                change = changes.recv() => {
                    // Nothing can signal this project again: end the feed,
                    // which ends its subscribers' streams.
                    if let Err(broadcast::error::RecvError::Closed) = change {
                        remove(&feeds, &project_root, &tx);
                        return;
                    }
                }
                _ = tx.closed() => {
                    if retire(&feeds, &project_root, &tx) {
                        return;
                    }
                    continue;
                }
            }
        }
        drain(&mut changes);
        // A hurry that came before this build is answered by it. Its permit,
        // left stored (nothing was waiting: the feed was quiet or about to
        // build anyway), would otherwise end the next window before it
        // starts, and a second change, such as an exit's push after its
        // manifest write, would build again at once (MESH-ISSUE.55).
        let _ = futures_util::FutureExt::now_or_never(urgent.notified());
        let Some(engine) = engine.upgrade() else {
            return;
        };
        {
            let _perf = crate::perf::span("status_fanout");
            if let Some(line) = engine.build_status_line(&project_root).await {
                build += 1;
                tx.send_replace(Some(Arc::new(StatusFrame { build, line })));
            }
        }
        drop(engine);
        tokio::select! {
            _ = tokio::time::sleep(STATUS_COALESCE) => {}
            _ = urgent.notified() => {}
        }
        pending = drain(&mut changes);
    }
}

/// Consumes every queued change signal; whether there were any.
fn drain(changes: &mut broadcast::Receiver<()>) -> bool {
    let mut any = false;
    loop {
        match changes.try_recv() {
            Ok(()) | Err(broadcast::error::TryRecvError::Lagged(_)) => any = true,
            Err(_) => return any,
        }
    }
}

/// Removes the feed once nobody listens. Decided under the feeds lock, where
/// new subscribers join, so none can join a feed that is going away.
fn retire(feeds: &StatusFeeds, project_root: &str, tx: &FrameSender) -> bool {
    let mut feeds = feeds.lock().unwrap_or_else(|e| e.into_inner());
    if tx.receiver_count() > 0 {
        return false;
    }
    remove_locked(&mut feeds, project_root, tx);
    true
}

fn remove(feeds: &StatusFeeds, project_root: &str, tx: &FrameSender) {
    remove_locked(
        &mut feeds.lock().unwrap_or_else(|e| e.into_inner()),
        project_root,
        tx,
    );
}

/// Removes this feed's entry, never a newer feed's for the same project.
fn remove_locked(feeds: &mut HashMap<String, Feed>, project_root: &str, tx: &FrameSender) {
    if feeds
        .get(project_root)
        .is_some_and(|f| Arc::ptr_eq(&f.tx, tx))
    {
        feeds.remove(project_root);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pu_core::types::{AgentEntry, Manifest, WorktreeEntry};
    use tempfile::TempDir;

    fn agent(id: &str) -> AgentEntry {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "name": id,
            "agentType": "claude",
            "status": "running",
            "prompt": "a long prompt nobody reads in a status event",
            "startedAt": "2026-01-01T00:00:00Z",
        }))
        .unwrap()
    }

    fn project() -> (TempDir, String) {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().to_string_lossy().into_owned();
        std::fs::create_dir_all(pu_core::paths::pu_dir(tmp.path())).unwrap();
        let mut m = Manifest::new(root.clone());
        m.agents.insert("ag-root".into(), agent("ag-root"));
        let mut worktree: WorktreeEntry = serde_json::from_value(serde_json::json!({
            "id": "wt-1",
            "name": "one",
            "path": tmp.path().join("wt-1"),
            "branch": "pu/one",
            "baseBranch": "main",
            "status": "active",
            "agents": {},
            "createdAt": "2026-01-01T00:00:00Z",
        }))
        .unwrap();
        worktree.agents.insert("ag-wt".into(), agent("ag-wt"));
        m.worktrees.insert("wt-1".into(), worktree);
        pu_core::manifest::write_manifest(tmp.path(), &m).unwrap();
        (tmp, root)
    }

    async fn next_frame(rx: &mut StatusReceiver) -> Arc<StatusFrame> {
        tokio::time::timeout(Duration::from_secs(5), rx.changed())
            .await
            .expect("a status event within 5s")
            .expect("feed alive");
        rx.borrow_and_update().clone().expect("a built frame")
    }

    fn latest(rx: &StatusReceiver) -> u64 {
        rx.borrow().as_ref().map_or(0, |f| f.build)
    }

    /// Subscribes `n` clients and waits until every one has its first event
    /// and the feed has gone quiet.
    async fn subscribed(engine: &Arc<Engine>, root: &str, n: usize) -> Vec<StatusReceiver> {
        let mut subs = Vec::new();
        for _ in 0..n {
            let mut rx = engine.subscribe_status(root).await;
            next_frame(&mut rx).await;
            subs.push(rx);
        }
        tokio::time::sleep(STATUS_COALESCE * 3).await;
        for rx in &mut subs {
            rx.mark_unchanged();
        }
        subs
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn given_one_change_and_three_subscribers_should_build_once_and_send_each_the_same_event()
    {
        let (_tmp, root) = project();
        let engine = Arc::new(Engine::new());
        let mut subs = subscribed(&engine, &root, 3).await;
        let before = latest(&subs[0]);

        engine.notify_status_change(&root).await;

        let mut frames = Vec::new();
        for rx in &mut subs {
            frames.push(next_frame(rx).await);
        }
        assert_eq!(frames[0].build, before + 1, "built once");
        assert!(frames.iter().all(|f| Arc::ptr_eq(f, &frames[0])));
        tokio::time::sleep(STATUS_COALESCE * 3).await;
        assert_eq!(latest(&subs[0]), before + 1, "and not again");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn given_a_burst_of_ten_changes_should_build_once_at_once_and_once_for_the_rest() {
        let (_tmp, root) = project();
        let engine = Arc::new(Engine::new());
        let mut subs = subscribed(&engine, &root, 3).await;
        let before = latest(&subs[0]);

        // The first change is built at once...
        engine.notify_status_change(&root).await;
        assert_eq!(next_frame(&mut subs[0]).await.build, before + 1);
        // ...and the other nine land inside the window that build opened
        // (sent back to back: no timer, so no OS timer resolution, decides).
        let started = tokio::time::Instant::now();
        for _ in 1..10 {
            engine.notify_status_change(&root).await;
        }
        assert!(
            started.elapsed() < STATUS_COALESCE,
            "the burst fits one window"
        );
        tokio::time::sleep(STATUS_COALESCE * 4).await;

        for rx in &subs {
            assert_eq!(latest(rx), before + 2, "the other nine share one build");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn given_an_agent_exit_inside_the_coalescing_window_should_build_at_once() {
        let (_tmp, root) = project();
        let engine = Arc::new(Engine::new());
        let mut subs = subscribed(&engine, &root, 1).await;
        let (exit_tx, exit_rx) = watch::channel(None);
        engine.watch_natural_exit(&root, "ag-root", 4242, exit_rx);
        // A change opens a coalescing window...
        engine.notify_status_change(&root).await;
        next_frame(&mut subs[0]).await;
        let built = tokio::time::Instant::now();

        // ...and the exit inside it does not wait for the window to close.
        exit_tx.send(Some(0)).unwrap();
        next_frame(&mut subs[0]).await;

        let waited = built.elapsed();
        assert!(waited < STATUS_COALESCE * 3 / 4, "waited {waited:?}");
    }

    /// MESH-ISSUE.55: an exit pushes twice (at once, then after its manifest
    /// write). On a quiet feed the hurry finds no window to cut short; it must
    /// not leave one cut short in advance, or the second push skips the
    /// window and builds again at once.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn given_an_agent_exit_on_a_quiet_feed_should_fold_its_second_push_into_the_window() {
        let (tmp, root) = project();
        pu_core::manifest::update_manifest(tmp.path(), |mut m| {
            m.agents.get_mut("ag-root").unwrap().pid = Some(4242);
            m
        })
        .unwrap();
        let engine = Arc::new(Engine::new());
        let mut subs = subscribed(&engine, &root, 1).await;
        let before = latest(&subs[0]);
        let (exit_tx, exit_rx) = watch::channel(None);
        engine.watch_natural_exit(&root, "ag-root", 4242, exit_rx);
        // The exit's manifest write waits for this lock, so its second push
        // comes after the first build. Without it, a write that finished
        // before the feed drained its first push folded both into one build,
        // and no second frame ever came (Windows CI, run 49546727841).
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(pu_core::paths::manifest_lock_path(tmp.path()))
            .unwrap();
        fs4::FileExt::lock(&lock).unwrap();

        exit_tx.send(Some(0)).unwrap();
        assert_eq!(next_frame(&mut subs[0]).await.build, before + 1, "at once");
        fs4::FileExt::unlock(&lock).unwrap();
        let built = tokio::time::Instant::now();
        let second = next_frame(&mut subs[0]).await;
        let waited = built.elapsed();

        assert_eq!(second.build, before + 2);
        let event: serde_json::Value = serde_json::from_slice(&second.line).unwrap();
        assert_eq!(
            event["agents"][0]["status"], "broken",
            "built after the write"
        );
        assert!(
            waited >= STATUS_COALESCE * 3 / 4,
            "the second push waited out the window: {waited:?}"
        );
        tokio::time::sleep(STATUS_COALESCE * 3).await;
        assert_eq!(latest(&subs[0]), before + 2, "and nothing more");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn given_a_status_event_should_leave_out_every_prompt() {
        let (_tmp, root) = project();
        let engine = Arc::new(Engine::new());
        let mut rx = engine.subscribe_status(&root).await;

        let frame = next_frame(&mut rx).await;

        let event: serde_json::Value = serde_json::from_slice(&frame.line).unwrap();
        assert_eq!(event["type"], "status_event");
        assert_eq!(event["agents"][0]["id"], "ag-root");
        assert!(event["agents"][0]["prompt"].is_null());
        let worktree_agent = &event["worktrees"][0]["agents"]["ag-wt"];
        assert_eq!(worktree_agent["id"], "ag-wt");
        assert!(worktree_agent["prompt"].is_null());
        assert_eq!(frame.line.last(), Some(&b'\n'));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn given_a_new_subscriber_should_send_it_the_state_as_it_is_now() {
        let (tmp, root) = project();
        let engine = Arc::new(Engine::new());
        let _first = subscribed(&engine, &root, 1).await;
        // Another process adds an agent without telling the daemon.
        pu_core::manifest::update_manifest(tmp.path(), |mut m| {
            m.agents.insert("ag-new".into(), agent("ag-new"));
            m
        })
        .unwrap();

        let mut late = engine.subscribe_status(&root).await;
        let frame = next_frame(&mut late).await;

        let event: serde_json::Value = serde_json::from_slice(&frame.line).unwrap();
        let ids: Vec<_> = event["agents"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["id"].as_str().unwrap().to_owned())
            .collect();
        assert!(ids.contains(&"ag-new".to_owned()), "{ids:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn given_init_of_a_known_project_should_push_status() {
        // Init reconciles agents a previous daemon left behind, in the manifest.
        let (_tmp, root) = project();
        let engine = Arc::new(Engine::new());
        let mut changes = engine.status_change_receiver(&root).await;

        engine.handle_init(&root).await;

        tokio::time::timeout(Duration::from_secs(2), changes.recv())
            .await
            .expect("init pushes status")
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn given_the_change_channel_closed_should_end_the_feed_not_recreate_it() {
        let (_tmp, root) = project();
        let engine = Arc::new(Engine::new());
        let mut subs = subscribed(&engine, &root, 1).await;

        engine.status_channels.lock().await.remove(&root);

        tokio::time::timeout(Duration::from_secs(5), subs[0].changed())
            .await
            .expect("the subscriber's stream ends")
            .expect_err("the feed is gone");
        assert!(!engine.status_feeds.lock().unwrap().contains_key(&root));
        assert!(!engine.status_channels.lock().await.contains_key(&root));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn given_every_subscriber_left_should_stop_the_feed() {
        let (_tmp, root) = project();
        let engine = Arc::new(Engine::new());
        let subs = subscribed(&engine, &root, 2).await;

        drop(subs);
        engine.notify_status_change(&root).await;

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while engine.status_feeds.lock().unwrap().contains_key(&root) {
            assert!(tokio::time::Instant::now() < deadline, "feed never retired");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // A later subscriber starts a fresh feed.
        let mut rx = engine.subscribe_status(&root).await;
        assert_eq!(next_frame(&mut rx).await.build, 1);
    }
}
