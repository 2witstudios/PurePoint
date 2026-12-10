//! MESH-STATE's finish line (C13, C15): with 30 agents saturating their
//! output, how long a write takes to reach the terminal through the agent's
//! command boundary (p50, p99, max) and how long a takeover takes. Not a
//! gating check: run on demand and nightly (perf.yml), numbers in DAEMON-011.
//!
//!   cargo test -p pu-engine --lib load_tests -- --ignored --nocapture

use std::time::{Duration, Instant};

use pu_core::protocol::{Request, Response};
use tempfile::TempDir;

use super::*;
use crate::engine_state::Limits;

const AGENTS: usize = 30;
const WRITES_PER_AGENT: usize = 40;

fn percentile(sorted: &[Duration], p: f64) -> Duration {
    let index = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[index]
}

fn summary(name: &str, mut samples: Vec<Duration>) -> String {
    samples.sort();
    format!(
        "{name}: n={} p50={:.2?} p99={:.2?} max={:.2?}",
        samples.len(),
        percentile(&samples, 0.50),
        percentile(&samples, 0.99),
        samples.last().copied().unwrap_or_default(),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "load test (MESH-STATE finish line): on demand and nightly, not gating"]
async fn load_30_agents_saturating_output_write_p99_and_takeover() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let engine = Arc::new(Engine::new());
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

    // 30 agents, each printing as fast as its terminal takes it.
    let mut agents = Vec::with_capacity(AGENTS);
    for _ in 0..AGENTS {
        let spawned = engine
            .handle_request(
                serde_json::from_value(serde_json::json!({
                    "type": "spawn", "project_root": root, "agent": "terminal",
                    "prompt": "", "root": true,
                    "command": "yes pu-load-output-pu-load-output-pu-load-output",
                }))
                .unwrap(),
            )
            .await;
        let Response::SpawnResult { agent_id, .. } = spawned else {
            panic!("{spawned:?}")
        };
        agents.push(agent_id);
    }
    // Let output reach a steady state.
    tokio::time::sleep(Duration::from_secs(2)).await;

    // Writes to every agent at once: time from the call to the boundary's
    // reply that the bytes are in the terminal.
    let mut tasks = Vec::new();
    for agent_id in &agents {
        let (engine, agent_id) = (Arc::clone(&engine), agent_id.clone());
        tasks.push(tokio::spawn(async move {
            let pty = engine.agent_pty(&agent_id).await.unwrap();
            let mut samples = Vec::with_capacity(WRITES_PER_AGENT);
            for _ in 0..WRITES_PER_AGENT {
                let started = Instant::now();
                engine
                    .write_user_input(&agent_id, &pty, b"x")
                    .await
                    .unwrap();
                samples.push(started.elapsed());
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            samples
        }));
    }
    let mut writes = Vec::new();
    for task in tasks {
        writes.extend(task.await.unwrap());
    }

    // A takeover of each agent, still under load: durable epoch commit,
    // then the fence at the boundary.
    let mut takeovers = Vec::with_capacity(AGENTS);
    for agent_id in &agents {
        let started = Instant::now();
        engine.take_control(agent_id, "local", None).await.unwrap();
        takeovers.push(started.elapsed());
    }

    let write_line = summary("write to PTY", writes.clone());
    let takeover_line = summary("takeover", takeovers.clone());
    eprintln!("MESH-STATE load ({AGENTS} agents saturating output):");
    eprintln!("  {write_line}");
    eprintln!("  {takeover_line}");
    if let Some(path) = std::env::var_os("PU_LOAD_RESULTS") {
        std::fs::write(path, format!("{write_line}\n{takeover_line}\n")).unwrap();
    }

    engine
        .handle_request(Request::Kill {
            project_root: root.clone(),
            target: pu_core::protocol::KillTarget::All,
            exclude: vec![],
        })
        .await;
    // The contract's budgets (C15) are the reference, not a gate here.
    let mut sorted = writes;
    sorted.sort();
    assert!(percentile(&sorted, 0.99) < CHUNK_TIMEOUT_FOR_REPORT);
}

/// A write that took longer than one chunk timeout would have been reported
/// partial: the one bound this test does assert.
const CHUNK_TIMEOUT_FOR_REPORT: Duration = Duration::from_secs(2);
