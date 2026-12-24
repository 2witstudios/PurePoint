//! The pure part of the watch: the state recorded after the last reading and
//! a fresh reading in, occurrences and the new state out.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use super::untrusted;
use super::{
    Author, Check, CheckOutcome, Comment, Mergeable, PrReading, PrState, Review, ReviewVerdict,
};

/// The pull request events a reading can produce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PrEvent {
    ChecksFailed,
    ChecksPassed,
    Review,
    Conflict,
    Closed,
}

/// One event, with the stable key the executor dedupes it by and the facts
/// added below the trigger's message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Occurrence {
    pub event: PrEvent,
    pub key: String,
    pub facts: String,
    /// A plain comment (or a review that only comments): wakes made only of
    /// these are counted towards the comment limit.
    pub comment: bool,
}

/// What a pull request's watch has already seen, persisted between readings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct WatchState {
    head_sha: String,
    /// Checks reported failed on `head_sha`.
    failed: BTreeSet<String>,
    /// Checks passed was reported on `head_sha`.
    passed: bool,
    /// The last definite reading was conflicting.
    conflicting: bool,
    /// Review and comment ids in the last reading.
    seen: BTreeSet<String>,
    closed: bool,
}

impl WatchState {
    /// Merged or closed: nothing more to watch.
    pub(crate) fn closed(&self) -> bool {
        self.closed
    }
}

/// The most inline comments listed under one review.
const INLINE_LISTED: usize = 10;

/// Evaluate `reading` against `previous`. With no previous state (a new link,
/// or a chat resuming) the current state is reported once, checks, conflict
/// and close, but reviews and comments already there are not replayed.
pub(crate) fn evaluate(
    previous: Option<&WatchState>,
    reading: &PrReading,
) -> (Vec<Occurrence>, WatchState) {
    let fresh = WatchState::default();
    let prev = previous.unwrap_or(&fresh);
    let same_head = prev.head_sha == reading.head_sha;
    let mut next = WatchState {
        head_sha: reading.head_sha.clone(),
        failed: if same_head {
            prev.failed.clone()
        } else {
            BTreeSet::new()
        },
        passed: same_head && prev.passed,
        conflicting: match reading.mergeable {
            Mergeable::Conflicting => true,
            Mergeable::Clean => false,
            Mergeable::Unknown => same_head && prev.conflicting,
        },
        seen: reading
            .reviews
            .iter()
            .map(|r| r.id.clone())
            .chain(reading.comments.iter().map(|c| c.id.clone()))
            .collect(),
        closed: reading.state != PrState::Open,
    };
    let mut out = Vec::new();
    let pr = pr_line(reading);

    if previous.is_some() {
        let others = |author: &Author| !author.login.eq_ignore_ascii_case(&reading.viewer);
        for review in &reading.reviews {
            if others(&review.author) && !prev.seen.contains(&review.id) {
                out.push(review_occurrence(&pr, review));
            }
        }
        for comment in &reading.comments {
            if others(&comment.author) && !prev.seen.contains(&comment.id) {
                out.push(comment_occurrence(&pr, comment));
            }
        }
    }

    if reading.state != PrState::Open {
        if !prev.closed {
            let what = if reading.state == PrState::Merged {
                "merged"
            } else {
                "closed without merging"
            };
            out.push(Occurrence {
                event: PrEvent::Closed,
                key: format!("closed:{}", reading.number),
                facts: format!("{pr} was {what}."),
                comment: false,
            });
        }
        return (out, next);
    }

    let sha = short_sha(&reading.head_sha);
    for check in &reading.checks {
        if check.outcome == CheckOutcome::Failed && next.failed.insert(check.name.clone()) {
            out.push(Occurrence {
                event: PrEvent::ChecksFailed,
                key: format!("checks_failed:{}:{}", check.name, reading.head_sha),
                facts: with_link(
                    format!(
                        "Check {} failed on {pr} at {sha}.",
                        untrusted::inline(&check.name, untrusted::INLINE_MAX_CHARS)
                    ),
                    check.url.as_deref(),
                ),
                comment: false,
            });
        }
    }

    if !next.passed && gate_passed(&reading.checks) {
        next.passed = true;
        out.push(Occurrence {
            event: PrEvent::ChecksPassed,
            key: format!("checks_passed:{}", reading.head_sha),
            facts: format!("Checks passed on {pr} at {sha}."),
            comment: false,
        });
    }

    if next.conflicting && !(same_head && prev.conflicting) {
        out.push(Occurrence {
            event: PrEvent::Conflict,
            key: format!("conflict:{}", reading.head_sha),
            facts: format!("{pr} has a merge conflict with its base branch at {sha}."),
            comment: false,
        });
    }

    (out, next)
}

