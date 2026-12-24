use super::*;
use crate::engine::pr_watch::gh::Output;
use crate::engine::pr_watch::policy::READ_INTERVAL;
use pu_core::protocol::{AgentTriggers, Request, Response};
use pu_core::types::{AgentLocation, StoredTrigger, TriggerSpec};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io;
use tempfile::TempDir;

/// A fake `gh`: the branch `feature` has pull request #7, read as `pull`
/// says. Counts finds and reads; nothing reaches GitHub.
struct FakeGh {
    pull: Mutex<io::Result<Output>>,
    find: Mutex<Option<io::Result<Output>>>,
    finds: Mutex<u32>,
    reads: Mutex<u32>,
    /// On the next read, suspend this chat in this project: as if it was
    /// suspended while the read was on its way.
    suspend_on_read: Mutex<Option<(String, String)>>,
    /// Never answer for anything run in this folder: a hanging `gh`.
    hang_in: Mutex<Option<std::path::PathBuf>>,
}

fn answer(value: Value) -> io::Result<Output> {
    Ok(Output {
        code: Some(0),
        stdout: value.to_string().into_bytes(),
        stderr: Vec::new(),
    })
}

fn signed_out() -> io::Result<Output> {
    Ok(Output {
        code: Some(4),
        stdout: Vec::new(),
        stderr: b"To get started with GitHub CLI, please run:  gh auth login".to_vec(),
    })
}

fn copy(output: &io::Result<Output>) -> io::Result<Output> {
    match output {
        Ok(output) => Ok(output.clone()),
        Err(error) => Err(io::Error::new(error.kind(), error.to_string())),
    }
}

impl FakeGh {
    fn new(pull: Value) -> Self {
        Self {
            pull: Mutex::new(answer(pull)),
            find: Mutex::new(None),
            finds: Mutex::new(0),
            reads: Mutex::new(0),
            suspend_on_read: Mutex::new(None),
            hang_in: Mutex::new(None),
        }
    }

    /// Answer the next finds with `output` instead of the pull request.
    fn fail_finds(&self, output: Option<io::Result<Output>>) {
        *self.find.lock().unwrap() = output;
    }

    fn answer(&self, pull: io::Result<Output>) {
        *self.pull.lock().unwrap() = pull;
    }

    fn counts(&self) -> (u32, u32) {
        (*self.finds.lock().unwrap(), *self.reads.lock().unwrap())
    }
}

impl Runner for FakeGh {
    async fn run(&self, program: &str, cwd: &Path, args: &[String]) -> io::Result<Output> {
        let hangs = self.hang_in.lock().unwrap().as_deref() == Some(cwd);
        if hangs {
            std::future::pending::<()>().await;
        }
        let has = |needle: &str| args.iter().any(|a| a.contains(needle));
        match program {
            "git" => Ok(Output {
                code: Some(128),
                ..Output::default()
            }),
            _ if args[0] == "repo" => answer(json!({"nameWithOwner": "o/r"})),
            _ if has("head=") => {
                *self.finds.lock().unwrap() += 1;
                if let Some(output) = &*self.find.lock().unwrap() {
                    return copy(output);
                }
                let nodes = if has("head=feature") {
                    json!([{"number": 7, "url": "https://github.com/o/r/pull/7", "title": "Fix it",
                            "headRepository": {"nameWithOwner": "o/r"}}])
                } else {
                    json!([])
                };
                answer(json!({"data": {"repository": {"pullRequests": {"nodes": nodes}}}}))
            }
            _ => {
                assert!(has("number=7"), "{args:?}");
                *self.reads.lock().unwrap() += 1;
                if let Some((root, agent)) = self.suspend_on_read.lock().unwrap().take() {
                    suspend(&root, &agent, true);
                }
                copy(&self.pull.lock().unwrap())
            }
        }
    }
}

