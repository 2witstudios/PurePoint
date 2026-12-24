use super::*;
use crate::engine::pr_watch::policy::{FAILED_READS_LIMIT, READ_INTERVAL, WAKES_LIMIT};
use crate::engine::pr_watch::{Author, Check, CheckOutcome, Comment, Mergeable, PrState};
use chrono::{DateTime, Utc};
use std::sync::Mutex;
use std::time::Duration;

/// A fake daemon: followers, the next answer per pull request, and what was
/// read, published, paused and saved.
#[derive(Default)]
struct Fake {
    followers: Mutex<Vec<Follower>>,
    answers: Mutex<HashMap<u64, Result<PrReading, GhError>>>,
    reads: Mutex<Vec<u64>>,
    roots: Mutex<Vec<PathBuf>>,
    observed: Mutex<Vec<PrState>>,
    published: Mutex<Vec<(String, Vec<String>)>>,
    /// Chats that keep nothing they are handed, as one suspended mid-read.
    refusing: Mutex<BTreeSet<String>>,
    paused: Mutex<Vec<(String, Pause)>>,
    message: Mutex<Option<String>>,
    stored: Mutex<HashMap<PrRef, StoredWatch>>,
    /// What was last written to disk: all a restart has.
    disk: Mutex<HashMap<PrRef, StoredWatch>>,
    /// Pull requests whose read never comes back.
    hang: Mutex<BTreeSet<u64>>,
    /// The wall clock, in seconds after the readings' base time.
    second: Mutex<i64>,
}

impl Host for Fake {
    fn followers(&self) -> Vec<Follower> {
        self.followers.lock().unwrap().clone()
    }

    async fn read(&self, root: &Path, pr: &PrRef) -> Result<PrReading, GhError> {
        if self.hang.lock().unwrap().contains(&pr.number) {
            std::future::pending::<()>().await;
        }
        self.reads.lock().unwrap().push(pr.number);
        self.roots.lock().unwrap().push(root.to_path_buf());
        self.answers.lock().unwrap()[&pr.number].clone()
    }

    async fn observed(&self, pr: &PrRef, reading: &PrReading) {
        assert_eq!(pr.number, reading.number);
        self.observed.lock().unwrap().push(reading.state);
    }

    async fn publish(&self, agent_id: &str, occurrences: Vec<Occurrence>) -> bool {
        if self.refusing.lock().unwrap().contains(agent_id) {
            return false;
        }
        let keys = occurrences.into_iter().map(|o| o.key).collect();
        self.published.lock().unwrap().push((agent_id.into(), keys));
        true
    }

    async fn last_message(&self, _agent_id: &str) -> Option<String> {
        self.message.lock().unwrap().clone()
    }

    async fn pause(&self, agent_id: &str, pause: Pause) {
        self.paused.lock().unwrap().push((agent_id.into(), pause));
    }

    fn load(&self, pr: &PrRef) -> Option<StoredWatch> {
        self.stored.lock().unwrap().get(pr).cloned()
    }

    fn save(&self, pr: &PrRef, watch: &StoredWatch) {
        self.stored
            .lock()
            .unwrap()
            .insert(pr.clone(), watch.clone());
    }

    async fn persist(&self) {
        *self.disk.lock().unwrap() = self.stored.lock().unwrap().clone();
    }

    fn now(&self) -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000 + *self.second.lock().unwrap(), 0).unwrap()
    }
}

impl Fake {
    /// A chat following every pull request event, or suspended.
    fn follow(&self, agent: &str, number: u64, suspended: bool) {
        let all = [
            TriggerEvent::ChecksFailed,
            TriggerEvent::ChecksPassed,
            TriggerEvent::Review,
            TriggerEvent::Conflict,
            TriggerEvent::Closed,
        ];
        self.follow_only(
            agent,
            number,
            if suspended { &[] } else { &all },
            !suspended,
        );
    }

    fn follow_only(&self, agent: &str, number: u64, events: &[TriggerEvent], active: bool) {
        let mut followers = self.followers.lock().unwrap();
        followers.retain(|f| f.agent_id != agent);
        followers.push(Follower {
            agent_id: agent.into(),
            pr: pr(number),
            root: PathBuf::from("/project"),
            active,
            follows: events.iter().copied().collect(),
        });
    }

