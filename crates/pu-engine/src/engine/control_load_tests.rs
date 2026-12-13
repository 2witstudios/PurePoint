//! MESH-STATE's finish line (C13, C15): with 30 agents saturating their
//! output, how long a write takes to reach the terminal through the agent's
//! command boundary (p50, p99, max) and how long a takeover takes. Not a
//! gating check: run on demand and nightly (perf.yml), numbers in DAEMON-011.
//! Its commit-heavy variant (MESH-ISSUE.25) has N worktrees of one repository
//! committing at once and counts the daemon's `projects_changed` pushes.
//! One at a time, so neither skews the other's numbers:
//!
//!   cargo test -p pu-engine --lib load_tests -- --ignored --nocapture --test-threads=1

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

/// Both load tests report to one file (`PU_LOAD_RESULTS`), so each appends.
fn append_results(path: &std::ffi::OsStr, lines: &str) {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    writeln!(file, "{lines}").unwrap();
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
        append_results(&path, &format!("{write_line}\n{takeover_line}"));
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

const WORKTREES: usize = 10;
const COMMITS_PER_WORKTREE: usize = 20;

fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=load", "-c", "user.email=load@example.com"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// DAEMON-011's commit-heavy variant (MESH-ISSUE.25): N worktrees of one
/// repository, each tracking `origin/main`, all committing at once. Every
/// commit changes its root's upstream divergence, so every one is a pushed
/// change; the daemon's coalescer must keep `projects_changed` to at most
/// one push a second across all of them, with the identity cache still
/// current.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "load test (MESH-ISSUE.25): on demand and nightly, not gating"]
async fn load_worktrees_of_one_repo_committing_push_at_most_once_a_second() {
    let tmp = TempDir::new().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let seed = base.join("seed");
    std::fs::create_dir_all(&seed).unwrap();
    git(&seed, &["init", "-q", "-b", "main"]);
    git(&seed, &["commit", "-q", "--allow-empty", "-m", "seed"]);
    git(&base, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
    let origin = base.join("origin.git").to_string_lossy().into_owned();
    git(&seed, &["push", "-q", &origin, "main"]);
    git(&base, &["clone", "-q", &origin, "app"]);
    let app = base.join("app");

    let engine = Arc::new(Engine::new());
    let mut roots = Vec::with_capacity(WORKTREES);
    for n in 0..WORKTREES {
        let dir = base.join(format!("wt{n}"));
        let path = dir.to_string_lossy().into_owned();
        git(
            &app,
            &[
                "worktree",
                "add",
                "-q",
                "--track",
                "-b",
                &format!("w{n}"),
                &path,
                "origin/main",
            ],
        );
        let response = engine
            .handle_request(Request::Init {
                project_root: path.clone(),
            })
            .await;
        assert!(
            matches!(response, Response::InitResult { .. }),
            "{response:?}"
        );
        roots.push((dir, path));
    }
    // Past the registrations' own pushes.
    tokio::time::sleep(Duration::from_millis(1_500)).await;

    let mut pushes = engine.subscribe_projects();
    let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorder = {
        let sent = sent.clone();
        tokio::spawn(async move {
            while pushes.recv().await.is_ok() {
                sent.lock().unwrap().push(Instant::now());
            }
        })
    };

    // Each worktree commits as fast as it can: commit, then wait until the
    // daemon's cache shows it (that time is the sample), then the next.
    let started = Instant::now();
    let last_commit_started = Arc::new(std::sync::Mutex::new(started));
    let mut tasks = Vec::new();
    for (dir, root) in roots.clone() {
        let engine = Arc::clone(&engine);
        let last_commit_started = Arc::clone(&last_commit_started);
        tasks.push(tokio::spawn(async move {
            let mut samples = Vec::with_capacity(COMMITS_PER_WORKTREE);
            for n in 1..=COMMITS_PER_WORKTREE {
                let commit_started = Instant::now();
                {
                    let mut latest = last_commit_started.lock().unwrap();
                    if *latest < commit_started {
                        *latest = commit_started;
                    }
                }
                let head = {
                    let dir = dir.clone();
                    tokio::task::spawn_blocking(move || {
                        git(&dir, &["commit", "-q", "--allow-empty", "-m", "load"]);
                        git(&dir, &["rev-parse", "HEAD"])
                    })
                    .await
                    .unwrap()
                };
                let committed = Instant::now();
                loop {
                    let cached = engine.cached_git_identity(&root);
                    let current = cached.as_ref().is_some_and(|i| {
                        i.head.as_deref() == Some(head.as_str())
                            && i.upstream.as_ref().is_some_and(|u| u.ahead as usize == n)
                    });
                    if current {
                        break;
                    }
                    assert!(
                        committed.elapsed() < Duration::from_secs(10),
                        "{root} stale: {cached:?}"
                    );
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                samples.push(committed.elapsed());
            }
            samples
        }));
    }
    let mut visible = Vec::new();
    for task in tasks {
        visible.extend(task.await.unwrap());
    }
    let committing = started.elapsed();
    // The trailing push for the last changes.
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    recorder.abort();
    let sent = sent.lock().unwrap().clone();

    let gaps: Vec<Duration> = sent.windows(2).map(|p| p[1] - p[0]).collect();
    let min_gap = gaps.iter().min().copied().unwrap_or_default();
    let changes = WORKTREES * COMMITS_PER_WORKTREE;
    let visible_line = summary("commit visible in the identity cache", visible);
    let push_line = format!(
        "projects_changed: {} pushes for {changes} changes in {committing:.2?} ({:.2}/s), min gap {min_gap:.2?}",
        sent.len(),
        sent.len() as f64 / (committing.as_secs_f64() + 1.5),
    );
    eprintln!(
        "MESH-ISSUE.25 load ({WORKTREES} worktrees of one repo, {COMMITS_PER_WORKTREE} commits each):"
    );
    eprintln!("  {visible_line}");
    eprintln!("  {push_line}");
    if let Some(path) = std::env::var_os("PU_LOAD_RESULTS") {
        append_results(&path, &format!("{visible_line}\n{push_line}"));
    }

    // The coalescer's bound is the one thing asserted.
    assert!(!sent.is_empty());
    assert!(min_gap >= Duration::from_millis(950), "{gaps:?}");
    // And the last change was pushed after it started: `last_commit_started`
    // is taken before `git commit` runs, so the daemon cannot observe and push
    // that commit earlier, and post-join scheduling delays cannot skew it.
    let last_change = *last_commit_started.lock().unwrap();
    let last = *sent.last().unwrap();
    assert!(last >= last_change, "{sent:?}");
}