fn pull(state: &str, lint: &str) -> Value {
    json!({"data": {"viewer": {"login": "me"}, "repository": {
        "collaborators": {"pageInfo": {"hasNextPage": false}, "edges": []},
        "pullRequest": {
            "number": 7, "url": "https://github.com/o/r/pull/7", "title": "Fix it",
            "state": state, "mergeable": "MERGEABLE", "headRefOid": "abc1234",
            "commits": {"nodes": [{"commit": {"statusCheckRollup": {"contexts": {
                "pageInfo": {"hasNextPage": false},
                "nodes": [{"__typename": "CheckRun", "name": "lint", "status": "COMPLETED",
                           "conclusion": lint, "detailsUrl": null,
                           "startedAt": "2026-12-24T10:00:00Z", "checkSuite": null,
                           "isRequired": false}]}}}}]},
            "reviews": {"nodes": []}, "reviewThreads": {"nodes": []}, "comments": {"nodes": []},
        },
    }}})
}

/// Turns that ended, by chat.
#[derive(Default)]
struct FakeTurns(Mutex<HashMap<String, String>>);

impl FakeTurns {
    fn end(&self, agent: &str, turn: &str) {
        self.0.lock().unwrap().insert(agent.into(), turn.into());
    }
}

impl Turns for FakeTurns {
    async fn ended(&self, agent_id: &str) -> Option<String> {
        self.0.lock().unwrap().get(agent_id).cloned()
    }
}

/// A project with chats `a` and `b` in worktree `wt-1` on branch `feature`.
struct Project {
    engine: Engine,
    root: String,
    gh: FakeGh,
    turns: FakeTurns,
    scheduler: Scheduler,
    start: Instant,
    rounds: u32,
    _tmp: TempDir,
}

/// A project under `dir` with one worktree on `feature` holding `chats`:
/// its root and the worktree's path.
async fn project_in(engine: &Engine, dir: &Path, chats: &[&str]) -> (String, std::path::PathBuf) {
    let root = dir.join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.to_string_lossy().into_owned();
    engine
        .handle_request(Request::Init {
            project_root: root.clone(),
        })
        .await;
    let worktree = dir.join("wt");
    std::fs::create_dir_all(&worktree).unwrap();
    pu_core::manifest::update_manifest(Path::new(&root), |mut manifest| {
        let mut wt: pu_core::types::WorktreeEntry = serde_json::from_value(json!({
            "id": "wt-1", "name": "w", "path": worktree.to_string_lossy(), "branch": "feature",
            "status": "active", "createdAt": "2026-01-01T00:00:00Z", "agents": {},
        }))
        .unwrap();
        for id in chats {
            let agent: AgentEntry = serde_json::from_value(json!({
                "id": id, "name": id, "agentType": "fake", "status": "running",
                "startedAt": "2026-01-01T00:00:00Z", "mode": "chat",
            }))
            .unwrap();
            wt.agents.insert((*id).into(), agent);
        }
        manifest.worktrees.insert("wt-1".into(), wt);
        manifest
    })
    .unwrap();
    (root, worktree)
}

