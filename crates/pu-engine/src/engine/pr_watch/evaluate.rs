//! The pure part of the watch: the state recorded after the last reading and
//! a fresh reading in, occurrences and the new state out.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use chrono::{DateTime, Utc};
use pu_core::types::{TriggerEvent, TriggerOccurrence};
use serde::{Deserialize, Serialize};

use super::untrusted;
use super::{
    Author, Check, CheckOutcome, Comment, Mergeable, PrReading, PrState, Review, ReviewVerdict,
};

/// One event, with the stable key the executor dedupes it by and the facts
/// added below the trigger's message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Occurrence {
    pub event: TriggerEvent,
    pub key: String,
    pub facts: String,
    /// A plain comment (or a review that only comments): wakes made only of
    /// these are counted towards the comment limit.
    pub comment: bool,
    /// When a review or comment was made; none for the pull request's state.
    pub made: Option<DateTime<Utc>>,
}

impl From<Occurrence> for TriggerOccurrence {
    fn from(occurrence: Occurrence) -> Self {
        Self {
            event: occurrence.event,
            key: occurrence.key,
            facts: occurrence.facts,
        }
    }
}

/// What a pull request's watch has already seen, persisted between readings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct WatchState {
    head_sha: String,
    /// Checks reported failed on `head_sha`.
    failed: BTreeSet<String>,
    /// Checks passed was reported on `head_sha`.
    passed: bool,
    /// Every check on `head_sha`, when the last reading listed them all and
    /// the gate passed: checks passed needs a second such reading.
    passing: Option<BTreeSet<String>>,
    /// The last definite reading was conflicting.
    conflicting: bool,
    /// When this run of conflicts was first read: a conflict that clears and
    /// comes back is another event, even on the same commit (C3.5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    conflict_since: Option<DateTime<Utc>>,
    /// The newest review or comment time seen. Nothing at or before it is an
    /// event, except ids not in `at_watermark` created at that very second.
    watermark: Option<DateTime<Utc>>,
    at_watermark: BTreeSet<String>,
    closed: bool,
}

impl WatchState {
    /// Merged or closed: nothing more to watch.
    pub(crate) fn closed(&self) -> bool {
        self.closed
    }

    /// The pull request was reopened: everything else seen stays.
    pub(crate) fn reopen(&mut self) {
        self.closed = false;
    }

    fn is_new(&self, id: &str, at: DateTime<Utc>) -> bool {
        match self.watermark {
            None => true,
            Some(mark) => at > mark || (at == mark && !self.at_watermark.contains(id)),
        }
    }
}

/// The most inline comments listed under one review.
const INLINE_LISTED: usize = 10;

/// Evaluate `reading` against `previous`. With no previous state (a new link,
/// or a chat resuming) the current state is reported once, checks, conflict
/// and close, but reviews and comments already there are not replayed; nor is
/// one created before the watch began that turns up later.
pub(crate) fn evaluate(
    previous: Option<&WatchState>,
    reading: &PrReading,
) -> (Vec<Occurrence>, WatchState) {
    let fresh = WatchState::default();
    let prev = previous.unwrap_or(&fresh);
    let same_head = prev.head_sha == reading.head_sha;
    let (watermark, at_watermark) = watermark(prev, reading);
    let mut next = WatchState {
        head_sha: reading.head_sha.clone(),
        failed: if same_head {
            prev.failed.clone()
        } else {
            BTreeSet::new()
        },
        passed: same_head && prev.passed,
        passing: None,
        conflicting: match reading.mergeable {
            Mergeable::Conflicting => true,
            Mergeable::Clean => false,
            Mergeable::Unknown => same_head && prev.conflicting,
        },
        conflict_since: None,
        watermark,
        at_watermark,
        closed: reading.state != PrState::Open,
    };
    let mut out = Vec::new();
    let pr = pr_line(reading);

    if previous.is_some() {
        let others = |author: &Author| !author.login.eq_ignore_ascii_case(&reading.viewer);
        for review in &reading.reviews {
            if others(&review.author) && prev.is_new(&review.id, review.at) {
                out.push(review_occurrence(&pr, review));
            }
        }
        for comment in &reading.comments {
            if others(&comment.author) && prev.is_new(&comment.id, comment.at) {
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
                event: TriggerEvent::Closed,
                key: closed_key(reading),
                facts: format!("{pr} was {what}."),
                comment: false,
                made: None,
            });
        }
        return (out, next);
    }

    let sha = short_sha(&reading.head_sha);
    for check in &reading.checks {
        if check.outcome == CheckOutcome::Failed && next.failed.insert(check.name.clone()) {
            out.push(Occurrence {
                event: TriggerEvent::ChecksFailed,
                key: format!("checks_failed:{}:{}", check.name, reading.head_sha),
                facts: with_link(
                    format!(
                        "Check {} failed on {pr} at {sha}.",
                        untrusted::inline(&check.name, untrusted::INLINE_MAX_CHARS)
                    ),
                    check.url.as_deref(),
                ),
                comment: false,
                made: None,
            });
        }
    }

    if reading.checks_complete && gate_passed(&reading.checks) {
        let names: BTreeSet<String> = reading.checks.iter().map(|c| c.name.clone()).collect();
        let settled = same_head && prev.passing.as_ref() == Some(&names);
        if settled && !next.passed {
            next.passed = true;
            out.push(checks_passed(reading));
        }
        next.passing = Some(names);
    }

    let ongoing = same_head && prev.conflicting;
    if next.conflicting {
        next.conflict_since = match prev.conflict_since {
            Some(since) if ongoing => Some(since),
            _ => Some(reading.read_at),
        };
    }
    if next.conflicting && !ongoing {
        out.push(conflict(reading, &pr, next.conflict_since));
    }

    (out, next)
}

