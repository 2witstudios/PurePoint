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
    let count = || {
        let text = String::from_utf8_lossy(&buffer.read_from(0).0).into_owned();
        text.matches(marker).count()
    };
    tokio::time::timeout(Duration::from_secs(20), async {
        while count() < at_least {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{marker} appeared fewer than {at_least} times"));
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