    /// Set the wall clock to `minute` after the readings' base time.
    fn at(&self, minute: i64) {
        self.at_second(minute * 60);
    }

    fn at_second(&self, second: i64) {
        *self.second.lock().unwrap() = second;
    }

    fn answer(&self, number: u64, answer: Result<PrReading, GhError>) {
        self.answers.lock().unwrap().insert(number, answer);
    }

    fn reads(&self) -> Vec<u64> {
        std::mem::take(&mut self.reads.lock().unwrap())
    }

    fn published(&self) -> Vec<(String, Vec<String>)> {
        std::mem::take(&mut self.published.lock().unwrap())
    }

    fn paused(&self) -> Vec<(String, Pause)> {
        std::mem::take(&mut self.paused.lock().unwrap())
    }
}

fn pr(number: u64) -> PrRef {
    PrRef {
        repo: "o/r".into(),
        number,
    }
}

fn reading(number: u64) -> PrReading {
    PrReading {
        number,
        url: format!("https://github.com/o/r/pull/{number}"),
        title: "Fix".into(),
        state: PrState::Open,
        closed_at: None,
        head_sha: "abc".into(),
        mergeable: Mergeable::Clean,
        checks: Vec::new(),
        checks_complete: true,
        reviews: Vec::new(),
        comments: Vec::new(),
        viewer: "me".into(),
        read_at: DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
    }
}

fn failing(number: u64) -> PrReading {
    let mut r = reading(number);
    r.checks = vec![Check {
        name: "lint".into(),
        outcome: CheckOutcome::Failed,
        required: false,
        url: None,
    }];
    r
}

fn with_comment(mut r: PrReading, id: &str, minute: i64) -> PrReading {
    r.comments.push(Comment {
        id: id.into(),
        author: Author {
            login: "bot".into(),
            trusted: false,
            wakes: true,
        },
        at: DateTime::from_timestamp(1_800_000_000 + minute * 60, 0).unwrap(),
        body: "hi".into(),
        url: format!("https://github.com/o/r/pull/1#{id}"),
        path: None,
    });
    r
}

fn wake(agent: &str, keys: &[&str]) -> (String, Vec<String>) {
    (agent.into(), keys.iter().map(|k| k.to_string()).collect())
}

#[tokio::test]
async fn given_several_chats_on_one_pull_request_should_read_it_once_and_wake_each() {
    let host = Fake::default();
    host.follow("a", 1, false);
    host.follow("b", 1, false);
    host.follow("c", 2, false);
    host.answer(1, Ok(failing(1)));
    host.answer(2, Ok(reading(2)));
    Scheduler::default().tick(&host, Instant::now()).await;
    assert_eq!(host.reads(), [1, 2]);
    assert_eq!(
        host.published(),
        [
            wake("a", &["checks_failed:lint:abc"]),
            wake("b", &["checks_failed:lint:abc"])
        ]
    );
}

#[tokio::test]
async fn given_a_read_should_read_again_only_after_two_minutes() {
    let host = Fake::default();
    host.follow("a", 1, false);
    host.answer(1, Ok(reading(1)));
    let mut scheduler = Scheduler::default();
    let start = Instant::now();
    scheduler.tick(&host, start).await;
    scheduler
        .tick(&host, start + READ_INTERVAL - Duration::from_secs(1))
        .await;
    assert_eq!(host.reads(), [1]);
    scheduler.tick(&host, start + READ_INTERVAL).await;
    assert_eq!(host.reads(), [1]);
}

#[tokio::test]
async fn given_no_chat_wanting_it_should_not_read() {
    let host = Fake::default();
    Scheduler::default().tick(&host, Instant::now()).await;
    assert!(host.reads().is_empty());
}

#[tokio::test]
async fn given_only_suspended_chats_should_do_nothing() {
    let host = Fake::default();
    host.follow("a", 1, true);
    host.answer(1, Ok(failing(1)));
    Scheduler::default().tick(&host, Instant::now()).await;
    assert!(host.reads().is_empty());
    assert!(host.published().is_empty());
}

