//! Pull request events for chat triggers (TRIG-2): one `gh` read per pull
//! request, turned into occurrences by a pure evaluator.

pub(crate) mod evaluate;
pub(crate) mod gh;
pub(crate) mod policy;
pub(crate) mod scheduler;
mod service;
pub(crate) use service::discard_watches;
pub(crate) mod untrusted;

use chrono::{DateTime, Utc};

/// One reading of a pull request, as `gh` returned it. Every string in it came
/// from GitHub and is untrusted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PrReading {
    pub number: u64,
    pub url: String,
    pub title: String,
    pub state: PrState,
    /// When it was last merged or closed, as GitHub says: one close each.
    pub closed_at: Option<DateTime<Utc>>,
    pub head_sha: String,
    pub mergeable: Mergeable,
    /// The newest run of each check on the head commit.
    pub checks: Vec<Check>,
    /// `checks` lists every check: GitHub had no more to give.
    pub checks_complete: bool,
    pub reviews: Vec<Review>,
    /// Conversation comments and review thread comments that belong to no
    /// review in `reviews`.
    pub comments: Vec<Comment>,
    /// The signed-in `gh` user: their own reviews and comments are not events.
    pub viewer: String,
    /// When the daemon read it.
    pub read_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PrState {
    Open,
    Merged,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mergeable {
    Clean,
    Conflicting,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Check {
    /// `Workflow / job` for an Actions run; the context for a status.
    pub name: String,
    pub outcome: CheckOutcome,
    pub required: bool,
    pub url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CheckOutcome {
    Pending,
    Passed,
    Failed,
    /// Neither a failure nor a pass: it never fires, and holds checks passed.
    Cancelled,
    /// Skipped or neutral: neither blocks nor fails.
    Neutral,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Author {
    pub login: String,
    /// Has write access to the repository, or is on the owner's allowed
    /// review-bot list: only then is their text quoted.
    pub trusted: bool,
    /// Their reviews and comments wake a chat: someone who can write to the
    /// repository, or a bot.
    pub wakes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Review {
    pub id: String,
    pub author: Author,
    pub verdict: ReviewVerdict,
    /// When it was submitted.
    pub at: DateTime<Utc>,
    pub body: String,
    pub url: String,
    /// Its inline comments.
    pub comments: Vec<Comment>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReviewVerdict {
    Approved,
    ChangesRequested,
    Commented,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Comment {
    pub id: String,
    pub author: Author,
    pub at: DateTime<Utc>,
    pub body: String,
    pub url: String,
    /// The file an inline comment is on.
    pub path: Option<String>,
}
