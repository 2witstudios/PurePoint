//! When to read a pull request next, and when a watch or a chat's pull request
//! triggers must pause instead.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::gh::GhError;

/// The usual time between reads of one pull request.
pub(crate) const READ_INTERVAL: Duration = Duration::from_secs(120);
/// The longest wait after rate limits.
pub(crate) const MAX_BACKOFF: Duration = Duration::from_secs(30 * 60);
/// Failed reads in a row before the watch pauses.
pub(crate) const FAILED_READS_LIMIT: u32 = 8;
/// Wakes in a row, with no message from the person, before a chat's pull
/// request triggers pause.
pub(crate) const WAKES_LIMIT: u32 = 10;

/// Why pull request triggers stop until a person resumes them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Pause {
    /// `FAILED_READS_LIMIT` reads failed; the last one's detail.
    GithubFailures(String),
    /// `gh` is missing or signed out.
    GithubUnavailable,
    WakeLimit,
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

/// One chat's run of wakes since the person last wrote to it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct WakeStreak {
    wakes: u32,
    /// The person's last message when it began.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    message: Option<String>,
}

impl WakeStreak {
    /// Count a wake (the occurrences delivered together to one chat), given
    /// the person's last message in it, if that is known. At the limit the
    /// chat's pull request triggers pause.
    pub(crate) fn record(&mut self, message: Option<String>) -> Option<Pause> {
        if message.is_some() && message != self.message {
            *self = Self { wakes: 0, message };
        }
        self.wakes += 1;
        (self.wakes >= WAKES_LIMIT).then(|| {
            self.wakes = 0;
            Pause::WakeLimit
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn given_ten_wakes_in_a_row_should_pause_on_the_tenth_and_count_again() {
        let mut streak = WakeStreak::default();
        for _ in 0..2 {
            for _ in 1..WAKES_LIMIT {
                assert_eq!(streak.record(Some("m1".into())), None);
            }
            assert_eq!(streak.record(Some("m1".into())), Some(Pause::WakeLimit));
        }
    }

    #[test]
    fn given_a_message_from_the_person_should_count_from_there() {
        let mut streak = WakeStreak::default();
        for _ in 1..WAKES_LIMIT {
            streak.record(None);
        }
        assert_eq!(streak.record(Some("m1".into())), None);
        // Not knowing is no message.
        for _ in 2..WAKES_LIMIT {
            assert_eq!(streak.record(None), None);
        }
        assert_eq!(streak.record(Some("m1".into())), Some(Pause::WakeLimit));
    }
}