#[tokio::test]
async fn given_a_resumed_chat_should_get_the_current_state_once_without_replay() {
    let host = Fake::default();
    host.follow("a", 1, false);
    host.follow("b", 1, true);
    host.answer(1, Ok(reading(1)));
    let mut scheduler = Scheduler::default();
    let start = Instant::now();
    scheduler.tick(&host, start).await;
    // While b is suspended: a comment and a failure arrive.
    host.answer(1, Ok(with_comment(failing(1), "c1", 1)));
    scheduler.tick(&host, start + READ_INTERVAL).await;
    assert_eq!(
        host.published(),
        [wake("a", &["review:c1", "checks_failed:lint:abc"])]
    );
    host.follow("b", 1, false);
    scheduler.tick(&host, start + READ_INTERVAL * 2).await;
    assert_eq!(host.published(), [wake("b", &["checks_failed:lint:abc"])]);
    scheduler.tick(&host, start + READ_INTERVAL * 3).await;
    assert!(host.published().is_empty());
}

#[tokio::test]
async fn given_a_chat_suspended_during_a_read_should_get_the_current_state_on_resume() {
    let host = Fake::default();
    host.follow("a", 1, false);
    host.follow("b", 1, false);
    host.answer(1, Ok(reading(1)));
    let mut scheduler = Scheduler::default();
    let start = Instant::now();
    scheduler.tick(&host, start).await;
    // b suspends after the tick listed it, and keeps nothing it is handed.
    host.refusing.lock().unwrap().insert("b".into());
    host.answer(1, Ok(with_comment(failing(1), "c1", 1)));
    scheduler.tick(&host, start + READ_INTERVAL).await;
    assert_eq!(
        host.published(),
        [wake("a", &["review:c1", "checks_failed:lint:abc"])]
    );
    // It resumes before any tick saw it suspended.
    host.refusing.lock().unwrap().clear();
    scheduler.tick(&host, start + READ_INTERVAL * 2).await;
    assert_eq!(host.published(), [wake("b", &["checks_failed:lint:abc"])]);
    scheduler.tick(&host, start + READ_INTERVAL * 3).await;
    assert!(host.published().is_empty());
}

#[tokio::test]
async fn given_a_restart_should_not_repeat_delivered_events() {
    let host = Fake::default();
    host.follow("a", 1, false);
    host.answer(1, Ok(with_comment(failing(1), "c1", 1)));
    Scheduler::default().tick(&host, Instant::now()).await;
    assert_eq!(host.published(), [wake("a", &["checks_failed:lint:abc"])]);
    let restored: StoredWatch =
        serde_json::from_str(&serde_json::to_string(&host.load(&pr(1)).unwrap()).unwrap()).unwrap();
    host.save(&pr(1), &restored);
    Scheduler::default().tick(&host, Instant::now()).await;
    assert_eq!(host.reads(), [1, 1]);
    assert!(host.published().is_empty());
}

#[tokio::test]
async fn given_a_merge_should_wake_once_and_stop_reading() {
    let host = Fake::default();
    host.follow("a", 1, false);
    host.answer(1, Ok(reading(1)));
    let mut scheduler = Scheduler::default();
    let start = Instant::now();
    scheduler.tick(&host, start).await;
    let mut merged = reading(1);
    merged.state = PrState::Merged;
    host.answer(1, Ok(merged));
    scheduler.tick(&host, start + READ_INTERVAL).await;
    assert_eq!(host.published(), [wake("a", &["closed:1"])]);
    scheduler.tick(&host, start + READ_INTERVAL * 2).await;
    assert_eq!(host.reads(), [1, 1]);
    // Every reading reached the links, the merge included.
    assert_eq!(
        *host.observed.lock().unwrap(),
        [PrState::Open, PrState::Merged]
    );
}

#[tokio::test]
async fn given_eight_failed_reads_should_pause_every_chat_on_it() {
    let host = Fake::default();
    host.follow("a", 1, false);
    host.follow("b", 1, false);
    host.answer(1, Err(GhError::Failed("HTTP 502".into())));
    let mut scheduler = Scheduler::default();
    let start = Instant::now();
    for n in 0..FAILED_READS_LIMIT {
        scheduler.tick(&host, start + READ_INTERVAL * n).await;
    }
    let pause = Pause::GithubFailures("HTTP 502".into());
    assert_eq!(
        host.paused(),
        [("a".into(), pause.clone()), ("b".into(), pause)]
    );
    assert!(host.published().is_empty());
}