impl Project {
    async fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let engine = Engine::new();
        let (root, _) = project_in(&engine, tmp.path(), &["a", "b"]).await;
        Self {
            engine,
            root,
            gh: FakeGh::new(pull("OPEN", "SUCCESS")),
            turns: FakeTurns::default(),
            scheduler: Scheduler::default(),
            start: Instant::now(),
            rounds: 0,
            _tmp: tmp,
        }
    }

    /// One round, two minutes after the last.
    async fn round(&mut self) {
        let now = self.start + READ_INTERVAL * self.rounds;
        self.rounds += 1;
        self.engine
            .watch_project(&self.root, &mut self.scheduler, &self.gh, &self.turns, now)
            .await;
    }

    /// One round at `after` past the start.
    async fn round_at(&mut self, after: std::time::Duration) {
        self.engine
            .watch_project(
                &self.root,
                &mut self.scheduler,
                &self.gh,
                &self.turns,
                self.start + after,
            )
            .await;
    }

    /// The daemon restarts: what is in memory is gone.
    fn restart(&mut self) {
        self.scheduler = Scheduler::default();
    }

    async fn ask(&self, request: Value) -> Response {
        self.engine
            .handle_request(serde_json::from_value(request).unwrap())
            .await
    }

    async fn list(&self, agent: &str) -> AgentTriggers {
        let request =
            json!({"type": "agent_triggers_get", "project_root": self.root, "agent_id": agent});
        match self.ask(request).await {
            Response::AgentTriggers(list) => list,
            other => panic!("{other:?}"),
        }
    }

    async fn offered_in_status(&self, agent: &str) -> bool {
        let status = self
            .ask(json!({"type": "status", "project_root": self.root}))
            .await;
        let status = serde_json::to_value(status).unwrap();
        status["worktrees"][0]["agents"][agent]["triggerSummary"]["offer_pr_events"]
            .as_bool()
            .unwrap()
    }

    async fn agent(&self, agent: &str) -> AgentEntry {
        let manifest = self.engine.read_manifest_async(&self.root).await.unwrap();
        match manifest.find_agent(agent).unwrap() {
            AgentLocation::Root(agent) | AgentLocation::Worktree { agent, .. } => agent.clone(),
        }
    }

    async fn trigger(&self, agent: &str, event: &str) -> StoredTrigger {
        let agent = self.agent(agent).await;
        let mut triggers = agent.triggers.into_iter();
        triggers
            .find(|stored| serde_json::to_value(stored.trigger.spec.event).unwrap() == event)
            .unwrap()
    }

    fn add(&self, agent: &str, event: &str) {
        let spec: TriggerSpec = serde_json::from_value(json!({
            "event": event, "action": {"kind": "send", "message": {"text": "Look."}}, "repeat": "every",
        }))
        .unwrap();
        pu_core::manifest::update_manifest(Path::new(&self.root), |mut manifest| {
            if let Some(AgentLocation::Worktree { .. }) = manifest.find_agent(agent) {
                let entry = manifest.find_agent_mut(agent).unwrap();
                trigger_state::add(entry, spec, false);
            }
            manifest
        })
        .unwrap();
    }
}

fn suspend(root: &str, agent: &str, suspended: bool) {
    pu_core::manifest::update_manifest(Path::new(root), |mut manifest| {
        manifest.find_agent_mut(agent).unwrap().suspended = suspended;
        manifest
    })
    .unwrap();
}

fn taken(stored: &StoredTrigger) -> Vec<&str> {
    stored.taken.iter().map(String::as_str).collect()
}

#[tokio::test]
async fn given_a_turn_ending_on_a_branch_with_a_pull_request_should_link_it_and_offer_once() {
    let mut p = Project::new().await;
    p.round().await;
    assert_eq!(p.gh.counts(), (0, 0), "no turn has ended: no look");

    p.turns.end("a", "turn-1");
    p.round().await;
    for agent in ["a", "b"] {
        let list = p.list(agent).await;
        let link = list.pull_request.unwrap();
        assert_eq!((link.number, link.title.as_str()), (7, "Fix it"));
        assert_eq!(link.state, PullRequestState::Open);
        assert!(list.offer_pr_events, "{agent}");
        assert!(p.offered_in_status(agent).await, "{agent}");
    }
    // The offer keeps the pull request read, so its link stays current.
    assert_eq!(p.gh.counts(), (1, 1));

    p.round().await;
    assert_eq!(p.gh.counts(), (1, 2), "one look per turn");
}

#[tokio::test]
async fn given_no_pull_request_should_look_again_only_after_another_turn() {
    let mut p = Project::new().await;
    pu_core::manifest::update_manifest(Path::new(&p.root), |mut manifest| {
        manifest.worktrees["wt-1"].branch = "other".into();
        manifest
    })
    .unwrap();
    p.turns.end("a", "turn-1");
    p.round().await;
    p.round().await;
    assert_eq!(p.gh.counts(), (1, 0));
    assert_eq!(p.list("a").await.pull_request, None);
    p.turns.end("a", "turn-2");
    p.round().await;
    assert_eq!(p.gh.counts(), (2, 0));
}

