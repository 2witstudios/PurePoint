use std::time::Duration;

use pu_core::protocol::{Request, Response};
use tempfile::TempDir;

use super::*;
use crate::engine_state::Limits;

struct Agent {
    engine: Engine,
    agent_id: String,
    run_id: String,
    _tmp: TempDir,
}

async fn agent() -> Agent {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let engine = Engine::new();
    engine
        .init_engine_state_with(&tmp.path().join("home"), Limits::default())
        .await
        .unwrap();
    let root = root.to_string_lossy().to_string();
    engine
        .handle_request(Request::Init {
            project_root: root.clone(),
        })
        .await;
    let spawned = engine
        .handle_request(
            serde_json::from_value(serde_json::json!({
                "type": "spawn", "project_root": root, "agent": "terminal",
                "prompt": "", "root": true, "command": crate::test_helpers::ECHO_COMMAND,
            }))
            .unwrap(),
        )
        .await;
    let Response::SpawnResult { agent_id, .. } = spawned else {
        panic!("{spawned:?}")
    };
    let run_id = engine.run_state(&agent_id).run_id.unwrap();
    Agent {
        engine,
        agent_id,
        run_id,
        _tmp: tmp,
    }
}

fn line(marker: &str) -> Vec<u8> {
    let mut data = marker.as_bytes().to_vec();
    data.push(if cfg!(windows) { b'\r' } else { b'\n' });
    data
}

fn input(agent: &Agent, epoch: i64, writer_id: &str, seq: u64, marker: &str) -> SequencedInput {
    SequencedInput {
        run_id: agent.run_id.clone(),
        control_epoch: epoch,
        writer_id: writer_id.into(),
        seq,
        digest: format!("digest-{marker}"),
        data: line(marker),
    }
}

