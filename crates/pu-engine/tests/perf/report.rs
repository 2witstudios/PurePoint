//! Turning samples into a verdict: percentiles, the budget check, the
//! human-readable table and the JSON for machines.

use std::collections::BTreeMap;

use super::budgets::{Budget, TOLERANCE, Unit};

/// Nearest-rank percentile (`p` in 0..=100): always an observed sample, and
/// with 10 runs p95 is the slowest one.
pub fn percentile(samples: &[f64], p: f64) -> f64 {
    if samples.is_empty() {
        return f64::NAN;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// p95 inside budget.
    Within,
    /// Over budget but inside the tolerance.
    Over,
    /// More than the tolerance over budget, on a goal not yet enforced.
    Missed,
    /// More than the tolerance over budget on an enforced goal: fails the run.
    Failed,
    /// The scenario itself broke, so there is no number.
    Error,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Within => "within",
            Status::Over => "over (≤20%)",
            Status::Missed => "missed (not enforced)",
            Status::Failed => "FAILED",
            Status::Error => "ERROR",
        }
    }
}

pub fn judge(budget: &Budget, p95: f64) -> Status {
    if p95 <= budget.limit {
        Status::Within
    } else if p95 <= budget.limit * (1.0 + TOLERANCE) {
        Status::Over
    } else if budget.enforced {
        Status::Failed
    } else {
        Status::Missed
    }
}

#[derive(Debug, Clone)]
pub struct GoalResult {
    pub budget: &'static Budget,
    pub samples: Vec<f64>,
    pub error: Option<String>,
}

impl GoalResult {
    pub fn p50(&self) -> f64 {
        percentile(&self.samples, 50.0)
    }

    pub fn p95(&self) -> f64 {
        percentile(&self.samples, 95.0)
    }

    pub fn status(&self) -> Status {
        if self.error.is_some() || self.samples.is_empty() {
            Status::Error
        } else {
            judge(self.budget, self.p95())
        }
    }
}

fn number(value: f64, unit: Unit) -> String {
    if value.is_nan() {
        return "—".into();
    }
    match unit {
        Unit::Millis => format!("{value:.0}ms"),
        Unit::Ratio => format!("{value:.2}×"),
        Unit::Count => format!("{value:.0}"),
    }
}

/// A Markdown table: readable in a terminal and in a GitHub step summary.
pub fn table(results: &[GoalResult]) -> String {
    let mut out = String::from(
        "| Goal | Interval | Runs | p50 | p95 | Budget | Enforced | Status |\n\
         |---|---|---|---|---|---|---|---|\n",
    );
    for r in results {
        let b = r.budget;
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {}{} | {} | {} |\n",
            b.goal,
            b.interval,
            r.samples.len(),
            number(r.p50(), b.unit),
            number(r.p95(), b.unit),
            if b.unit == Unit::Count { "≤ " } else { "" },
            number(b.limit, b.unit),
            if b.enforced { "yes" } else { "no" },
            match &r.error {
                Some(e) => format!("ERROR: {}", e.replace('|', "\\|").replace('\n', " ")),
                None => r.status().label().to_owned(),
            },
        ));
    }
    out
}

/// One line per goal that makes the run fail.
pub fn failures(results: &[GoalResult]) -> Vec<String> {
    results
        .iter()
        .filter(|r| matches!(r.status(), Status::Failed | Status::Error))
        .map(|r| match &r.error {
            Some(e) => format!("{}: {e}", r.budget.goal),
            None => format!(
                "{}: p95 {} is more than {:.0}% over its {} budget",
                r.budget.goal,
                number(r.p95(), r.budget.unit),
                TOLERANCE * 100.0,
                number(r.budget.limit, r.budget.unit),
            ),
        })
        .collect()
}

/// One timed operation reported by the daemon (`pu_engine::perf`).
#[derive(Debug, Clone, PartialEq)]
pub struct PerfEvent {
    pub op: String,
    pub elapsed_us: u64,
    /// When it ended, in Unix microseconds.
    pub at_us: u64,
}

/// Parses a daemon log line carrying a perf event; `None` for anything else.
pub fn parse_perf_line(line: &str) -> Option<PerfEvent> {
    let plain = strip_ansi(line);
    let rest = plain.split_once(" perf ")?.1;
    let mut op = None;
    let mut elapsed_us = None;
    let mut at_us = None;
    for field in rest.split_whitespace() {
        let Some((key, value)) = field.split_once('=') else {
            continue;
        };
        let value = value.trim_matches('"');
        match key {
            "op" => op = Some(value.to_owned()),
            "elapsed_us" => elapsed_us = value.parse().ok(),
            "at_us" => at_us = value.parse().ok(),
            _ => {}
        }
    }
    Some(PerfEvent {
        op: op?,
        elapsed_us: elapsed_us?,
        at_us: at_us?,
    })
}