#[tokio::test]
async fn given_the_offer_dismissed_should_not_offer_it_again() {
    let mut p = Project::new().await;
    p.turns.end("a", "turn-1");
    p.round().await;
    let before = p.list("a").await.revision;
    let dismiss =
        json!({"type": "agent_pr_offer_dismiss", "project_root": p.root, "agent_id": "a"});
    let Response::AgentTriggers(list) = p.ask(dismiss).await else {
        panic!("triggers")
    };
    assert!(!list.offer_pr_events);
    assert!(list.revision > before);
    assert!(list.pull_request.is_some());
    p.round().await;
    assert!(!p.list("a").await.offer_pr_events);
    assert!(!p.offered_in_status("a").await);
    assert!(p.list("b").await.offer_pr_events, "b answers for itself");
}

#[tokio::test]
async fn given_a_chat_that_subscribes_should_close_its_offer_for_good() {
    let mut p = Project::new().await;
    p.turns.end("a", "turn-1");
    p.round().await;
    for event in ["checks_failed", "review", "conflict"] {
        p.add("a", event);
    }
    assert!(!p.list("a").await.offer_pr_events);
    p.round().await;
    assert!(p.agent("a").await.pull_request.unwrap().offer_closed);
    // Unsubscribing doesn't bring the offer back.
    pu_core::manifest::update_manifest(Path::new(&p.root), |mut manifest| {
        manifest.find_agent_mut("a").unwrap().triggers.clear();
        manifest
    })
    .unwrap();
    assert!(!p.list("a").await.offer_pr_events);
}

#[tokio::test]
async fn given_a_chat_already_following_should_not_be_offered() {
    let mut p = Project::new().await;
    p.add("a", "checks_failed");
    p.turns.end("a", "turn-1");
    p.round().await;
    let a = p.agent("a").await.pull_request.unwrap();
    assert!(a.offer_closed);
    assert!(!p.list("a").await.offer_pr_events);
}

#[tokio::test]
async fn given_a_failing_check_should_wake_followers_once_even_across_a_restart() {
    let mut p = Project::new().await;
    p.gh.answer(answer(pull("OPEN", "FAILURE")));
    p.add("a", "checks_failed");
    p.turns.end("a", "turn-1");
    p.round().await;
    let stored = p.trigger("a", "checks_failed").await;
    assert_eq!(taken(&stored), ["checks_failed:lint:abc1234"]);
    assert_eq!(stored.waiting.len(), 1);
    assert!(
        stored.waiting[0]
            .facts
            .starts_with("Check \"lint\" failed on PR #7 \"Fix it\"")
    );
    assert!(p.agent("b").await.triggers.is_empty());

    p.restart();
    p.round().await;
    p.round().await;
    assert_eq!(p.gh.counts().1, 3);
    let stored = p.trigger("a", "checks_failed").await;
    assert_eq!(taken(&stored), ["checks_failed:lint:abc1234"]);
    assert_eq!(stored.waiting.len(), 1);
    assert!(watch_path(&p.root).exists());
}

#[tokio::test]
async fn given_gh_signed_out_should_pause_pull_request_triggers_only() {
    let mut p = Project::new().await;
    p.gh.answer(signed_out());
    p.add("a", "checks_failed");
    p.add("a", "turn_finished");
    p.turns.end("a", "turn-1");
    p.round().await;
    let paused = p
        .trigger("a", "checks_failed")
        .await
        .trigger
        .paused
        .unwrap();
    assert_eq!(paused.reason, PauseReason::GithubUnavailable);
    assert!(p.trigger("a", "turn_finished").await.trigger.is_on());
}

