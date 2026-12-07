//! Every perf budget, in one place (Goals and Audit report, Part 1.3).
//!
//! The ratchet: a goal fails the run only when `enforced` is true and its p95
//! is more than [`TOLERANCE`] over budget. Goals that miss today are reported
//! but not enforced. The PR that brings a goal inside budget flips it to
//! `enforced: true`, so it can never silently regress again. Goals already
//! inside budget at the baseline (PERF-MEASURE-1, locally and on CI) start
//! enforced.

/// How far over budget an enforced goal's p95 may land before the run fails.
pub const TOLERANCE: f64 = 0.20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Millis,
    /// A multiple of another measured interval (AG-4: of one spawn), or of
    /// what a design allows (AG-8 burst: status builds per coalescing window).
    Ratio,
    /// A count per event (AG-8: manifest reads per state change).
    Count,
}

impl Unit {
    pub fn suffix(self) -> &'static str {
        match self {
            Unit::Millis => "ms",
            Unit::Ratio => "×",
            Unit::Count => "",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Budget {
    pub goal: &'static str,
    pub interval: &'static str,
    pub limit: f64,
    pub unit: Unit,
    pub enforced: bool,
}

pub const BUDGETS: &[Budget] = &[
    Budget {
        goal: "AG-2",
        interval: "spawn request → worktree created and PTY started",
        limit: 1000.0,
        unit: Unit::Millis,
        enforced: true,
    },
    Budget {
        goal: "AG-3",
        interval: "input box ready → 4KB prompt submitted",
        limit: 400.0,
        unit: Unit::Millis,
        enforced: false,
    },
    Budget {
        goal: "AG-4",
        interval: "5 spawns with prompts → all delivered, ÷ one spawn",
        limit: 1.5,
        unit: Unit::Ratio,
        enforced: false,
    },
    Budget {
        goal: "AG-5 send",
        interval: "`pu send <id>` round trip, 20 projects",
        limit: 50.0,
        unit: Unit::Millis,
        enforced: true,
    },
    Budget {
        goal: "AG-5 status",
        interval: "`pu status <id>` round trip, 20 projects",
        limit: 50.0,
        unit: Unit::Millis,
        enforced: false,
    },
    Budget {
        goal: "AG-5 logs",
        interval: "`pu logs <id>` round trip, 20 projects",
        limit: 50.0,
        unit: Unit::Millis,
        enforced: true,
    },
    Budget {
        goal: "AG-6",
        interval: "kill 5 agents → all exited and reported",
        limit: 1000.0,
        unit: Unit::Millis,
        enforced: false,
    },
    Budget {
        goal: "AG-7",
        interval: "worktree delete (200MB of small files) → command returns",
        limit: 300.0,
        unit: Unit::Millis,
        enforced: false,
    },
    Budget {
        goal: "AG-8",
        interval: "agent exit → status event at every subscriber (3)",
        limit: 100.0,
        unit: Unit::Millis,
        enforced: true,
    },
    Budget {
        goal: "AG-8 reads",
        interval: "manifest reads per state change (3 subscribers)",
        limit: 1.0,
        unit: Unit::Count,
        enforced: true,
    },
    Budget {
        goal: "AG-8 builds",
        interval: "status builds per state change (3 subscribers)",
        limit: 1.0,
        unit: Unit::Count,
        enforced: true,
    },
    Budget {
        goal: "AG-8 burst",
        interval: "status builds for 10 changes sent within 50ms ÷ (1 + one per 50ms they took to land), 3 subscribers",
        limit: 1.0,
        unit: Unit::Ratio,
        enforced: true,
    },
    Budget {
        goal: "LAUNCH-3",
        interval: "cold engine start → 5 suspended agents in 3 projects running",
        limit: 4000.0,
        unit: Unit::Millis,
        enforced: true,
    },
];

pub fn budget(goal: &str) -> &'static Budget {
    BUDGETS
        .iter()
        .find(|b| b.goal == goal)
        .unwrap_or_else(|| panic!("no budget for {goal}"))
}