/// How many times `marker` appears in the agent's output, once it has
/// appeared at least `at_least` times.
async fn occurrences(agent: &Agent, marker: &str, at_least: usize) -> usize {
    let buffer = agent
        .engine
        .get_attach_handles(&agent.agent_id)
        .await
        .unwrap()
        .0;
    let text = || String::from_utf8_lossy(&buffer.read_from(0).0).into_owned();
    let count = || text().matches(marker).count();
    if tokio::time::timeout(Duration::from_secs(20), async {
        while count() < at_least {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .is_err()
    {
        // What the terminal did show tells a shell that never started (no
        // output, or no prompt) from input it dropped (MESH-ISSUE.45).
        let shown = text();
        let tail: String = shown
            .chars()
            .rev()
            .take(1500)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        panic!(
            "{marker} appeared fewer than {at_least} times; the agent's exit code is {:?}; it showed {} bytes, ending {tail:?}",
            agent
                .engine
                .sessions
                .lock()
                .await
                .get(&agent.agent_id)
                .map(|handle| *handle.exit_rx.borrow()),
            shown.len()
        );
    }
    // Give a duplicate write time to show up if one were made.
    tokio::time::sleep(Duration::from_millis(300)).await;
    count()
}

#[tokio::test(flavor = "multi_thread")]
async fn given_sequenced_input_should_write_once_and_ack_duplicates_without_writing() {
    let agent = agent().await;
    let writer = agent
        .engine
        .open_writer(&agent.agent_id, &agent.run_id, 0)
        .await
        .unwrap();

    let ack = agent
        .engine
        .sequenced_input(&agent.agent_id, input(&agent, 0, &writer, 1, "seq-one"))
        .await
        .unwrap();
    assert_eq!(ack.seq, 1);
    let again = agent
        .engine
        .sequenced_input(&agent.agent_id, input(&agent, 0, &writer, 1, "seq-one"))
        .await
        .unwrap();
    assert_eq!(again, ack, "an exact duplicate returns its earlier ack");
    // The terminal echoes the input and `cat` prints it back: one write is
    // seen twice on Unix and once on Windows; a second write would double it.
    let once = occurrences(&agent, "seq-one", 1).await;
    assert!(once <= 2, "written once: {once}");

    let conflict = agent
        .engine
        .sequenced_input(&agent.agent_id, input(&agent, 0, &writer, 1, "other"))
        .await
        .unwrap_err();
    assert_eq!(conflict.code(), crate::engine_state::codes::SEQ_CONFLICT);
    let gap = agent
        .engine
        .sequenced_input(&agent.agent_id, input(&agent, 0, &writer, 3, "three"))
        .await
        .unwrap_err();
    assert!(
        matches!(
            gap,
            ControlError::SeqGap {
                expected: 2,
                got: 3
            }
        ),
        "{gap}"
    );
    assert_eq!(gap.code(), crate::engine_state::codes::SEQ_GAP);
    let next = agent
        .engine
        .sequenced_input(&agent.agent_id, input(&agent, 0, &writer, 2, "seq-two"))
        .await
        .unwrap();
    assert_eq!(next.seq, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn given_takeover_should_advance_epoch_fence_the_writer_and_refuse_old_epoch_input() {
    let agent = agent().await;
    let old = agent
        .engine
        .open_writer(&agent.agent_id, &agent.run_id, 0)
        .await
        .unwrap();

    let view = agent
        .engine
        .take_control(&agent.agent_id, "local", None)
        .await
        .unwrap();
    assert_eq!(view.control_epoch, 1);
    assert_eq!(view.session_revision, 1);
    assert_eq!(view.run_id.as_deref(), Some(agent.run_id.as_str()));
    let status = agent.engine.run_state(&agent.agent_id);
    assert_eq!(status.control_epoch, Some(1));
    assert_eq!(status.session_revision, Some(1));
    let durable = agent
        .engine
        .engine_state()
        .unwrap()
        .agent_control(&agent.agent_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        durable.control_epoch, 1,
        "committed before it was acknowledged"
    );

    // Old epoch: refused with the current state.
    let stale = agent
        .engine
        .sequenced_input(&agent.agent_id, input(&agent, 0, &old, 1, "late"))
        .await
        .unwrap_err();
    assert_eq!(stale.code(), crate::engine_state::codes::STALE_EPOCH);
    assert_eq!(stale.current(), Some(&view));
    let Response::Error { message, .. } = stale.into_response() else {
        unreachable!()
    };
    assert!(message.contains("\"control_epoch\":1"), "{message}");

    // Current epoch but the fenced writer: refused.
    let fenced = agent
        .engine
        .sequenced_input(&agent.agent_id, input(&agent, 1, &old, 1, "late"))
        .await
        .unwrap_err();
    assert_eq!(fenced.code(), crate::engine_state::codes::STALE_WRITER);

    // A writer opened at the old epoch is refused too.
    let reopen = agent
        .engine
        .open_writer(&agent.agent_id, &agent.run_id, 0)
        .await
        .unwrap_err();
    assert_eq!(reopen.code(), crate::engine_state::codes::STALE_EPOCH);
    let fresh = agent
        .engine
        .open_writer(&agent.agent_id, &agent.run_id, 1)
        .await
        .unwrap();
    agent
        .engine
        .sequenced_input(&agent.agent_id, input(&agent, 1, &fresh, 1, "fresh"))
        .await
        .unwrap();
}

/// C13: raw input may land between a delivery's chunks, but it is fenced
/// like anything else. After a takeover, raw input from the old writer (old
/// epoch, or the fenced writer at the new one) is refused and never reaches
/// the terminal, while the new writer's lands. Only local input with no
/// epoch fields acts at the current epoch (the compatibility rule).
#[tokio::test(flavor = "multi_thread")]
async fn given_takeover_should_refuse_the_old_writers_raw_input_and_land_the_new_writers() {
    let agent = agent().await;
    let old = agent
        .engine
        .open_writer(&agent.agent_id, &agent.run_id, 0)
        .await
        .unwrap();
    agent
        .engine
        .sequenced_input(&agent.agent_id, input(&agent, 0, &old, 1, "raw-before"))
        .await
        .unwrap();
    assert!(occurrences(&agent, "raw-before", 1).await >= 1);

    agent
        .engine
        .take_control(&agent.agent_id, "local", None)
        .await
        .unwrap();
    let old_epoch = agent
        .engine
        .sequenced_input(&agent.agent_id, input(&agent, 0, &old, 2, "raw-stale"))
        .await
        .unwrap_err();
    assert_eq!(old_epoch.code(), crate::engine_state::codes::STALE_EPOCH);
    let old_writer = agent
        .engine
        .sequenced_input(&agent.agent_id, input(&agent, 1, &old, 2, "raw-stale"))
        .await
        .unwrap_err();
    assert_eq!(old_writer.code(), crate::engine_state::codes::STALE_WRITER);

    let new = agent
        .engine
        .open_writer(&agent.agent_id, &agent.run_id, 1)
        .await
        .unwrap();
    agent
        .engine
        .sequenced_input(&agent.agent_id, input(&agent, 1, &new, 1, "raw-after"))
        .await
        .unwrap();
    assert!(occurrences(&agent, "raw-after", 1).await >= 1);
    // The refused input never reached the terminal.
    assert_eq!(occurrences(&agent, "raw-stale", 0).await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn given_second_writer_should_fence_the_first_and_wrong_run_be_stale_run() {
    let agent = agent().await;
    let first = agent
        .engine
        .open_writer(&agent.agent_id, &agent.run_id, 0)
        .await
        .unwrap();
    let second = agent
        .engine
        .open_writer(&agent.agent_id, &agent.run_id, 0)
        .await
        .unwrap();
    assert_ne!(first, second);
    assert!(second.starts_with("w-"));
    let fenced = agent
        .engine
        .sequenced_input(&agent.agent_id, input(&agent, 0, &first, 1, "x"))
        .await
        .unwrap_err();
    assert_eq!(fenced.code(), crate::engine_state::codes::STALE_WRITER);

    let wrong_run = agent
        .engine
        .open_writer(&agent.agent_id, "r-aaaaaaaaaaaaaaaa", 0)
        .await
        .unwrap_err();
    assert_eq!(wrong_run.code(), crate::engine_state::codes::STALE_RUN);
    let mut stale = input(&agent, 0, &second, 1, "x");
    stale.run_id = "r-aaaaaaaaaaaaaaaa".into();
    let refused = agent
        .engine
        .sequenced_input(&agent.agent_id, stale)
        .await
        .unwrap_err();
    assert_eq!(refused.code(), crate::engine_state::codes::STALE_RUN);
}

#[tokio::test(flavor = "multi_thread")]
async fn given_revision_moved_on_should_refuse_with_stale_revision() {
    let agent = agent().await;
    agent.engine.check_revision(&agent.agent_id, 0).unwrap();
    agent
        .engine
        .take_control(&agent.agent_id, "local", None)
        .await
        .unwrap();
    let error = agent.engine.check_revision(&agent.agent_id, 0).unwrap_err();
    assert_eq!(error.code(), crate::engine_state::codes::STALE_REVISION);
    agent.engine.check_revision(&agent.agent_id, 1).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn given_unknown_writer_should_be_stale_writer() {
    // Writers belong to an incarnation: an ID this daemon never issued, such
    // as one from before a restart, is refused.
    let agent = agent().await;
    let error = agent
        .engine
        .sequenced_input(
            &agent.agent_id,
            input(&agent, 0, "w-aaaaaaaaaaaaaaaa", 1, "x"),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code(), crate::engine_state::codes::STALE_WRITER);
}

#[tokio::test(flavor = "multi_thread")]
async fn given_no_engine_state_should_refuse_control() {
    let engine = Engine::new();
    let error = engine
        .take_control("ag-x", "local", None)
        .await
        .unwrap_err();
    assert!(matches!(error, ControlError::NoState), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn given_text_delivery_should_leave_a_settled_operation_record() {
    let agent = agent().await;
    assert!(
        agent
            .engine
            .deliver_text(&agent.agent_id, "hello")
            .await
            .unwrap()
    );
    let missing = agent
        .engine
        .deliver_text("ag-missing", "hello")
        .await
        .unwrap();
    assert!(!missing);
    let records: Vec<(String, String, String)> = agent
        .engine
        .engine_state()
        .unwrap()
        .call(|conn| {
            let mut statement = conn.prepare(
                "SELECT principal, state, result FROM operations
                 WHERE kind = 'deliver_text' ORDER BY created_at, op_id",
            )?;
            let rows = statement.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .await
        .unwrap();
    let outcomes: Vec<(&str, &str)> = records
        .iter()
        .map(|(principal, state, _)| (principal.as_str(), state.as_str()))
        .collect();
    assert!(outcomes.contains(&("local", "completed")), "{records:?}");
    assert!(outcomes.contains(&("local", "failed")), "{records:?}");
    assert!(
        records
            .iter()
            .any(|(_, state, result)| state == "completed" && result.contains("\"written\"")),
        "{records:?}"
    );
}

/// Rev 2.2.3 (4): the initial prompt of an agent without a readable input
/// box is injected in the background, but still as an ordinary durable
/// delivery under the run's epoch, not a raw write.
#[tokio::test(flavor = "multi_thread")]
async fn given_a_spawn_prompt_should_deliver_it_as_a_durable_operation() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let engine = Engine::new();
    engine
        .init_engine_state_with(&tmp.path().join("home"), Limits::default())
        .await
        .unwrap();
    let root = root.to_string_lossy().to_string();
    engine
        .handle_request(Request::Init {
            project_root: root.clone(),
        })
        .await;
    let spawned = engine
        .handle_request(
            serde_json::from_value(serde_json::json!({
                "type": "spawn", "project_root": root, "agent": "terminal",
                "prompt": "echo spawn-prompt-marker", "root": true,
            }))
            .unwrap(),
        )
        .await;
    let Response::SpawnResult { agent_id, .. } = spawned else {
        panic!("{spawned:?}")
    };
    let records = || async {
        engine
            .engine_state()
            .unwrap()
            .call(|conn| {
                let mut statement = conn.prepare(
                    "SELECT state, COALESCE(result, '') FROM operations WHERE kind = 'deliver_text'",
                )?;
                let rows = statement.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
                Ok(rows.collect::<Result<Vec<(String, String)>, _>>()?)
            })
            .await
            .unwrap()
    };
    let settled = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let rows = records().await;
            if rows.iter().any(|(state, _)| state != "accepted") {
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the spawn prompt was never recorded as a delivery");
    assert_eq!(settled.len(), 1, "{settled:?}");
    assert_eq!(settled[0].0, "completed", "{settled:?}");
    assert!(settled[0].1.contains("\"written\""), "{settled:?}");
    let agent = Agent {
        run_id: engine.run_state(&agent_id).run_id.unwrap(),
        engine,
        agent_id,
        _tmp: tmp,
    };
    assert!(occurrences(&agent, "spawn-prompt-marker", 1).await >= 1);
}

/// A terminal in front of an agent's real one that records every write and
/// can hold the `hold_at`-th write until released.
struct Tap {
    inner: crate::pty_manager::Pty,
    writes: std::sync::Mutex<Vec<Vec<u8>>>,
    delay: Duration,
    hold_at: Option<usize>,
    reached: std::sync::Mutex<Option<std::sync::mpsc::SyncSender<()>>>,
    release: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>,
}

impl Tap {
    fn new(inner: crate::pty_manager::Pty) -> Self {
        Self {
            inner,
            writes: Default::default(),
            delay: Duration::ZERO,
            hold_at: None,
            reached: Default::default(),
            release: Default::default(),
        }
    }

    fn before_write(&self, data: &[u8]) {
        let index = {
            let mut writes = self.writes.lock().unwrap();
            writes.push(data.to_vec());
            writes.len()
        };
        if Some(index) == self.hold_at {
            if let Some(reached) = self.reached.lock().unwrap().take() {
                let _ = reached.send(());
            }
            if let Some(release) = self.release.lock().unwrap().take() {
                let _ = release.recv();
            }
        }
        std::thread::sleep(self.delay);
    }
}

impl crate::pty_manager::PtyHandle for Tap {
    fn write(&self, data: &[u8]) -> std::io::Result<()> {
        self.before_write(data);
        self.inner.write(data)
    }
    fn write_fenced(
        &self,
        data: &[u8],
        fence: &crate::pty_manager::ChunkFence,
    ) -> std::io::Result<()> {
        self.before_write(data);
        self.inner.write_fenced(data, fence)
    }
    fn fence(&self, run_id: &str, control_epoch: i64) -> bool {
        self.inner.fence(run_id, control_epoch)
    }
    fn barrier(&self) -> bool {
        self.inner.barrier()
    }
    fn resize(&self, cols: u16, rows: u16) -> std::io::Result<()> {
        self.inner.resize(cols, rows)
    }
    fn size(&self) -> Option<(u16, u16)> {
        self.inner.size()
    }
    fn reader(&self) -> std::io::Result<Box<dyn std::io::Read + Send>> {
        self.inner.reader()
    }
    fn pid(&self) -> u32 {
        self.inner.pid()
    }
}

async fn install(agent: &Agent, tap: impl FnOnce(crate::pty_manager::Pty) -> Tap) -> Arc<Tap> {
    let mut sessions = agent.engine.sessions.lock().await;
    let handle = sessions.get_mut(&agent.agent_id).unwrap();
    let tap = Arc::new(tap(handle.pty()));
    handle.set_pty(tap.clone());
    tap
}

async fn delivery_results(agent: &Agent) -> Vec<(String, String)> {
    agent
        .engine
        .engine_state()
        .unwrap()
        .call(|conn| {
            let mut statement = conn.prepare(
                "SELECT state, result FROM operations
                 WHERE kind = 'deliver_text' ORDER BY created_at, op_id",
            )?;
            let rows = statement.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .await
        .unwrap()
}

/// C13 condition 1: every chunk a delivery sends carries its run, epoch and
/// writer; after a takeover the next one is refused with `STALE_EPOCH`, and
/// the delivery ends `partial{written_bytes}`, never retried.
#[tokio::test(flavor = "multi_thread")]
async fn given_takeover_mid_delivery_should_refuse_the_next_chunk_and_settle_partial() {
    let agent = agent().await;
    let (reached, at_second) = std::sync::mpsc::sync_channel(1);
    let (release, released) = std::sync::mpsc::sync_channel(1);
    let tap = install(&agent, |inner| Tap {
        hold_at: Some(2),
        reached: std::sync::Mutex::new(Some(reached)),
        release: std::sync::Mutex::new(Some(released)),
        ..Tap::new(inner)
    })
    .await;

    // The text goes out first, then Enter: Enter is held until control moves.
    let engine = Arc::new(agent);
    let delivering = {
        let agent = Arc::clone(&engine);
        tokio::spawn(async move { agent.engine.deliver_text(&agent.agent_id, "hello").await })
    };
    tokio::task::spawn_blocking(move || at_second.recv().unwrap())
        .await
        .unwrap();
    let view = engine
        .engine
        .take_control(&engine.agent_id, "local", None)
        .await
        .unwrap();
    assert_eq!(view.control_epoch, 1);
    release.send(()).unwrap();

    let delivered = delivering.await.unwrap();
    let error = delivered.expect_err("the delivery ends at the refused chunk");
    assert!(error.to_string().contains("STALE_EPOCH"), "{error}");
    let results = delivery_results(&engine).await;
    let (state, result) = results.last().unwrap();
    assert_eq!(state, "failed");
    let result: serde_json::Value = serde_json::from_str(result).unwrap();
    assert_eq!(result["outcome"], "partial");
    assert_eq!(result["written_bytes"], 5);
    assert_eq!(result["reason"], "STALE_EPOCH");
    // Never retried: nothing was written after the refused Enter.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(tap.writes.lock().unwrap().len(), 2);
    // Raw keys carry no epoch and still land after the takeover.
    let pty = engine.engine.agent_pty(&engine.agent_id).await.unwrap();
    engine
        .engine
        .write_user_input(&engine.agent_id, &pty, &line("after-takeover"))
        .await
        .unwrap();
    assert!(occurrences(&engine, "after-takeover", 1).await >= 1);
}

/// C13 condition 2: two deliveries to one agent never interleave.
#[tokio::test(flavor = "multi_thread")]
async fn given_two_concurrent_deliveries_should_never_interleave_their_writes() {
    let agent = agent().await;
    let tap = install(&agent, |inner| Tap {
        delay: Duration::from_millis(5),
        ..Tap::new(inner)
    })
    .await;
    let first = "a".repeat(600);
    let second = "b".repeat(600);
    let (one, two) = tokio::join!(
        agent.engine.deliver_text(&agent.agent_id, &first),
        agent.engine.deliver_text(&agent.agent_id, &second),
    );
    assert!(one.unwrap() && two.unwrap());

    // Each delivery's writes (its text, then Enter) are contiguous.
    let owner = |write: &Vec<u8>| match write.first() {
        Some(b'a') => 'a',
        Some(b'b') => 'b',
        _ => '\r',
    };
    let writes = tap.writes.lock().unwrap().clone();
    let sequence: Vec<char> = writes.iter().map(owner).collect();
    let mut runs: Vec<char> = Vec::new();
    for (i, who) in sequence.iter().enumerate() {
        let who = if *who == '\r' { sequence[i - 1] } else { *who };
        if runs.last() != Some(&who) {
            runs.push(who);
        }
    }
    assert_eq!(runs.len(), 2, "interleaved: {sequence:?}");
}

/// C13 condition 3: a delivery waiting on the screen does not hold the
/// command boundary: resize, raw input and output draining go on meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn given_a_delivery_waiting_on_the_screen_should_not_block_resize_input_or_output() {
    let agent = agent().await;
    // `cat` never draws a Claude input box, so a screen-confirmed delivery
    // waits on the screen until it gives up.
    {
        let mut sessions = agent.engine.sessions.lock().await;
        sessions.get_mut(&agent.agent_id).unwrap().screen_aware = true;
    }
    let agent = Arc::new(agent);
    let waiting = {
        let agent = Arc::clone(&agent);
        tokio::spawn(async move {
            agent
                .engine
                .deliver_text(&agent.agent_id, "never-typed")
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !waiting.is_finished(),
        "the delivery should still be waiting"
    );

    let started = std::time::Instant::now();
    let resized = agent.engine.handle_resize(&agent.agent_id, 100, 30).await;
    assert!(matches!(resized, Response::Ok), "{resized:?}");
    let pty = agent.engine.agent_pty(&agent.agent_id).await.unwrap();
    agent
        .engine
        .write_user_input(&agent.agent_id, &pty, &line("while-waiting"))
        .await
        .unwrap();
    // Output keeps draining: the echo of the raw input shows up.
    assert!(occurrences(&agent, "while-waiting", 1).await >= 1);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "blocked behind the delivery for {:?}",
        started.elapsed()
    );
    assert!(
        !waiting.is_finished(),
        "the delivery was still waiting throughout"
    );
    waiting.abort();
}

/// P0 gate A4: a delivery whose record cannot be written is refused for any
/// principal but the local one, and nothing reaches the agent; a local
/// delivery still goes ahead.
#[tokio::test(flavor = "multi_thread")]
async fn given_an_unrecordable_delivery_should_refuse_a_peer_and_let_local_through() {
    let agent = agent().await;
    let state = agent.engine.engine_state().unwrap().clone();
    let deliverer = agent.engine.deliverer();
    let fail_next = || {
        state
            .faults
            .begin_delivery
            .store(true, std::sync::atomic::Ordering::SeqCst)
    };

    fail_next();
    let refused = deliverer
        .deliver_as("peer:m-peer", &agent.agent_id, "peer-unrecorded")
        .await;
    assert!(
        matches!(refused, Err(crate::delivery::DeliveryError::NotRecorded(_))),
        "{refused:?}"
    );

    fail_next();
    assert!(
        deliverer
            .deliver_as("local", &agent.agent_id, "local-unrecorded")
            .await
            .unwrap()
    );
    // A delivery's echo is not observable as one run of text through a
    // Windows console (`findstr` under ConPTY), so the local echo is checked
    // on Unix; `Ok(true)` above says it was written everywhere.
    if cfg!(unix) {
        assert!(occurrences(&agent, "local-unrecorded", 1).await >= 1);
    }
    assert_eq!(occurrences(&agent, "peer-unrecorded", 0).await, 0);
}

/// P0 gate A5: a sequenced input that stops part-way is recorded with its
/// partial ack and the sequence advances, so a retry of the same seq and
/// digest gets that ack and nothing is typed twice.
#[tokio::test(flavor = "multi_thread")]
async fn given_a_partial_sequenced_input_should_ack_its_retry_as_partial_without_retyping() {
    let agent = agent().await;
    let state = agent.engine.engine_state().unwrap().clone();
    let writer = agent
        .engine
        .open_writer(&agent.agent_id, &agent.run_id, 0)
        .await
        .unwrap();

    *state.faults.partial_input.lock().unwrap() = Some(5);
    let failed = agent
        .engine
        .sequenced_input(&agent.agent_id, input(&agent, 0, &writer, 1, "pmark-full"))
        .await
        .unwrap_err();
    assert!(matches!(failed, ControlError::Io(_)), "{failed}");

    let retry = agent
        .engine
        .sequenced_input(&agent.agent_id, input(&agent, 0, &writer, 1, "pmark-full"))
        .await
        .unwrap();
    assert_eq!(
        retry,
        InputAck {
            seq: 1,
            written: 5,
            partial: true
        },
        "the retry gets the recorded partial ack"
    );

    // The next seq is 2: the partial "pmark" is finished by "-tail". A
    // Windows console repaints the two writes separately, so each half is
    // looked for on its own.
    let next = agent
        .engine
        .sequenced_input(&agent.agent_id, input(&agent, 0, &writer, 2, "-tail"))
        .await
        .unwrap();
    assert_eq!(next.seq, 2);
    assert!(occurrences(&agent, "pmark", 1).await >= 1);
    assert!(occurrences(&agent, "-tail", 1).await >= 1);
    assert_eq!(
        occurrences(&agent, "pmark-full", 0).await,
        0,
        "never re-typed"
    );
}

/// MESH-ISSUE.64 probe (draft only): the partial-input scenario, many times
/// at once on Windows. For each run: did `-tail` show, did `pmark` land in
/// the console before findstr attached (before the title), and, on a miss,
/// does a later line still echo (input lost) or not (console stuck)?
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "MESH-ISSUE.64 probe"]
async fn m64_stress() {
    use futures_util::StreamExt;
    let runs: usize = std::env::var("M64_RUNS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(200);
    let results: Vec<(bool, bool, bool, Option<bool>, String)> =
        futures_util::stream::iter(0..runs)
            .map(|_| async move {
                let agent = agent().await;
                let state = agent.engine.engine_state().unwrap().clone();
                let buffer = agent
                    .engine
                    .get_attach_handles(&agent.agent_id)
                    .await
                    .unwrap()
                    .0;
                let text = || String::from_utf8_lossy(&buffer.read_from(0).0).into_owned();
                let writer = agent
                    .engine
                    .open_writer(&agent.agent_id, &agent.run_id, 0)
                    .await
                    .unwrap();
                let before_any = text().is_empty();
                *state.faults.partial_input.lock().unwrap() = Some(5);
                let _ = agent
                    .engine
                    .sequenced_input(&agent.agent_id, input(&agent, 0, &writer, 1, "pmark-full"))
                    .await;
                agent
                    .engine
                    .sequenced_input(&agent.agent_id, input(&agent, 0, &writer, 1, "pmark-full"))
                    .await
                    .unwrap();
                agent
                    .engine
                    .sequenced_input(&agent.agent_id, input(&agent, 0, &writer, 2, "-tail"))
                    .await
                    .unwrap();
                let wait = |m: &'static str, secs| {
                    let text = &text;
                    async move {
                        tokio::time::timeout(Duration::from_secs(secs), async {
                            while !text().contains(m) {
                                tokio::time::sleep(Duration::from_millis(20)).await;
                            }
                        })
                        .await
                        .is_ok()
                    }
                };
                let tail = wait("-tail", 10).await;
                let shown = text();
                let early = match (shown.find("pmark"), shown.find("\u{1b}]0;")) {
                    (Some(p), Some(t)) => p < t,
                    _ => false,
                };
                let later = if tail {
                    None
                } else {
                    agent
                        .engine
                        .sequenced_input(
                            &agent.agent_id,
                            input(&agent, 0, &writer, 3, "later-line"),
                        )
                        .await
                        .unwrap();
                    Some(wait("later-line", 10).await)
                };
                (
                    tail,
                    early,
                    before_any,
                    later,
                    if tail { String::new() } else { text() },
                )
            })
            .buffer_unordered(8)
            .collect()
            .await;
    let misses: Vec<_> = results.iter().filter(|r| !r.0).collect();
    let early = results.iter().filter(|r| r.1).count();
    let early_miss = misses.iter().filter(|r| r.1).count();
    eprintln!(
        "M64 runs {runs}: misses {} | pmark before the title in {early} runs ({early_miss} of the misses) | output empty before the first write in {} runs",
        misses.len(),
        results.iter().filter(|r| r.2).count()
    );
    for (_, early, before_any, later, shown) in &misses {
        eprintln!(
            "M64 miss: early {early} empty-before {before_any} later-line echoed {later:?}: {shown:?}"
        );
    }
}