fn strip_ansi(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // CSI: ESC [ params final-byte
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Per-operation engine timings: count, p50 and p95 in milliseconds.
pub fn span_summary(events: &[PerfEvent]) -> BTreeMap<String, (usize, f64, f64)> {
    let mut by_op: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for e in events {
        by_op
            .entry(e.op.clone())
            .or_default()
            .push(e.elapsed_us as f64 / 1000.0);
    }
    by_op
        .into_iter()
        .map(|(op, ms)| {
            let summary = (ms.len(), percentile(&ms, 50.0), percentile(&ms, 95.0));
            (op, summary)
        })
        .collect()
}

pub fn to_json(
    results: &[GoalResult],
    spans: &BTreeMap<String, (usize, f64, f64)>,
    runs: usize,
) -> serde_json::Value {
    let finite = |v: f64| if v.is_finite() { Some(v) } else { None };
    serde_json::json!({
        "schema": 1,
        "generated_at": chrono::Utc::now().to_rfc3339(),
        "commit": std::env::var("GITHUB_SHA").ok(),
        "machine": {
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "cpus": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0),
            "runner": std::env::var("RUNNER_NAME").ok(),
        },
        "runs": runs,
        "tolerance": TOLERANCE,
        "results": results.iter().map(|r| serde_json::json!({
            "goal": r.budget.goal,
            "interval": r.budget.interval,
            "unit": r.budget.unit.suffix(),
            "budget": r.budget.limit,
            "enforced": r.budget.enforced,
            "p50": finite(r.p50()),
            "p95": finite(r.p95()),
            "samples": r.samples,
            "status": r.status().label(),
            "error": r.error,
        })).collect::<Vec<_>>(),
        "engine_spans_ms": spans.iter().map(|(op, (count, p50, p95))| (op.clone(), serde_json::json!({
            "count": count, "p50": p50, "p95": p95,
        }))).collect::<serde_json::Map<_, _>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Budget = Budget {
        goal: "T",
        interval: "test",
        limit: 100.0,
        unit: Unit::Millis,
        enforced: false,
    };
    const ENFORCED: Budget = Budget {
        enforced: true,
        ..MS
    };

    #[test]
    fn given_ten_samples_should_take_nearest_rank_percentiles() {
        // given
        let samples: Vec<f64> = (1..=10).rev().map(f64::from).collect();
        // when / then
        assert_eq!(percentile(&samples, 50.0), 5.0);
        assert_eq!(percentile(&samples, 95.0), 10.0);
    }

    #[test]
    fn given_twenty_samples_should_put_p95_on_the_nineteenth() {
        // given
        let samples: Vec<f64> = (1..=20).map(f64::from).collect();
        // when / then
        assert_eq!(percentile(&samples, 95.0), 19.0);
    }

    #[test]
    fn given_p95_inside_budget_should_be_within() {
        assert_eq!(judge(&ENFORCED, 100.0), Status::Within);
    }

    #[test]
    fn given_p95_up_to_twenty_percent_over_should_not_fail() {
        assert_eq!(judge(&ENFORCED, 120.0), Status::Over);
    }

    #[test]
    fn given_enforced_goal_more_than_twenty_percent_over_should_fail() {
        assert_eq!(judge(&ENFORCED, 121.0), Status::Failed);
    }

    #[test]
    fn given_unenforced_goal_far_over_budget_should_only_report_the_miss() {
        assert_eq!(judge(&MS, 1000.0), Status::Missed);
    }

    #[test]
    fn given_results_should_fail_only_enforced_misses_and_errors() {
        // given
        static ENFORCED_STATIC: Budget = ENFORCED;
        static MS_STATIC: Budget = MS;
        let results = vec![
            GoalResult {
                budget: &MS_STATIC,
                samples: vec![900.0],
                error: None,
            },
            GoalResult {
                budget: &ENFORCED_STATIC,
                samples: vec![500.0],
                error: None,
            },
            GoalResult {
                budget: &MS_STATIC,
                samples: vec![],
                error: Some("fake never drew its box".into()),
            },
        ];
        // when
        let failed = failures(&results);
        // then
        assert_eq!(failed.len(), 2, "{failed:?}");
        assert!(failed[0].contains("more than 20% over"), "{failed:?}");
        assert!(failed[1].contains("fake never drew its box"), "{failed:?}");
    }

    #[test]
    fn given_results_should_render_a_row_per_goal_with_status() {
        // given
        static MS_STATIC: Budget = MS;
        let results = vec![GoalResult {
            budget: &MS_STATIC,
            samples: vec![40.0, 60.0],
            error: None,
        }];
        // when
        let table = table(&results);
        // then
        assert!(
            table.contains("| T | test | 2 | 40ms | 60ms | 100ms | no | within |"),
            "{table}"
        );
    }

    #[test]
    fn given_daemon_perf_line_with_colors_should_parse_the_event() {
        // given
        let line = "\x1b[2m2026-12-06T10:00:00.000001Z\x1b[0m \x1b[34mDEBUG\x1b[0m perf \x1b[3mop\x1b[0m\x1b[2m=\x1b[0m\"spawn\" \x1b[3melapsed_us\x1b[0m\x1b[2m=\x1b[0m1500 \x1b[3mat_us\x1b[0m\x1b[2m=\x1b[0m42";
        // when / then
        assert_eq!(
            parse_perf_line(line),
            Some(PerfEvent {
                op: "spawn".into(),
                elapsed_us: 1500,
                at_us: 42,
            })
        );
    }

    #[test]
    fn given_ordinary_log_line_should_not_parse() {
        assert_eq!(
            parse_perf_line("2026-12-06T10:00:00Z  INFO starting pu-engine pid=1"),
            None
        );
    }

    #[test]
    fn given_events_should_summarize_each_op_in_millis() {
        // given
        let events = vec![
            PerfEvent {
                op: "kill".into(),
                elapsed_us: 2000,
                at_us: 0,
            },
            PerfEvent {
                op: "kill".into(),
                elapsed_us: 4000,
                at_us: 0,
            },
        ];
        // when
        let summary = span_summary(&events);
        // then
        assert_eq!(summary["kill"], (2, 2.0, 4.0));
    }
}
