//! Daemon performance budgets (PERF epic, Goals and Audit report Part 1.3).
//!
//! Run: `cargo test -p pu-engine --test perf -- --ignored --nocapture`
//!
//! Every scenario drives the real `pu-engine` binary over its socket, in a
//! temp HOME, with `tests/fixtures/fake_tui.py` configured as the `claude`
//! agent: it draws Claude's input box and echoes what is submitted, so spawn,
//! prompt delivery, kill and resume run without a real Claude, Codex or
//! OpenCode. Each goal gets a fresh daemon, one discarded warm-up iteration
//! (LAUNCH-3 restarts the engine cold every iteration), then at least 10
//! timed runs. The daemon's own timings (`pu_engine::perf` spans, printed with
//! `PU_PERF_LOG=1`) are collected alongside.
//!
//! Output: a table (goal, p50, p95, budget, status) on stdout, plus
//! `target/perf/perf-results.json` and `perf-results.md` (or the JSON path in
//! `PU_PERF_RESULTS`, with the table beside it).
//!
//! Budgets live in one place, `tests/perf/budgets.rs`. The ratchet: every
//! number is always reported, but only goals marked `enforced: true` fail the
//! run, and only when their p95 is more than 20% over budget. Goals inside
//! budget at the baseline start enforced; the rest start unenforced, and the
//! PR that brings one inside its budget flips it to enforced, so from then on
//! the nightly job catches any regression. A scenario that breaks (a prompt not delivered, an agent that
//! never exits) always fails the run.
//!
//! Knobs: `PU_PERF_RUNS` (default and minimum 10), `PU_PERF_ONLY=AG-3,AG-8`
//! to run some scenarios, `PU_PERF_DAEMON_LOG=1` to echo the daemons' logs.
#![cfg(unix)]

#[path = "perf/budgets.rs"]
mod budgets;
#[path = "perf/daemon.rs"]
mod daemon;
#[path = "perf/goals.rs"]
mod goals;
#[path = "perf/report.rs"]
mod report;

use std::sync::{Arc, Mutex};

use report::GoalResult;

const MIN_RUNS: usize = 10;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "perf suite: cargo test -p pu-engine --test perf -- --ignored --nocapture"]
async fn perf_budgets() {
    let runs = std::env::var("PU_PERF_RUNS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(MIN_RUNS)
        .max(MIN_RUNS);
    let only: Option<Vec<String>> = std::env::var("PU_PERF_ONLY")
        .ok()
        .map(|v| v.split(',').map(|s| s.trim().to_owned()).collect());
    let ctx = goals::Ctx {
        runs,
        events: Arc::new(Mutex::new(Vec::new())),
    };

    let mut results = Vec::new();
    for &(scenario, goal_names) in goals::SCENARIOS {
        if only
            .as_ref()
            .is_some_and(|only| !only.iter().any(|o| o == scenario))
        {
            continue;
        }
        eprintln!("perf: {scenario} ({runs} runs)…");
        // Its own task, so a panicking scenario still leaves a report.
        let outcome = tokio::spawn(goals::run(scenario, ctx.clone()))
            .await
            .unwrap_or_else(|panic| Err(format!("scenario panicked: {panic}")));
        match outcome {
            Ok(samples) => {
                assert_eq!(samples.len(), goal_names.len(), "{scenario} samples");
                for (goal, samples) in goal_names.iter().zip(samples) {
                    results.push(GoalResult {
                        budget: budgets::budget(goal),
                        samples,
                        error: None,
                    });
                }
            }
            Err(error) => {
                for goal in goal_names.iter() {
                    results.push(GoalResult {
                        budget: budgets::budget(goal),
                        samples: vec![],
                        error: Some(error.clone()),
                    });
                }
            }
        }
    }

    let table = report::table(&results);
    let spans = report::span_summary(&ctx.events.lock().unwrap());
    let json = report::to_json(&results, &spans, runs);
    let json_path = std::env::var_os("PU_PERF_RESULTS")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
                .parent()
                .expect("target dir")
                .join("perf/perf-results.json")
        });
    if let Some(dir) = json_path.parent() {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(&json_path, serde_json::to_string_pretty(&json).unwrap()).unwrap();
    std::fs::write(json_path.with_extension("md"), &table).unwrap();

    println!("\n{table}");
    println!("Engine spans (ms): op count p50 p95");
    for (op, (count, p50, p95)) in &spans {
        println!("  {op:<16} {count:>5} {p50:>9.1} {p95:>9.1}");
    }
    println!("\nResults: {}", json_path.display());

    let failed = report::failures(&results);
    assert!(
        failed.is_empty(),
        "perf budgets failed:\n{}",
        failed.join("\n")
    );
}
