//! When to read a pull request next, and when a watch or a chat's pull request
//! triggers must pause instead.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::evaluate::Occurrence;
use super::gh::GhError;

/// The usual time between reads of one pull request.
pub(crate) const READ_INTERVAL: Duration = Duration::from_secs(120);
/// The longest wait after rate limits.
pub(crate) const MAX_BACKOFF: Duration = Duration::from_secs(30 * 60);
/// Failed reads in a row before the watch pauses.
pub(crate) const FAILED_READS_LIMIT: u32 = 8;
/// Wakes made only of comments, in a row, before a chat's triggers pause.
pub(crate) const COMMENT_WAKES_LIMIT: u32 = 10;

/// Why pull request triggers stop until a person resumes them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Pause {
    /// `FAILED_READS_LIMIT` reads failed; the last one's detail.
    GithubFailures(String),
    /// `gh` is missing or signed out.
    GithubUnavailable,
    CommentLimit,
}

/// Read bookkeeping for one pull request, shared by every chat following it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReadHealth {
    failures: u32,
    /// Rate limits in a row: each doubles the wait.
    limited: u32,
}

/// What to do after a read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NextRead {
    After(Duration),
    Pause(Pause),
}

impl ReadHealth {
    /// Count a read's outcome. Rate limits delay the next read and never
    /// count as failures.
    pub(crate) fn record<T>(&mut self, result: &Result<T, GhError>) -> NextRead {
        match result {
            Ok(_) => {
                *self = Self::default();
                NextRead::After(READ_INTERVAL)
            }
            Err(GhError::RateLimited) => {
                self.limited = self.limited.saturating_add(1);
                let factor = 1u32 << self.limited.min(5);
                NextRead::After((READ_INTERVAL * factor).min(MAX_BACKOFF))
            }
            Err(GhError::Missing | GhError::SignedOut) => {
                *self = Self::default();
                NextRead::Pause(Pause::GithubUnavailable)
            }
            Err(GhError::Failed(detail)) => {
                self.limited = 0;
                self.failures += 1;
                if self.failures >= FAILED_READS_LIMIT {
                    self.failures = 0;
                    NextRead::Pause(Pause::GithubFailures(detail.clone()))
                } else {
                    NextRead::After(READ_INTERVAL)
                }
            }
        }
    }
}

/// One chat's run of comment-only wakes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CommentStreak(u32);

impl CommentStreak {
    /// Count a wake (the occurrences delivered together to one chat). The
    /// wake that reaches the limit is delivered, then the chat's pull request
    /// triggers pause.
    pub(crate) fn record(&mut self, wake: &[Occurrence]) -> Option<Pause> {
        if wake.is_empty() {
            return None;
        }
        if !wake.iter().all(|o| o.comment) {
            self.0 = 0;
            return None;
        }
        self.0 += 1;
        (self.0 >= COMMENT_WAKES_LIMIT).then(|| {
            self.0 = 0;
            Pause::CommentLimit
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pu_core::types::TriggerEvent;

    fn failed() -> Result<(), GhError> {
        Err(GhError::Failed("HTTP 502".into()))
    }

    #[test]
    fn given_a_good_read_should_read_again_in_two_minutes() {
        assert_eq!(
            ReadHealth::default().record(&Ok(())),
            NextRead::After(READ_INTERVAL)
        );
    }

    #[test]
    fn given_eight_failed_reads_in_a_row_should_pause_with_the_last_reason() {
        let mut health = ReadHealth::default();
        for _ in 1..FAILED_READS_LIMIT {
            assert_eq!(health.record(&failed()), NextRead::After(READ_INTERVAL));
        }
        assert_eq!(
            health.record(&failed()),
            NextRead::Pause(Pause::GithubFailures("HTTP 502".into()))
        );
        assert_eq!(health, ReadHealth::default());
    }

    #[test]
    fn given_a_good_read_between_failures_should_start_counting_again() {
        let mut health = ReadHealth::default();
        for _ in 1..FAILED_READS_LIMIT {
            health.record(&failed());
        }
        health.record(&Ok(()));
        for _ in 1..FAILED_READS_LIMIT {
            assert_eq!(health.record(&failed()), NextRead::After(READ_INTERVAL));
        }
    }

    #[test]
    fn given_rate_limits_should_back_off_without_counting_failures() {
        let mut health = ReadHealth::default();
        for _ in 1..FAILED_READS_LIMIT {
            health.record(&failed());
        }
        let waits: Vec<NextRead> = (0..7)
            .map(|_| health.record(&Err::<(), _>(GhError::RateLimited)))
            .collect();
        let minutes = |m: u64| NextRead::After(Duration::from_secs(m * 60));
        assert_eq!(
            waits,
            [
                minutes(4),
                minutes(8),
                minutes(16),
                minutes(30),
                minutes(30),
                minutes(30),
                minutes(30)
            ]
        );
        assert_eq!(
            health.record(&failed()),
            NextRead::Pause(Pause::GithubFailures("HTTP 502".into()))
        );
    }

    #[test]
    fn given_gh_missing_or_signed_out_should_pause_at_once() {
        for error in [GhError::Missing, GhError::SignedOut] {
            assert_eq!(
                ReadHealth::default().record(&Err::<(), _>(error)),
                NextRead::Pause(Pause::GithubUnavailable)
            );
        }
    }

    fn wake(comment: bool) -> Vec<Occurrence> {
        vec![Occurrence {
            event: TriggerEvent::Review,
            key: "review:x".into(),
            facts: String::new(),
            comment,
            made: None,
        }]
    }

    #[test]
    fn given_ten_comment_only_wakes_in_a_row_should_pause_on_the_tenth() {
        let mut streak = CommentStreak::default();
        for _ in 1..COMMENT_WAKES_LIMIT {
            assert_eq!(streak.record(&wake(true)), None);
        }
        assert_eq!(streak.record(&wake(true)), Some(Pause::CommentLimit));
        assert_eq!(streak, CommentStreak::default());
    }

    #[test]
    fn given_any_other_event_in_a_wake_should_reset_the_streak() {
        let mut streak = CommentStreak::default();
        for _ in 1..COMMENT_WAKES_LIMIT {
            streak.record(&wake(true));
        }
        let mut mixed = wake(true);
        mixed.extend(wake(false));
        assert_eq!(streak.record(&mixed), None);
        assert_eq!(streak.record(&[]), None);
        for _ in 1..COMMENT_WAKES_LIMIT {
            assert_eq!(streak.record(&wake(true)), None);
        }
    }
}