#[tokio::test]
async fn given_gh_signed_out_should_pause_at_once() {
    let host = Fake::default();
    host.follow("a", 1, false);
    host.answer(1, Err(GhError::SignedOut));
    Scheduler::default().tick(&host, Instant::now()).await;
    assert_eq!(host.paused(), [("a".into(), Pause::GithubUnavailable)]);
}

#[tokio::test]
async fn given_a_rate_limit_should_delay_the_next_read_without_pausing() {
    let host = Fake::default();
    host.follow("a", 1, false);
    host.answer(1, Err(GhError::RateLimited));
    let mut scheduler = Scheduler::default();
    let start = Instant::now();
    scheduler.tick(&host, start).await;
    scheduler.tick(&host, start + READ_INTERVAL).await;
    assert_eq!(host.reads(), [1]);
    scheduler.tick(&host, start + READ_INTERVAL * 2).await;
    assert_eq!(host.reads(), [1]);
    assert!(host.paused().is_empty());
}

/// A new commit whose check fails, the next a review, and so on.
fn nth_event(r: PrReading, n: u32) -> PrReading {
    if n.is_multiple_of(2) {
        return with_comment(r, &format!("c{n}"), i64::from(n));
    }
    PrReading {
        head_sha: format!("abc{n}"),
        checks: failing(1).checks,
        ..r
    }
}

#[tokio::test]
async fn given_ten_wakes_in_a_row_should_pause_that_chat_after_the_tenth_whatever_they_are() {
    let host = Fake::default();
    host.follow("a", 1, false);
    // The person's message in between starts the count again.
    let mut r = reading(1);
    host.answer(1, Ok(r.clone()));
    let mut scheduler = Scheduler::default();
    let start = Instant::now();
    scheduler.tick(&host, start).await;
    for n in 1..=WAKES_LIMIT + 5 {
        assert!(host.paused().is_empty(), "{n}");
        if n == 6 {
            *host.message.lock().unwrap() = Some("m1".into());
        }
        r = nth_event(r, n);
        host.answer(1, Ok(r.clone()));
        scheduler.tick(&host, start + READ_INTERVAL * n).await;
    }
    assert_eq!(host.published().len(), WAKES_LIMIT as usize + 5);
    assert_eq!(host.paused(), [("a".into(), Pause::WakeLimit)]);
}

#[tokio::test]
async fn given_events_a_chat_has_no_trigger_for_should_not_count_them() {
    let host = Fake::default();
    host.follow_only("a", 1, &[TriggerEvent::Closed], true);
    let mut r = reading(1);
    host.answer(1, Ok(r.clone()));
    let mut scheduler = Scheduler::default();
    let start = Instant::now();
    scheduler.tick(&host, start).await;
    for n in 1..=WAKES_LIMIT * 2 {
        r = nth_event(r, n);
        host.answer(1, Ok(r.clone()));
        scheduler.tick(&host, start + READ_INTERVAL * n).await;
    }
    assert!(host.paused().is_empty());
}

fn passing(number: u64) -> PrReading {
    let mut r = reading(number);
    r.checks = vec![Check {
        name: "build".into(),
        outcome: CheckOutcome::Passed,
        required: false,
        url: None,
    }];
    r
}

#[tokio::test]
async fn given_a_read_should_run_in_the_project_root() {
    let host = Fake::default();
    host.follow("a", 1, false);
    host.answer(1, Ok(reading(1)));
    Scheduler::default().tick(&host, Instant::now()).await;
    assert_eq!(*host.roots.lock().unwrap(), [PathBuf::from("/project")]);
}

#[tokio::test]
async fn given_a_sole_follower_resumed_should_get_the_current_state_not_what_it_missed() {
    let host = Fake::default();
    host.follow("a", 1, false);
    host.answer(1, Ok(reading(1)));
    let mut scheduler = Scheduler::default();
    let start = Instant::now();
    scheduler.tick(&host, start).await;
    host.follow("a", 1, true);
    scheduler.tick(&host, start + READ_INTERVAL).await;
    // While nobody reads: a comment and a failure arrive. a is resumed more
    // than a read interval after.
    host.answer(1, Ok(with_comment(failing(1), "c1", 1)));
    host.at(4);
    host.follow("a", 1, false);
    scheduler.tick(&host, start + READ_INTERVAL * 2).await;
    assert_eq!(host.reads(), [1, 1]);
    assert_eq!(host.published(), [wake("a", &["checks_failed:lint:abc"])]);
}