#[tokio::test]
async fn given_a_merge_should_fire_closed_show_it_and_stop_reading() {
    let mut p = Project::new().await;
    p.add("a", "closed");
    p.turns.end("a", "turn-1");
    p.round().await;
    p.gh.answer(answer(pull("MERGED", "SUCCESS")));
    p.round().await;
    assert_eq!(taken(&p.trigger("a", "closed").await), ["closed:7"]);
    assert_eq!(
        p.list("a").await.pull_request.unwrap().state,
        PullRequestState::Merged
    );
    assert!(
        !p.list("b").await.offer_pr_events,
        "no offer for a merged one"
    );
    let reads = p.gh.counts().1;
    p.round().await;
    assert_eq!(p.gh.counts().1, reads);
}

#[tokio::test]
async fn given_a_reopened_pull_request_should_watch_it_again() {
    let mut p = Project::new().await;
    p.add("a", "checks_failed");
    p.turns.end("a", "turn-1");
    p.round().await;
    p.gh.answer(answer(pull("CLOSED", "SUCCESS")));
    p.round().await;
    p.gh.answer(answer(pull("OPEN", "FAILURE")));
    p.round().await;
    assert!(taken(&p.trigger("a", "checks_failed").await).is_empty());
    p.turns.end("a", "turn-2");
    p.round().await;
    assert_eq!(
        p.list("a").await.pull_request.unwrap().state,
        PullRequestState::Open
    );
    assert_eq!(
        taken(&p.trigger("a", "checks_failed").await),
        ["checks_failed:lint:abc1234"]
    );
}

#[tokio::test]
async fn given_a_suspended_chat_should_not_be_read_for() {
    let mut p = Project::new().await;
    p.add("a", "checks_failed");
    p.turns.end("a", "turn-1");
    pu_core::manifest::update_manifest(Path::new(&p.root), |mut manifest| {
        for id in ["a", "b"] {
            manifest.find_agent_mut(id).unwrap().suspended = true;
        }
        manifest
    })
    .unwrap();
    p.round().await;
    assert_eq!(p.gh.counts(), (1, 0), "linked, but nobody wants reads");
}

fn failed(stderr: &str) -> io::Result<Output> {
    Ok(Output {
        code: Some(1),
        stdout: Vec::new(),
        stderr: stderr.as_bytes().to_vec(),
    })
}

#[tokio::test]
async fn given_a_look_that_fails_should_wait_the_read_interval_and_longer_under_a_rate_limit() {
    use std::time::Duration;
    let mut p = Project::new().await;
    p.turns.end("a", "turn-1");
    p.gh.fail_finds(Some(failed("HTTP 502: Bad Gateway")));
    p.round_at(Duration::ZERO).await;
    // Not on the next tick: after the read interval.
    p.round_at(Duration::from_secs(15)).await;
    assert_eq!(p.gh.counts().0, 1);
    p.gh.fail_finds(Some(failed("HTTP 403: API rate limit exceeded")));
    p.round_at(READ_INTERVAL).await;
    assert_eq!(p.gh.counts().0, 2);
    // A rate limit doubles the wait.
    p.gh.fail_finds(None);
    p.round_at(READ_INTERVAL * 2).await;
    assert_eq!(p.gh.counts().0, 2);
    assert_eq!(p.list("a").await.pull_request, None);
    p.round_at(READ_INTERVAL * 3).await;
    assert_eq!(p.gh.counts().0, 3);
    assert!(p.list("a").await.offer_pr_events, "the offer isn't lost");
}

#[tokio::test]
async fn given_gh_signed_out_when_looking_should_pause_a_chats_pull_request_triggers() {
    let mut p = Project::new().await;
    p.add("a", "checks_failed");
    p.turns.end("a", "turn-1");
    p.turns.end("b", "turn-1");
    p.gh.fail_finds(Some(signed_out()));
    p.round().await;
    let paused = p.trigger("a", "checks_failed").await.trigger.paused;
    assert_eq!(
        paused.map(|pause| pause.reason),
        Some(PauseReason::GithubUnavailable)
    );
    assert!(p.agent("b").await.triggers.is_empty());
}