/// One close: GitHub's time for it tells a close after a reopen apart.
fn closed_key(reading: &PrReading) -> String {
    match reading.closed_at {
        Some(at) => format!("closed:{}:{}", reading.number, at.timestamp()),
        None => format!("closed:{}", reading.number),
    }
}

fn conflict(reading: &PrReading, pr: &str, since: Option<DateTime<Utc>>) -> Occurrence {
    let since = since.unwrap_or(reading.read_at).timestamp();
    Occurrence {
        event: TriggerEvent::Conflict,
        key: format!("conflict:{}:{since}", reading.head_sha),
        facts: format!(
            "{pr} has a merge conflict with its base branch at {}.",
            short_sha(&reading.head_sha)
        ),
        comment: false,
        made: None,
    }
}

/// The current state for a chat that wasn't following: what `evaluate` gives
/// with no history, but checks passed and the conflict as `watch` (the state
/// after this reading) has them on this commit: settled over two readings,
/// and still known while GitHub hasn't worked out mergeability again.
pub(crate) fn current(watch: &WatchState, reading: &PrReading) -> Vec<Occurrence> {
    let mut out = evaluate(None, reading).0;
    out.retain(|occurrence| occurrence.event != TriggerEvent::Conflict);
    let open = reading.state == PrState::Open && watch.head_sha == reading.head_sha;
    if open && watch.passed {
        out.push(checks_passed(reading));
    }
    // The conflict the others heard of, under the same key.
    if open && watch.conflicting {
        out.push(conflict(reading, &pr_line(reading), watch.conflict_since));
    }
    out
}

fn checks_passed(reading: &PrReading) -> Occurrence {
    Occurrence {
        event: TriggerEvent::ChecksPassed,
        key: format!("checks_passed:{}", reading.head_sha),
        facts: format!(
            "Checks passed on {} at {}.",
            pr_line(reading),
            short_sha(&reading.head_sha)
        ),
        comment: false,
        made: None,
    }
}

/// The newest time among the previous watermark and every review, comment
/// and inline comment read, with the ids created at that time.
fn watermark(prev: &WatchState, reading: &PrReading) -> (Option<DateTime<Utc>>, BTreeSet<String>) {
    let items = reading
        .reviews
        .iter()
        .flat_map(|r| {
            std::iter::once((&r.id, r.at)).chain(r.comments.iter().map(|c| (&c.id, c.at)))
        })
        .chain(reading.comments.iter().map(|c| (&c.id, c.at)));
    let mut mark = prev.watermark;
    let mut ids = prev.at_watermark.clone();
    for (id, at) in items {
        if mark.is_none_or(|m| at > m) {
            mark = Some(at);
            ids.clear();
        }
        if mark == Some(at) {
            ids.insert(id.clone());
        }
    }
    (mark, ids)
}

/// The required checks have all finished and passed, or every check has when
/// none is required. A cancelled run is no pass; no checks at all is not one.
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
        event: TriggerEvent::Review,
        key: format!("review:{}", review.id),
        facts,
        comment: review.verdict == ReviewVerdict::Commented,
        made: Some(review.at),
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
        event: TriggerEvent::Review,
        key: format!("review:{}", comment.id),
        facts,
        comment: true,
        made: Some(comment.at),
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