#[tokio::test]
async fn given_a_newcomer_to_a_green_pull_request_should_hear_checks_passed() {
    let host = Fake::default();
    host.follow("a", 1, false);
    host.answer(1, Ok(passing(1)));
    let mut scheduler = Scheduler::default();
    let start = Instant::now();
    scheduler.tick(&host, start).await;
    scheduler.tick(&host, start + READ_INTERVAL).await;
    assert_eq!(host.published(), [wake("a", &["checks_passed:abc"])]);
    host.follow("b", 1, false);
    scheduler.tick(&host, start + READ_INTERVAL * 2).await;
    assert_eq!(host.published(), [wake("b", &["checks_passed:abc"])]);
}

#[tokio::test]
async fn given_a_newcomer_before_checks_settle_should_hear_on_the_second_reading() {
    let host = Fake::default();
    host.follow("a", 1, false);
    host.answer(1, Ok(passing(1)));
    let mut scheduler = Scheduler::default();
    let start = Instant::now();
    scheduler.tick(&host, start).await;
    host.follow("b", 1, false);
    scheduler.tick(&host, start + READ_INTERVAL).await;
    assert_eq!(
        host.published(),
        [
            wake("a", &["checks_passed:abc"]),
            wake("b", &["checks_passed:abc"])
        ]
    );
}

#[tokio::test]
async fn given_a_reopened_pull_request_should_tell_only_what_really_changed() {
    let host = Fake::default();
    host.follow("a", 1, false);
    let mut stuck = failing(1);
    stuck.mergeable = Mergeable::Conflicting;
    host.answer(1, Ok(stuck.clone()));
    let mut scheduler = Scheduler::default();
    let start = Instant::now();
    scheduler.tick(&host, start).await;
    let conflict = "conflict:abc:1800000000";
    assert_eq!(
        host.published(),
        [wake("a", &["checks_failed:lint:abc", conflict])]
    );
    let closed_at = |minute: i64| {
        let mut closed = stuck.clone();
        closed.state = PrState::Closed;
        closed.closed_at = DateTime::from_timestamp(1_800_000_000 + minute * 60, 0);
        closed
    };
    host.answer(1, Ok(closed_at(5)));
    scheduler.tick(&host, start + READ_INTERVAL).await;
    assert_eq!(host.published(), [wake("a", &["closed:1:1800000300"])]);

    // Reopened, on the same head with the same conflict and failing check.
    let kept = scheduler.link(&pr(1), host.load(&pr(1))).unwrap();
    host.save(&pr(1), &kept);
    assert!(!kept.is_closed());
    // (d) A chat that subscribes after the reopen gets the current state once.
    host.follow("b", 1, false);
    host.answer(1, Ok(stuck.clone()));
    scheduler.tick(&host, start + READ_INTERVAL).await;
    // (a) Nothing is retold to a.
    assert_eq!(
        host.published(),
        [wake("b", &["checks_failed:lint:abc", conflict])]
    );

    // (b) A new failure after the reopen is told once.
    let mut worse = stuck.clone();
    worse.checks.push(Check {
        name: "test".into(),
        outcome: CheckOutcome::Failed,
        required: false,
        url: None,
    });
    host.answer(1, Ok(worse.clone()));
    scheduler.tick(&host, start + READ_INTERVAL * 2).await;
    let told = ["checks_failed:test:abc"];
    assert_eq!(host.published(), [wake("a", &told), wake("b", &told)]);
    scheduler.tick(&host, start + READ_INTERVAL * 3).await;
    assert!(host.published().is_empty());

    // (c) A second close is told once.
    let mut again = closed_at(9);
    again.checks = worse.checks.clone();
    host.answer(1, Ok(again));
    scheduler.tick(&host, start + READ_INTERVAL * 4).await;
    let closed = ["closed:1:1800000540"];
    assert_eq!(host.published(), [wake("a", &closed), wake("b", &closed)]);
    scheduler.tick(&host, start + READ_INTERVAL * 5).await;
    assert!(host.published().is_empty());
    assert_eq!(host.reads(), [1, 1, 1, 1, 1, 1]);
}