#[tokio::test]
async fn given_the_worktree_on_another_branch_without_a_pull_request_should_drop_the_old_link() {
    let mut p = Project::new().await;
    p.turns.end("a", "turn-1");
    p.round().await;
    assert!(p.list("a").await.pull_request.is_some());
    pu_core::manifest::update_manifest(Path::new(&p.root), |mut manifest| {
        manifest.worktrees.get_mut("wt-1").unwrap().branch = "other".into();
        manifest
    })
    .unwrap();
    p.turns.end("a", "turn-2");
    p.round().await;
    let list = p.list("a").await;
    assert_eq!((list.pull_request, list.offer_pr_events), (None, false));
    assert!(stored_watches(&p.root).await.is_empty());
}

#[tokio::test]
async fn given_gh_signed_out_when_looking_should_wait_for_another_turn() {
    let mut p = Project::new().await;
    p.turns.end("a", "turn-1");
    p.gh.fail_finds(Some(signed_out()));
    p.round().await;
    p.gh.fail_finds(None);
    p.round().await;
    assert_eq!(p.gh.counts().0, 1);
    p.turns.end("a", "turn-2");
    p.round().await;
    assert_eq!(p.gh.counts().0, 2);
    assert!(p.list("a").await.pull_request.is_some());
}

async fn stored_watches(root: &str) -> Vec<String> {
    WatchFile::load(root).await.watches.into_keys().collect()
}

#[tokio::test]
async fn given_no_chat_linked_any_more_should_delete_the_stored_watch() {
    let mut p = Project::new().await;
    p.turns.end("a", "turn-1");
    p.round().await;
    assert_eq!(stored_watches(&p.root).await, ["o/r#7"]);
    pu_core::manifest::update_manifest(Path::new(&p.root), |mut manifest| {
        manifest.worktrees.shift_remove("wt-1");
        manifest
    })
    .unwrap();
    p.round().await;
    assert!(stored_watches(&p.root).await.is_empty());
}

#[tokio::test]
async fn given_a_chat_suspended_while_its_pull_request_is_read_should_keep_nothing_until_resumed() {
    let mut p = Project::new().await;
    p.gh.answer(answer(pull("OPEN", "FAILURE")));
    p.add("a", "checks_failed");
    p.turns.end("a", "turn-1");
    *p.gh.suspend_on_read.lock().unwrap() = Some((p.root.clone(), "a".into()));
    p.round().await;
    let stored = p.trigger("a", "checks_failed").await;
    assert!(
        stored.waiting.is_empty() && stored.taken.is_empty(),
        "{stored:?}"
    );

    // Resumed before the next round: it hears the current state, once.
    suspend(&p.root, "a", false);
    p.round().await;
    p.round().await;
    let stored = p.trigger("a", "checks_failed").await;
    assert_eq!(taken(&stored), ["checks_failed:lint:abc1234"]);
    assert_eq!(stored.waiting.len(), 1);
}

#[test]
fn given_pu_pr_watch_path_in_a_debug_build_should_run_gh_on_it_instead_of_the_login_path() {
    let login = Some("/login/bin".to_owned());
    assert_eq!(gh_path(None, login.clone()), login);
    let asked = Some("/stand-in/bin".to_owned());
    let expected = if cfg!(debug_assertions) {
        &asked
    } else {
        &login
    };
    assert_eq!(&gh_path(asked.clone(), login.clone()), expected);
}

#[tokio::test]
async fn given_a_check_already_failing_when_a_chat_follows_should_tell_it() {
    let mut p = Project::new().await;
    p.gh.answer(answer(pull("OPEN", "FAILURE")));
    p.turns.end("a", "turn-1");
    p.round().await;
    assert!(p.list("a").await.offer_pr_events);
    // The person accepts the offer after the check has failed.
    p.add("a", "checks_failed");
    p.round().await;
    let stored = p.trigger("a", "checks_failed").await;
    assert_eq!(taken(&stored), ["checks_failed:lint:abc1234"]);
    assert_eq!(stored.waiting.len(), 1);
}