/// The required checks have all finished without failing, or every check has
/// when none is required. No checks at all is not a pass.
fn gate_passed(checks: &[Check]) -> bool {
    let required: Vec<&Check> = checks.iter().filter(|c| c.required).collect();
    let gate: Vec<&Check> = if required.is_empty() {
        checks.iter().collect()
    } else {
        required
    };
    !gate.is_empty()
        && gate
            .iter()
            .all(|c| matches!(c.outcome, CheckOutcome::Passed | CheckOutcome::Neutral))
        && gate.iter().any(|c| c.outcome == CheckOutcome::Passed)
}

fn pr_line(reading: &PrReading) -> String {
    format!(
        "PR #{} {}",
        reading.number,
        untrusted::inline(&reading.title, untrusted::INLINE_MAX_CHARS)
    )
}

fn short_sha(sha: &str) -> String {
    sha.chars()
        .filter(char::is_ascii_hexdigit)
        .take(7)
        .collect()
}

fn with_link(mut line: String, link: Option<&str>) -> String {
    if let Some(link) = link.and_then(untrusted::url) {
        line.push('\n');
        line.push_str(link);
    }
    line
}

/// The author's words, quoted when they are trusted; otherwise a line saying
/// why they are not.
fn body(out: &mut String, author: &Author, text: &str) {
    if text.trim().is_empty() {
        return;
    }
    out.push('\n');
    if author.trusted {
        out.push_str(&untrusted::quote(text));
    } else {
        let _ = write!(
            out,
            "Not quoted: {} has no write access. Open the link to read it.",
            untrusted::login(&author.login)
        );
    }
}

fn review_occurrence(pr: &str, review: &Review) -> Occurrence {
    let who = untrusted::login(&review.author.login);
    let did = match review.verdict {
        ReviewVerdict::Approved => "approved",
        ReviewVerdict::ChangesRequested => "requested changes on",
        ReviewVerdict::Commented => "reviewed",
    };
    let mut facts = with_link(format!("{who} {did} {pr}."), Some(&review.url));
    body(&mut facts, &review.author, &review.body);
    for comment in review.comments.iter().take(INLINE_LISTED) {
        facts.push('\n');
        facts.push_str(&with_link(inline_heading(comment), Some(&comment.url)));
        body(&mut facts, &comment.author, &comment.body);
    }
    if review.comments.len() > INLINE_LISTED {
        let _ = write!(
            facts,
            "\nAnd {} more comments.",
            review.comments.len() - INLINE_LISTED
        );
    }
    Occurrence {
        event: PrEvent::Review,
        key: format!("review:{}", review.id),
        facts,
        comment: review.verdict == ReviewVerdict::Commented,
    }
}

fn comment_occurrence(pr: &str, comment: &Comment) -> Occurrence {
    let who = untrusted::login(&comment.author.login);
    let line = match &comment.path {
        Some(path) => format!(
            "{who} commented on {} in {pr}.",
            untrusted::inline(path, untrusted::INLINE_MAX_CHARS)
        ),
        None => format!("{who} commented on {pr}."),
    };
    let mut facts = with_link(line, Some(&comment.url));
    body(&mut facts, &comment.author, &comment.body);
    Occurrence {
        event: PrEvent::Review,
        key: format!("review:{}", comment.id),
        facts,
        comment: true,
    }
}

fn inline_heading(comment: &Comment) -> String {
    match &comment.path {
        Some(path) => format!(
            "On {}:",
            untrusted::inline(path, untrusted::INLINE_MAX_CHARS)
        ),
        None => "Comment:".into(),
    }
}

#[cfg(test)]
mod tests;