#[tokio::test]
async fn given_an_open_watch_linked_again_should_keep_it() {
    let host = Fake::default();
    host.follow("a", 1, false);
    host.answer(1, Ok(reading(1)));
    let mut scheduler = Scheduler::default();
    scheduler.tick(&host, Instant::now()).await;
    let watch = host.load(&pr(1));
    assert!(watch.is_some());
    assert_eq!(scheduler.link(&pr(1), watch.clone()), watch);
}

#[tokio::test]
async fn given_a_chat_that_only_showed_the_offer_should_hear_the_failing_check_once_it_follows() {
    let host = Fake::default();
    host.follow_only("a", 1, &[], true);
    host.answer(1, Ok(failing(1)));
    let mut scheduler = Scheduler::default();
    let start = Instant::now();
    scheduler.tick(&host, start).await;
    assert!(host.published().is_empty(), "nothing to tell an offer");
    host.follow_only("a", 1, &[TriggerEvent::ChecksFailed], true);
    scheduler.tick(&host, start + READ_INTERVAL).await;
    assert_eq!(host.published(), [wake("a", &["checks_failed:lint:abc"])]);
    scheduler.tick(&host, start + READ_INTERVAL * 2).await;
    assert!(host.published().is_empty());
}

#[tokio::test]
async fn given_a_chat_that_starts_following_another_event_should_get_the_current_state_once() {
    let host = Fake::default();
    host.follow_only("a", 1, &[TriggerEvent::Review], true);
    host.answer(1, Ok(failing(1)));
    let mut scheduler = Scheduler::default();
    let start = Instant::now();
    scheduler.tick(&host, start).await;
    host.published();
    host.follow_only(
        "a",
        1,
        &[TriggerEvent::Review, TriggerEvent::ChecksFailed],
        true,
    );
    scheduler.tick(&host, start + READ_INTERVAL).await;
    assert_eq!(host.published(), [wake("a", &["checks_failed:lint:abc"])]);
    scheduler.tick(&host, start + READ_INTERVAL * 2).await;
    assert!(host.published().is_empty());
}

#[tokio::test]
async fn given_a_chat_resumed_after_another_chat_saw_the_merge_should_hear_it_closed() {
    let host = Fake::default();
    host.follow("a", 1, true);
    host.follow("b", 1, false);
    host.answer(1, Ok(reading(1)));
    let mut scheduler = Scheduler::default();
    let start = Instant::now();
    scheduler.tick(&host, start).await;
    let mut merged = reading(1);
    merged.state = PrState::Merged;
    host.answer(1, Ok(merged));
    scheduler.tick(&host, start + READ_INTERVAL).await;
    assert_eq!(host.published(), [wake("b", &["closed:1"])]);
    host.follow("a", 1, false);
    scheduler.tick(&host, start + READ_INTERVAL * 2).await;
    assert_eq!(host.published(), [wake("a", &["closed:1"])]);
    // Told: the closed pull request isn't read again.
    scheduler.tick(&host, start + READ_INTERVAL * 3).await;
    assert_eq!(host.reads(), [1, 1, 1]);
}

#[tokio::test]
async fn given_a_chat_that_follows_one_more_event_should_still_hear_a_new_review() {
    let host = Fake::default();
    host.follow_only("a", 1, &[TriggerEvent::Review], true);
    host.answer(1, Ok(reading(1)));
    let mut scheduler = Scheduler::default();
    let start = Instant::now();
    scheduler.tick(&host, start).await;
    host.follow_only(
        "a",
        1,
        &[TriggerEvent::Review, TriggerEvent::Conflict],
        true,
    );
    host.answer(1, Ok(with_comment(failing(1), "c1", 1)));
    scheduler.tick(&host, start + READ_INTERVAL).await;
    assert_eq!(
        host.published(),
        [wake("a", &["checks_failed:lint:abc", "review:c1"])]
    );
    scheduler.tick(&host, start + READ_INTERVAL * 2).await;
    assert!(host.published().is_empty());
}