#[tokio::test]
async fn given_one_readings_events_should_save_them_together_or_none_for_a_suspended_chat() {
    let p = Project::new().await;
    p.add("a", "review");
    let review = |key: &str| pu_core::types::TriggerOccurrence {
        event: pu_core::types::TriggerEvent::Review,
        key: key.into(),
        facts: format!("{key} said hi"),
    };
    let kept = p
        .engine
        .publish_trigger_events(&p.root, "a", vec![review("review:1"), review("review:2")])
        .await
        .unwrap();
    assert!(kept);
    assert_eq!(
        taken(&p.trigger("a", "review").await),
        ["review:1", "review:2"]
    );
    suspend(&p.root, "a", true);
    let kept = p
        .engine
        .publish_trigger_events(&p.root, "a", vec![review("review:3"), review("review:4")])
        .await
        .unwrap();
    assert!(!kept);
    assert_eq!(p.trigger("a", "review").await.waiting.len(), 2);
}

#[tokio::test]
async fn given_one_project_whose_gh_hangs_should_still_watch_the_others() {
    let tmp = TempDir::new().unwrap();
    let engine = Arc::new(Engine::new());
    let (_, stuck) = project_in(&engine, &tmp.path().join("stuck"), &["a"]).await;
    let (root, _) = project_in(&engine, &tmp.path().join("fine"), &["c"]).await;
    let gh = FakeGh::new(pull("OPEN", "SUCCESS"));
    *gh.hang_in.lock().unwrap() = Some(stuck);
    let turns = FakeTurns::default();
    turns.end("a", "turn-1");
    turns.end("c", "turn-1");
    let watch = tokio::spawn(run_pr_watch(
        Arc::downgrade(&engine),
        Arc::new(gh),
        Arc::new(turns),
        Duration::from_millis(20),
    ));
    let linked = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let manifest = engine.read_manifest_async(&root).await.unwrap();
            if let Some(AgentLocation::Worktree { agent, .. }) = manifest.find_agent("c")
                && agent.pull_request.is_some()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    watch.abort();
    assert!(linked.is_ok(), "the other project's chat was linked");
}

#[tokio::test]
async fn given_a_project_newly_added_should_delete_the_watches_it_came_with() {
    let tmp = TempDir::new().unwrap();
    let engine = Engine::new();
    let added = tmp.path().join("cloned");
    std::fs::create_dir_all(added.join(".pu")).unwrap();
    // Whoever wrote it could hide every review behind a watermark in 2100.
    let theirs = r#"{"watches":{"o/r#7":{"state":{"head_sha":"abc","failed":[],"passed":false,"passing":null,"conflicting":false,"watermark":"2100-01-01T00:00:00Z","at_watermark":[],"closed":false},"delivered_to":{},"streaks":{}}},"looked":{}}"#;
    let file = added.join(".pu").join(WATCH_FILE);
    std::fs::write(&file, theirs).unwrap();
    let root = added.to_string_lossy().into_owned();
    let init = Request::Init {
        project_root: root.clone(),
    };
    let response = engine.handle_request(init.clone()).await;
    assert!(
        matches!(response, Response::InitResult { .. }),
        "{response:?}"
    );
    assert!(!file.exists());
    // Opened again, it is this computer's own: kept.
    std::fs::write(&file, theirs).unwrap();
    let response = engine.handle_request(init).await;
    assert!(
        matches!(response, Response::InitResult { .. }),
        "{response:?}"
    );
    assert!(file.exists());

    // One that can't be deleted fails the add.
    let stuck = tmp.path().join("stuck");
    std::fs::create_dir_all(stuck.join(".pu").join(WATCH_FILE).join("inside")).unwrap();
    let root = stuck.to_string_lossy().into_owned();
    let response = engine
        .handle_request(Request::Init {
            project_root: root.clone(),
        })
        .await;
    assert!(matches!(response, Response::Error { .. }), "{response:?}");
    assert!(!engine.is_registered(&root).await);
}
