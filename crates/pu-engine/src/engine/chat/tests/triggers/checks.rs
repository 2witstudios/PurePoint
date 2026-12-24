//! A running check ends with the chat it belongs to.

use pu_core::protocol::KillTarget;

use super::*;
use crate::engine_state::ProcessIdentity;

/// Lists its own process and a child's, then runs far longer than any wait.
const SLOW: &str = "sleep 90 & echo $! >> ids; echo $$ >> ids; echo run >> runs; wait";

/// Everything the checks started, by process ID.
struct Started(Vec<ProcessIdentity>);

impl Started {
    /// Well before the check's own end or time limit.
    async fn all_ended(&self) {
        within("the check's processes to end", async {
            while self.0.iter().any(ProcessIdentity::is_alive) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
    }
}

impl Chat {
    /// Add a check that keeps running, and wait until it has started all of it.
    async fn checking(&self) -> (String, Started) {
        let id = self
            .add(json!([check(SLOW, "until_passes")]))
            .await
            .remove(0);
        self.file("runs").await;
        (id, self.started())
    }

    fn started(&self) -> Started {
        let ids = std::fs::read_to_string(self.root.join("ids")).unwrap();
        let ids = ids.lines().map(|id| id.parse().unwrap());
        Started(ids.filter_map(ProcessIdentity::capture).collect())
    }

    async fn request(&self, request: Request) -> Response {
        within("an answer", Box::pin(self.engine.handle_request(request))).await
    }
}

#[tokio::test]
async fn given_a_suspended_chat_should_end_its_check_and_run_it_again_when_resumed() {
    let chat = Chat::new().await;
    let (id, started) = chat.checking().await;
    assert_eq!(started.0.len(), 2);
    let suspend = Request::Suspend {
        project_root: chat.pr().into(),
        target: SuspendTarget::Agent(chat.id.clone()),
    };
    let suspended = chat.request(suspend).await;
    assert!(
        matches!(suspended, Response::SuspendResult { .. }),
        "{suspended:?}"
    );
    started.all_ended().await;
    chat.settle().await;
    assert_eq!(chat.lines("runs"), 1);
    let trigger = chat.trigger(&id).await;
    assert!(trigger.is_on() && trigger.last.is_none(), "{trigger:?}");

    chat.ask(json!({"type": "resume"})).await;
    within("the check to run again", async {
        while chat.lines("runs") < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    chat.engine.checks.close().await;
}

#[tokio::test]
async fn given_a_killed_chat_should_end_its_check() {
    let chat = Chat::new().await;
    let (_, started) = chat.checking().await;
    let kill = Request::Kill {
        project_root: chat.pr().into(),
        target: KillTarget::Agent(chat.id.clone()),
        exclude: Vec::new(),
    };
    let killed = chat.request(kill).await;
    assert!(matches!(killed, Response::KillResult { .. }), "{killed:?}");
    started.all_ended().await;
    chat.settle().await;
    assert_eq!(chat.lines("runs"), 1);
}

#[tokio::test]
async fn given_a_removed_project_should_end_its_chats_checks() {
    let chat = Chat::new().await;
    let (_, started) = chat.checking().await;
    let root = chat.engine.registered_projects().remove(0);
    let remove = json!({"type": "remove_project", "project_root": root, "suspend_agents": true});
    let removed = chat.request(serde_json::from_value(remove).unwrap()).await;
    assert!(
        matches!(removed, Response::ProjectRemoved { removed: true, .. }),
        "{removed:?}"
    );
    started.all_ended().await;
    chat.settle().await;
    assert_eq!(chat.lines("runs"), 1);
}

/// A chat in a worktree of its own whose check is running, and the request
/// that deletes the worktree.
async fn checking_in_a_worktree() -> (Chat, Started, pu_core::protocol::Request) {
    let mut chat = Chat::new().await;
    for args in [
        &["init", "-q"][..],
        &["add", "-A", "--", ".", ":!.pu"],
        &["commit", "-qm", "first", "--allow-empty"],
    ] {
        let identity = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
        let git = std::process::Command::new("git")
            .args(identity)
            .args(args)
            .current_dir(&chat.root)
            .status();
        assert!(git.unwrap().success(), "{args:?}");
    }
    let create = json!({"type": "create_worktree", "project_root": chat.pr(), "name": "w"});
    let created = chat.request(serde_json::from_value(create).unwrap()).await;
    let Response::CreateWorktreeResult { worktree_id, .. } = created else {
        panic!("{created:?}");
    };
    let spawn = json!({"type": "spawn", "project_root": chat.pr(), "agent": "fake",
                       "prompt": "", "worktree": worktree_id});
    let spawned = chat.request(serde_json::from_value(spawn).unwrap()).await;
    let Response::SpawnResult { agent_id, .. } = spawned else {
        panic!("{spawned:?}");
    };
    chat.id = agent_id;

    // A check starts again when its chat's session opens under it.
    chat.until("open", |s| s.thread.native_session_id.is_some())
        .await;

    // Its files go with the worktree, so it writes to the project.
    let command = SLOW.replace(">> ", &format!(">> '{}'/", chat.pr()));
    chat.add(json!([check(&command, "until_passes")])).await;
    within("the check to start", async {
        while chat.lines("runs") == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let started = chat.started();
    let delete = json!({"type": "delete_worktree", "project_root": chat.pr(),
                        "worktree_id": worktree_id});
    (chat, started, serde_json::from_value(delete).unwrap())
}

fn assert_deleted(deleted: &Response) {
    assert!(
        matches!(deleted, Response::DeleteWorktreeResult { error: None, .. }),
        "{deleted:?}"
    );
}

#[tokio::test]
async fn given_a_deleted_worktree_should_end_its_chats_checks() {
    let (chat, started, delete) = checking_in_a_worktree().await;
    assert_deleted(&chat.request(delete).await);
    started.all_ended().await;
    chat.settle().await;
    assert_eq!(chat.lines("runs"), 1);
}

#[tokio::test]
async fn given_a_worktree_being_deleted_should_start_no_check_for_its_chats() {
    let (chat, started, delete) = checking_in_a_worktree().await;
    let (stopped, is_stopped) = tokio::sync::oneshot::channel();
    let (go_on, waits) = tokio::sync::oneshot::channel();
    *chat.engine.worktree_delete_probe.lock().unwrap() = Some((stopped, waits));
    let deleting = {
        let engine = chat.engine.clone();
        tokio::spawn(async move { engine.handle_request(delete).await })
    };
    is_stopped.await.unwrap();
    started.all_ended().await;

    // An edit or an event wakes the triggers; the check is still due.
    let session = chat.engine.live_chat(&chat.id).unwrap();
    chat.engine.watch_chat_triggers(&session);
    chat.settle().await;
    assert_eq!(chat.lines("runs"), 1);

    go_on.send(()).unwrap();
    assert_deleted(&deleting.await.unwrap());
    chat.settle().await;
    assert_eq!(chat.lines("runs"), 1);
}

/// `conversation_send` keeps no receipt, unlike the apps' usual request.
#[tokio::test]
async fn given_a_message_sent_without_a_receipt_should_end_the_check_at_once() {
    let chat = Chat::new().await;
    let (_, started) = chat.checking().await;
    // Its turn goes on until released, so only its start can end the check.
    chat.say("HOLD").await;
    started.all_ended().await;
    assert!(conversation(&chat.engine, &chat.id).await.is_running());
    chat.touch("release");
    chat.engine.checks.close().await;
}