#[tokio::test]
async fn given_a_review_between_a_resume_and_the_first_reading_should_reach_the_resumed_chat() {
    let host = Fake::default();
    host.follow("a", 1, false);
    host.follow("b", 1, true);
    host.answer(1, Ok(reading(1)));
    let mut scheduler = Scheduler::default();
    let start = Instant::now();
    scheduler.tick(&host, start).await;
    // b is resumed at minute 4, between two readings.
    host.at(4);
    host.follow("b", 1, false);
    scheduler.tick(&host, start + Duration::from_secs(15)).await;
    assert_eq!(host.reads(), [1]);
    // One comment made while b was suspended, more than a read interval
    // before it was resumed, and one after.
    let r = with_comment(with_comment(reading(1), "c1", 1), "c5", 5);
    host.answer(1, Ok(r));
    host.at(6);
    scheduler.tick(&host, start + READ_INTERVAL).await;
    assert_eq!(
        host.published(),
        [
            wake("a", &["review:c1", "review:c5"]),
            wake("b", &["review:c5"])
        ]
    );
}

#[tokio::test]
async fn given_a_newcomer_while_mergeable_is_unknown_should_hear_the_conflict_once() {
    let host = Fake::default();
    host.follow("a", 1, false);
    let mut conflicting = reading(1);
    conflicting.mergeable = Mergeable::Conflicting;
    host.answer(1, Ok(conflicting.clone()));
    let mut scheduler = Scheduler::default();
    let start = Instant::now();
    scheduler.tick(&host, start).await;
    let key = "conflict:abc:1800000000";
    assert_eq!(host.published(), [wake("a", &[key])]);
    host.follow("b", 1, false);
    let mut unknown = conflicting.clone();
    unknown.mergeable = Mergeable::Unknown;
    host.answer(1, Ok(unknown));
    scheduler.tick(&host, start + READ_INTERVAL).await;
    assert_eq!(host.published(), [wake("b", &[key])]);
    host.answer(1, Ok(conflicting));
    scheduler.tick(&host, start + READ_INTERVAL * 2).await;
    assert!(host.published().is_empty());
}

#[tokio::test]
async fn given_a_comment_seconds_after_a_chat_follows_should_tell_it_once() {
    let host = Fake::default();
    host.follow("b", 1, false);
    host.answer(1, Ok(reading(1)));
    let mut scheduler = Scheduler::default();
    let start = Instant::now();
    scheduler.tick(&host, start).await;
    // a subscribes at minute 1; a comment follows 5 s later; the next round
    // notices a 15 s after it subscribed.
    host.follow("a", 1, false);
    let mut commented = reading(1);
    commented.comments = with_comment(reading(1), "c1", 1).comments;
    commented.comments[0].at += chrono::Duration::seconds(5);
    host.at_second(75);
    scheduler.tick(&host, start + Duration::from_secs(75)).await;
    host.answer(1, Ok(commented));
    host.at_second(120);
    scheduler.tick(&host, start + READ_INTERVAL).await;
    assert_eq!(
        host.published(),
        [wake("b", &["review:c1"]), wake("a", &["review:c1"])]
    );
    scheduler.tick(&host, start + READ_INTERVAL * 2).await;
    assert!(host.published().is_empty());
}

#[tokio::test]
async fn given_a_round_stopped_after_a_new_conflict_should_not_tell_it_again_after_a_restart() {
    let host = Fake::default();
    host.follow("a", 1, false);
    host.follow("b", 2, false);
    let mut conflicting = reading(1);
    conflicting.mergeable = Mergeable::Conflicting;
    host.answer(1, Ok(conflicting.clone()));
    host.answer(2, Ok(reading(2)));
    host.hang.lock().unwrap().insert(2);
    let stopped = tokio::time::timeout(
        Duration::from_millis(200),
        Scheduler::default().tick(&host, Instant::now()),
    )
    .await;
    assert!(stopped.is_err(), "the round never got past pull request 2");
    assert_eq!(host.published(), [wake("a", &["conflict:abc:1800000000"])]);

    // Restarted: only what reached the disk is left, and a minute has passed.
    let restarted = Fake::default();
    restarted.follow("a", 1, false);
    restarted.follow("b", 2, false);
    *restarted.stored.lock().unwrap() = host.disk.lock().unwrap().clone();
    conflicting.read_at += chrono::Duration::seconds(60);
    restarted.answer(1, Ok(conflicting));
    restarted.answer(2, Ok(reading(2)));
    Scheduler::default().tick(&restarted, Instant::now()).await;
    assert!(restarted.published().is_empty());
}
