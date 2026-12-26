//! The OpenCode route through the engine: a stand-in ACP agent for the turns
//! and the stub `opencode serve` for the session's server side.

use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicBool, Ordering};

use pu_core::conversation::{
    ActionResult, ConversationAction, Item, ItemBody, ItemStatus, NoticeLevel, PermissionAction,
    SessionOrigin, Snapshot,
};
use pu_core::opencode_server::RedoStep;
use pu_core::protocol::{Request as Ipc, Response};

use super::*;
use crate::engine::Engine;
use crate::opencode_sidecar::tests::{Reply, Seen, Stub, fake_launch, stub};

const SESSION: &str = r#"{"id":"ses_turns","projectID":"prj_1","title":"Fix the bug","tokens":{"input":100,"output":20,"reasoning":3,"cache":{"read":5,"write":1}},"cost":0.25}"#;
const SESSION_STAGED: &str = r#"{"id":"ses_turns","projectID":"prj_1","title":"Fix the bug","revert":{"messageID":"msg_1"},"tokens":{"input":100,"output":20,"reasoning":3,"cache":{"read":5,"write":1}},"cost":0.25}"#;
const SESSION_RENAMED: &str =
    r#"{"id":"ses_turns","projectID":"prj_1","title":"Renamed","tokens":{},"cost":0}"#;
const MESSAGES: &str = r#"[{"id":"msg_2","type":"assistant"},{"id":"msg_1","type":"user","text":"<workspace note>\nhello"}]"#;
const STAGED: &str = r#"{"messageID":"msg_1","files":[{"file":"a.txt","status":"added","additions":1,"deletions":0}]}"#;
const MCP: &str =
    r#"[{"name":"docs","status":{"status":"needs_auth"},"integrationID":"int_docs"}]"#;
const SAVED: &str = r#"[{"id":"per_1","projectID":"prj_1","action":"shell","resource":"echo *","time":{"created":1,"updated":2}}]"#;

const INTEGRATIONS: &str = r#"[{"id":"int_docs","methods":[{"type":"oauth","id":"m_oauth"}]}]"#;
const ATTEMPT: &str = r#"{"attemptID":"att_1","url":"http://127.0.0.1:1/authorize","instructions":"Sign in.","mode":"auto","time":{"expires":0}}"#;

/// Pauses for chosen requests, keyed `"METHOD /path"`, in milliseconds.
pub(super) type Delays = Arc<StdMutex<HashMap<String, u64>>>;

/// The server side of `ses_turns`, tracking the revert boundary and title.
fn server() -> (
    Arc<AtomicBool>,
    Delays,
    crate::opencode_sidecar::tests::Responder,
) {
    let staged = Arc::new(AtomicBool::new(false));
    let renamed = Arc::new(AtomicBool::new(false));
    let delays: Delays = Arc::default();
    let state = Arc::clone(&staged);
    let pauses = Arc::clone(&delays);
    let responder = Arc::new(move |seen: &Seen, _| {
        let path = seen.path.split('?').next().unwrap_or_default();
        let reply = route_reply(seen, path, &state, &renamed);
        match (
            reply,
            pauses
                .lock()
                .unwrap()
                .get(&format!("{} {path}", seen.method)),
        ) {
            (Reply::Json(status, body), Some(ms)) => Reply::Slow(*ms, status, body),
            (reply, _) => reply,
        }
    });
    (staged, delays, responder)
}

fn route_reply(seen: &Seen, path: &str, state: &AtomicBool, renamed: &AtomicBool) -> Reply {
    match (seen.method.as_str(), path) {
        ("GET", "/api/event") => Reply::Sse(vec![]),
        ("GET", "/api/info") => Reply::Json(200, r#"{"version":"2.1.3"}"#),
        ("GET", "/api/session/ses_turns") if renamed.load(Ordering::SeqCst) => {
            Reply::Json(200, SESSION_RENAMED)
        }
        ("GET", "/api/session/ses_turns") if state.load(Ordering::SeqCst) => {
            Reply::Json(200, SESSION_STAGED)
        }
        ("GET", "/api/session/ses_turns") => Reply::Json(200, SESSION),
        ("PATCH", "/api/session/ses_turns") => {
            renamed.store(true, Ordering::SeqCst);
            Reply::Json(200, SESSION_RENAMED)
        }
        ("GET", "/api/session/ses_turns/message") => Reply::Json(200, MESSAGES),
        ("POST", "/api/session/ses_turns/revert/stage") => {
            state.store(true, Ordering::SeqCst);
            Reply::Json(200, STAGED)
        }
        ("DELETE", "/api/session/ses_turns/revert") => {
            state.store(false, Ordering::SeqCst);
            Reply::Json(200, "true")
        }
        ("GET", "/api/mcp") => Reply::Json(200, MCP),
        ("GET", "/api/permission/saved") => Reply::Json(200, SAVED),
        ("DELETE", "/api/permission/saved/per_1") => Reply::Json(200, "true"),
        ("GET", "/api/integration") => Reply::Json(200, INTEGRATIONS),
        ("POST", "/api/integration/int_docs/connect/oauth") => Reply::Json(200, ATTEMPT),
        ("GET", "/api/integration/int_docs/connect/oauth/att_1") => {
            Reply::Json(200, r#"{"status":"pending"}"#)
        }
        _ => Reply::Json(404, r#"{"name":"NotFoundError","data":{"message":"no"}}"#),
    }
}

pub(super) struct World {
    pub(super) engine: Engine,
    pub(super) agent_id: String,
    stub: Stub,
    pub(super) staged: Arc<AtomicBool>,
    delays: Delays,
    project: String,
    _tmp: tempfile::TempDir,
}

async fn world() -> World {
    world_with(crate::chat::FAKE_ACP_TURNS).await
}

/// OpenCode replays a loaded session's history, undone messages included.
/// Each request is logged to `log`.
fn replaying_agent(log: &std::path::Path) -> String {
    crate::chat::FAKE_ACP_TURNS
        .replace(
            "while IFS= read -r line; do\n",
            &format!(
                "while IFS= read -r line; do\n  printf '%s\\n' \"$line\" >> '{}'\n",
                log.display()
            ),
        )
        .replace(
        r#"    *'"session/new"'*|*'"session/load"'*)"#,
        r#"    *'"session/load"'*)
      echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_turns","update":{"sessionUpdate":"user_message_chunk","messageId":"msg_1","content":{"type":"text","text":"hello"}}}}'
      echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_turns","update":{"sessionUpdate":"agent_message_chunk","messageId":"msg_2","content":{"type":"text","text":"the undone reply"}}}}'
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"sessionId\":\"ses_turns\"}}" ;;
    *'"session/new"'*)"#,
        )
}

async fn world_with(agent: &str) -> World {
    world_routed(agent, OpencodeRoute::with_launch).await
}

/// A world whose route is made from the stub's sidecar launch by `route`.
async fn world_routed(agent: &str, route: impl FnOnce(SidecarLaunch) -> OpencodeRoute) -> World {
    world_served(agent, server(), route).await
}

/// A world whose sidecar stub answers with `served`'s responder.
pub(super) async fn world_served(
    agent: &str,
    served: (
        Arc<AtomicBool>,
        Delays,
        crate::opencode_sidecar::tests::Responder,
    ),
    route: impl FnOnce(SidecarLaunch) -> OpencodeRoute,
) -> World {
    let tmp = tempfile::TempDir::new().unwrap();
    let root = tmp.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let pr = root.to_string_lossy().to_string();
    let engine = Engine::new();
    engine
        .handle_request(Ipc::Init {
            project_root: pr.clone(),
        })
        .await;
    let script = tmp.path().join("agent.sh");
    std::fs::write(&script, agent).unwrap();
    std::fs::write(
        root.join(".pu/config.yaml"),
        format!(
            "agents:\n  opencode:\n    name: opencode\n    command: sh {}\n    driver: acp\n    mode: chat\n",
            script.display()
        ),
    )
    .unwrap();
    let (staged, delays, responder) = served;
    let stub = stub(responder).await;
    let state = tmp.path().join("sidecar");
    std::fs::create_dir_all(&state).unwrap();
    let route = Arc::new(route(fake_launch(&state, stub.port, "127.0.0.1")));
    engine.register_action_route("opencode", route);
    let agent_id = match engine
        .handle_request(Ipc::Spawn {
            prefer_chat: Default::default(),
            mode: None,
            project_root: pr.clone(),
            prompt: String::new(),
            agent: "opencode".into(),
            // Named, so that no title session starts beside the chat.
            name: Some("Fake".into()),
            base: None,
            root: true,
            worktree: None,
            command: None,
            no_auto: false,
            extra_args: vec![],
            plan_mode: false,
            trigger: None,
            placement: None,
            fetch_base: false,
            allow_local_base: false,
            base_commit: None,
            role: None,
            op_id: None,
        })
        .await
    {
        Response::SpawnResult { agent_id, .. } => agent_id,
        other => panic!("expected SpawnResult, got {other:?}"),
    };
    World {
        engine,
        agent_id,
        stub,
        staged,
        delays,
        project: pr,
        _tmp: tmp,
    }
}

impl World {
    pub(super) async fn snapshot(&self) -> Snapshot {
        self.engine
            .chat(&self.agent_id)
            .await
            .unwrap()
            .snapshot()
            .await
    }

    pub(super) async fn send(&self, text: &str) {
        self.engine
            .chat(&self.agent_id)
            .await
            .unwrap()
            .send(text)
            .await
            .unwrap();
    }

    /// Wait (up to 10 s) for the snapshot to satisfy `done`.
    pub(super) async fn until(&self, done: impl Fn(&Snapshot) -> bool) -> Snapshot {
        for _ in 0..200 {
            let snapshot = self.snapshot().await;
            if done(&snapshot) {
                return snapshot;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("never settled: {:#?}", self.snapshot().await);
    }

    pub(super) async fn act(&self, action: ConversationAction) -> Response {
        self.engine
            .handle_request(Ipc::ConversationAction {
                agent_id: self.agent_id.clone(),
                action,
            })
            .await
    }

    fn pause(&self, request: &str, ms: u64) {
        self.delays.lock().unwrap().insert(request.to_owned(), ms);
    }

    pub(super) fn seen(&self, method: &str, path: &str) -> Vec<Seen> {
        self.stub
            .seen
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.method == method && s.path.starts_with(path))
            .cloned()
            .collect()
    }
}

fn prompt_id(snapshot: &Snapshot) -> String {
    snapshot
        .items
        .iter()
        .find(|i| matches!(i.body, ItemBody::UserMessage { .. }))
        .map(|i| i.id.clone())
        .expect("a prompt")
}

pub(super) fn notices(snapshot: &Snapshot) -> Vec<String> {
    snapshot
        .items
        .iter()
        .filter_map(|i| match &i.body {
            ItemBody::Notice { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn message(response: &Response) -> &str {
    match response {
        Response::Error { message, .. } => message,
        _ => "",
    }
}

fn code(response: &Response) -> &str {
    match response {
        Response::Error { code, .. } => code,
        _ => "",
    }
}

#[tokio::test]
async fn given_a_finished_turn_should_read_title_usage_and_mcp_into_session_info_and_offer_undo() {
    // given
    let world = world().await;

    // when
    world.send("hello").await;

    // then
    let snapshot = world
        .until(|s| s.session.title.as_deref() == Some("Fix the bug"))
        .await;
    let usage = snapshot.session.usage.clone().unwrap();
    assert_eq!(usage.total.unwrap().input_tokens, 100);
    assert_eq!(usage.cost.unwrap().amount, 0.25);
    assert_eq!(snapshot.session.mcp_servers[0].name, "docs");
    assert_eq!(snapshot.session.rewind_options[0].id, "undo");
    let snapshot = world
        .until(|s| {
            s.items.iter().any(|i| {
                matches!(&i.body, ItemBody::UserMessage { rewind: Some(r), .. } if r == &["undo".to_owned()])
            })
        })
        .await;
    let caps = snapshot.capabilities;
    assert!(
        caps.rewind
            && caps.redo
            && caps.rename
            && caps.stats
            && caps.mcp_actions
            && caps.saved_permissions,
        "{caps:?}"
    );
    assert!(!caps.share, "share was removed upstream");
}

#[tokio::test]
async fn given_undo_then_redo_should_stage_the_prompt_with_files_then_clear_it() {
    // given
    let world = world().await;
    world.send("hello").await;
    let snapshot = world.until(|s| s.session.title.is_some()).await;
    let item_id = prompt_id(&snapshot);
    let exchange: Vec<String> = snapshot.items.iter().map(|i| i.id.clone()).collect();

    // when
    let undo = world
        .act(ConversationAction::Rewind {
            item_id: item_id.clone(),
            option_id: "undo".into(),
        })
        .await;

    // then: OpenCode's own message ID, with its files
    assert!(
        matches!(
            undo,
            Response::ConversationActionResult {
                result: ActionResult::Ok,
                ..
            }
        ),
        "{undo:?}"
    );
    let stage = world.seen("POST", "/api/session/ses_turns/revert/stage");
    assert_eq!(stage.len(), 1);
    let body: serde_json::Value = serde_json::from_str(&stage[0].body).unwrap();
    assert_eq!(body["messageID"], "msg_1");
    assert_eq!(body["files"], true);
    assert!(world.staged.load(Ordering::SeqCst));
    let undone = world.snapshot().await;
    assert!(notices(&undone)[0].contains("a.txt"));
    for id in &exchange {
        assert!(
            !undone.items.iter().any(|i| &i.id == id),
            "{id} leaves the transcript: {:#?}",
            undone.items
        );
    }

    // when
    let redo = world.act(ConversationAction::Redo).await;

    // then: the only prompt was undone, so redo drops the boundary
    assert!(
        matches!(
            redo,
            Response::ConversationActionResult {
                result: ActionResult::Ok,
                ..
            }
        ),
        "{redo:?}"
    );
    assert_eq!(
        world.seen("DELETE", "/api/session/ses_turns/revert").len(),
        1
    );
    assert!(!world.staged.load(Ordering::SeqCst));
    let redone = world.snapshot().await;
    for id in &exchange {
        assert!(redone.items.iter().any(|i| &i.id == id), "{id} is back");
    }
}

fn item(id: &str, body: ItemBody) -> Item {
    Item::new(id, None, ItemStatus::Completed, body)
}

fn prompt(id: &str, text: &str) -> Item {
    item(
        id,
        ItemBody::UserMessage {
            text: text.into(),
            attachments: None,
            mentions: None,
            rewind: None,
            review: None,
        },
    )
}

fn reply(id: &str) -> Item {
    item(
        id,
        ItemBody::Notice {
            level: NoticeLevel::Info,
            text: id.into(),
        },
    )
}

fn ids(items: &[Item]) -> Vec<&str> {
    items.iter().map(|i| i.id.as_str()).collect()
}

#[test]
fn given_two_undos_then_redos_should_restore_one_exchange_at_a_time() {
    // given: three exchanges, OpenCode's copy of the first prompt carrying
    // PurePoint's workspace note
    let items = vec![
        prompt("p1", "one"),
        reply("r1"),
        prompt("p2", "two"),
        reply("r2"),
        prompt("p3", "two"),
        reply("r3"),
    ];
    let native = vec![
        ("msg_1".to_owned(), "<note>\none".to_owned()),
        ("msg_2".to_owned(), "two".to_owned()),
        ("msg_3".to_owned(), "two".to_owned()),
    ];

    // when: undo from p3, then from p2 (the earlier undo's items go after)
    let later = undo_cut(&items, "p3", &native, &HashMap::new());
    let mut stash = undo_cut(&items[..4], "p2", &native, &HashMap::new());
    stash.extend(later);

    // then: each exchange is tagged with its own OpenCode message
    let tags: Vec<Option<&str>> = stash.iter().map(|(m, _)| m.as_deref()).collect();
    assert_eq!(
        tags,
        [Some("msg_2"), Some("msg_2"), Some("msg_3"), Some("msg_3")]
    );

    // when: redo moves the boundary to msg_3, then clears it
    let first = redo_take(&mut stash, &RedoStep::Stage("msg_3".into()));
    let rest = redo_take(&mut stash, &RedoStep::Clear);

    // then
    assert_eq!(ids(&first), ["p2", "r2"]);
    assert_eq!(ids(&rest), ["p3", "r3"]);
    assert!(stash.is_empty());
}

#[test]
fn given_a_boundary_the_stash_does_not_hold_should_restore_nothing() {
    // given: a stash, and a boundary it never saw (undone before a restart)
    let items = vec![prompt("p1", "one"), reply("r1")];
    let native = vec![("msg_1".to_owned(), "one".to_owned())];
    let mut stash = undo_cut(&items, "p1", &native, &HashMap::new());

    // when
    let restored = redo_take(&mut stash, &RedoStep::Stage("msg_9".into()));

    // then
    assert!(restored.is_empty());
    assert_eq!(stash.len(), 2);
    assert!(undo_cut(&items, "missing", &native, &HashMap::new()).is_empty());
}

#[tokio::test]
async fn given_a_redo_whose_undone_items_were_not_kept_should_refuse_it_without_calling_the_server()
{
    // given: an undo whose kept items are gone (undone outside this chat)
    let world = world().await;
    world.send("hello").await;
    let snapshot = world.until(|s| s.session.title.is_some()).await;
    let item_id = prompt_id(&snapshot);
    world
        .act(ConversationAction::Rewind {
            item_id,
            option_id: "undo".into(),
        })
        .await;
    world
        .engine
        .chat(&world.agent_id)
        .await
        .unwrap()
        .apply_host_change(vec![], super::STASH_KEY, None)
        .await;

    // when
    let redo = world.act(ConversationAction::Redo).await;

    // then: OpenCode is not redone into a transcript that cannot follow
    assert_eq!(code(&redo), "INVALID_STATE", "{redo:?}");
    assert!(
        world
            .seen("DELETE", "/api/session/ses_turns/revert")
            .is_empty()
    );
    assert_eq!(
        world
            .seen("POST", "/api/session/ses_turns/revert/stage")
            .len(),
        1,
        "only the undo"
    );
}

#[tokio::test]
async fn given_a_running_turn_should_refuse_undo_and_redo_without_calling_the_server() {
    // given: a turn that takes a second
    let world = world().await;
    world.send("hello").await;
    let snapshot = world.until(|s| s.session.title.is_some()).await;
    let item_id = prompt_id(&snapshot);
    world.send("slow").await;

    // when
    let undo = world
        .act(ConversationAction::Rewind {
            item_id,
            option_id: "undo".into(),
        })
        .await;
    let redo = world.act(ConversationAction::Redo).await;

    // then
    assert_eq!(code(&undo), "INVALID_STATE", "{undo:?}");
    assert_eq!(code(&redo), "INVALID_STATE", "{redo:?}");
    assert!(message(&undo).contains("wait for the turn"), "{undo:?}");
    assert!(message(&redo).contains("wait for the turn"), "{redo:?}");
    assert!(
        world
            .seen("POST", "/api/session/ses_turns/revert")
            .is_empty()
    );
    assert!(
        world
            .seen("DELETE", "/api/session/ses_turns/revert")
            .is_empty()
    );
}

#[tokio::test]
async fn given_rename_should_patch_the_title_and_show_it() {
    // given
    let world = world().await;
    world.send("hello").await;
    world.until(|s| s.session.title.is_some()).await;

    // when
    let renamed = world
        .act(ConversationAction::Rename {
            title: "  Renamed ".into(),
        })
        .await;

    // then
    assert!(
        matches!(renamed, Response::ConversationActionResult { .. }),
        "{renamed:?}"
    );
    let patch = world.seen("PATCH", "/api/session/ses_turns");
    let body: serde_json::Value = serde_json::from_str(&patch[0].body).unwrap();
    assert_eq!(body["title"], "Renamed");
    world
        .until(|s| s.session.title.as_deref() == Some("Renamed"))
        .await;
}

#[tokio::test]
async fn given_saved_permissions_should_list_them_for_the_project_and_revoke_one() {
    // given
    let world = world().await;
    world.send("hello").await;
    world.until(|s| s.session.title.is_some()).await;

    // when
    let listed = world.act(ConversationAction::SavedPermissions).await;
    let revoked = world
        .act(ConversationAction::RevokePermission { id: "per_1".into() })
        .await;

    // then
    let Response::ConversationActionResult {
        result: ActionResult::SavedPermissions { rules },
        ..
    } = listed
    else {
        panic!("expected saved permissions, got {listed:?}");
    };
    assert_eq!(rules[0].id, "per_1");
    assert_eq!(rules[0].pattern, "echo *");
    assert_eq!(rules[0].action, PermissionAction::Allow);
    assert!(
        world
            .seen("GET", "/api/permission/saved?projectID=prj_1")
            .len()
            == 1
    );
    assert!(
        matches!(revoked, Response::ConversationActionResult { .. }),
        "{revoked:?}"
    );
    assert_eq!(world.seen("DELETE", "/api/permission/saved/per_1").len(), 1);
}

#[tokio::test]
async fn given_an_undo_should_still_show_the_undone_transcript_after_a_daemon_restart() {
    // given: an undone exchange, saved
    let world = world().await;
    world.send("hello").await;
    let snapshot = world.until(|s| s.session.title.is_some()).await;
    let item_id = prompt_id(&snapshot);
    world
        .act(ConversationAction::Rewind {
            item_id: item_id.clone(),
            option_id: "undo".into(),
        })
        .await;
    let chat = world.engine.chat(&world.agent_id).await.unwrap();
    let undone = chat.snapshot().await;
    chat.saved(undone.revision).await.unwrap();
    drop(chat);

    // when: the daemon restarts and the chat is read again
    let World {
        engine,
        agent_id,
        project,
        _tmp,
        ..
    } = world;
    drop(engine);
    let restarted = Engine::new();
    restarted
        .handle_request(Ipc::Init {
            project_root: project,
        })
        .await;
    let reopened = restarted.chat(&agent_id).await.unwrap().snapshot().await;

    // then
    assert!(
        !reopened.items.iter().any(|i| i.id == item_id),
        "{:#?}",
        reopened.items
    );
    assert_eq!(
        notices(&reopened),
        notices(&undone),
        "the undo notice is kept"
    );
}

#[tokio::test]
async fn given_an_undo_should_stay_undone_when_the_reopened_chat_resumes_the_session() {
    // given: an undone exchange, saved, in a session whose load replays it
    let log = tempfile::NamedTempFile::new().unwrap();
    let agent = replaying_agent(log.path());
    let world = world_with(&agent).await;
    world.send("hello").await;
    let snapshot = world.until(|s| s.session.title.is_some()).await;
    let item_id = prompt_id(&snapshot);
    let undo = world
        .act(ConversationAction::Rewind {
            item_id: item_id.clone(),
            option_id: "undo".into(),
        })
        .await;
    assert!(
        matches!(undo, Response::ConversationActionResult { .. }),
        "{undo:?}"
    );
    let chat = world.engine.chat(&world.agent_id).await.unwrap();
    let undone = chat.snapshot().await;
    chat.saved(undone.revision).await.unwrap();
    drop(chat);
    let World {
        engine,
        agent_id,
        project,
        _tmp,
        ..
    } = world;
    drop(engine);

    // when: the restarted daemon reopens the chat and the next message
    // starts the agent, loading the session
    let restarted = Engine::new();
    restarted
        .handle_request(Ipc::Init {
            project_root: project,
        })
        .await;
    let chat = restarted.chat(&agent_id).await.unwrap();
    chat.send("again").await.unwrap();
    let mut reopened = chat.snapshot().await;
    for _ in 0..200 {
        if reopened.turn.is_some() && !turn_running(&reopened) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        reopened = chat.snapshot().await;
    }

    // then: the replayed history does not bring the undone exchange back
    let prompts: Vec<&str> = reopened
        .items
        .iter()
        .filter_map(|i| match &i.body {
            ItemBody::UserMessage { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let requests = std::fs::read_to_string(log.path()).unwrap();
    assert!(
        requests.contains(r#""session/load""#) && requests.contains("ses_turns"),
        "the reopened chat loads the session: {requests}"
    );
    let replies: Vec<&str> = reopened
        .items
        .iter()
        .filter_map(|i| match &i.body {
            ItemBody::AssistantMessage { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(prompts, ["again"], "{:#?}", reopened.items);
    assert_eq!(replies, ["ok"], "{:#?}", reopened.items);
    assert!(!reopened.items.iter().any(|i| i.id == item_id));
    assert_eq!(
        notices(&reopened)[..notices(&undone).len()],
        notices(&undone)[..],
        "the undo notice is kept"
    );
}

#[tokio::test]
async fn given_an_undo_before_a_daemon_restart_should_redo_it_into_the_transcript() {
    // given: an undone exchange, saved
    let world = world().await;
    world.send("hello").await;
    let snapshot = world.until(|s| s.session.title.is_some()).await;
    let exchange: Vec<String> = snapshot.items.iter().map(|i| i.id.clone()).collect();
    world
        .act(ConversationAction::Rewind {
            item_id: prompt_id(&snapshot),
            option_id: "undo".into(),
        })
        .await;
    let chat = world.engine.chat(&world.agent_id).await.unwrap();
    let undone = chat.snapshot().await;
    chat.saved(undone.revision).await.unwrap();
    drop(chat);

    // when: the daemon restarts, then redoes
    let World {
        engine,
        agent_id,
        stub,
        project,
        _tmp,
        ..
    } = world;
    drop(engine);
    let restarted = Engine::new();
    restarted
        .handle_request(Ipc::Init {
            project_root: project,
        })
        .await;
    let state = _tmp.path().join("sidecar");
    restarted.register_action_route(
        "opencode",
        Arc::new(OpencodeRoute::with_launch(fake_launch(
            &state,
            stub.port,
            "127.0.0.1",
        ))),
    );
    let redo = restarted
        .handle_request(Ipc::ConversationAction {
            agent_id: agent_id.clone(),
            action: ConversationAction::Redo,
        })
        .await;

    // then: the undone exchange is back, as before the undo
    assert!(
        matches!(
            redo,
            Response::ConversationActionResult {
                result: ActionResult::Ok,
                ..
            }
        ),
        "{redo:?}"
    );
    let redone = restarted.chat(&agent_id).await.unwrap().snapshot().await;
    let ids: Vec<&str> = redone.items.iter().map(|i| i.id.as_str()).collect();
    for id in &exchange {
        assert!(ids.contains(&id.as_str()), "{id} is back: {ids:?}");
    }
}

#[test]
fn given_a_message_id_from_the_driver_should_tag_by_it_over_prompt_text() {
    // given: OpenCode's copy of the prompt reads differently, but the driver
    // knows the message behind it
    let items = vec![prompt("p1", "fix it"), reply("r1")];
    let native = vec![("msg_7".to_owned(), "something else".to_owned())];
    let known = HashMap::from([("p1".to_owned(), "msg_7".to_owned())]);

    // when
    let stash = undo_cut(&items, "p1", &native, &known);

    // then
    let tags: Vec<Option<&str>> = stash.iter().map(|(m, _)| m.as_deref()).collect();
    assert_eq!(tags, [Some("msg_7"), Some("msg_7")]);
    assert_eq!(undo_cut(&items, "p1", &native, &HashMap::new())[0].0, None);
}

#[tokio::test]
async fn given_a_followed_chat_should_report_its_sidecar_in_agent_health() {
    // given: a turn has ended, so the session info was re-read
    let world = world().await;
    world.send("hello").await;
    world.until(|s| s.session.title.is_some()).await;

    // when
    let report = world
        .engine
        .handle_request(Ipc::AgentHealth {
            project_root: world.project.clone(),
        })
        .await;

    // then
    let Response::AgentHealthReport { companions, .. } = report else {
        panic!("expected a health report, got {report:?}");
    };
    assert_eq!(companions.len(), 1, "{companions:?}");
    let row = &companions[0];
    assert_eq!(row.agent_id, world.agent_id);
    assert_eq!(row.kind, "opencode serve");
    assert!(row.running, "{row:?}");
    assert!(row.loopback, "{row:?}");
    assert_eq!(row.port, Some(world.stub.port));
    assert!(row.pid.is_some());
    assert!(row.last_refresh_ms.is_some(), "{row:?}");
    assert_eq!(row.last_error, None);

    // and: another project's report leaves it out
    let other = world
        .engine
        .handle_request(Ipc::AgentHealth {
            project_root: format!("{}-other", world.project),
        })
        .await;
    if let Response::AgentHealthReport { companions, .. } = other {
        assert!(companions.is_empty());
    }
}

fn sidecar(directory: &str, url: Option<&str>, last_error: Option<&str>) -> SidecarHealth {
    SidecarHealth {
        directory: directory.into(),
        disclaim: false,
        users: 1,
        running: url.is_some(),
        pid: url.map(|_| 42),
        url: url.map(str::to_owned),
        last_error: last_error.map(str::to_owned),
    }
}

#[test]
fn given_sidecar_states_should_report_address_loopback_and_the_newest_error() {
    let dir = std::env::temp_dir();
    let canonical = canonical_dir(&dir).to_string_lossy().into_owned();
    let followed = |error: Option<&str>| Followed {
        project_root: "/p".into(),
        directory: dir.to_string_lossy().into_owned(),
        disclaim: false,
        last_refresh_ms: Some(5),
        last_error: error.map(str::to_owned),
    };

    // given a loopback sidecar
    let row = companion_row(
        "ag-1".into(),
        followed(None),
        &[sidecar(&canonical, Some("http://127.0.0.1:4100"), None)],
    );
    assert!(row.running && row.loopback);
    assert_eq!(
        (row.port, row.pid, row.last_refresh_ms),
        (Some(4100), Some(42), Some(5))
    );

    // given IPv6 loopback, and an address that is not loopback
    let v6 = companion_row(
        "ag-1".into(),
        followed(None),
        &[sidecar(&canonical, Some("http://[::1]:4100"), None)],
    );
    assert!(v6.loopback);
    let wide = companion_row(
        "ag-1".into(),
        followed(None),
        &[sidecar(&canonical, Some("http://192.168.1.4:4100"), None)],
    );
    assert!(!wide.loopback);

    // given a sidecar that failed to start: not running, its error shown
    let failed = companion_row(
        "ag-1".into(),
        followed(None),
        &[sidecar(&canonical, None, Some("opencode not found"))],
    );
    assert!(!failed.running && !failed.loopback);
    assert_eq!(failed.last_error.as_deref(), Some("opencode not found"));

    // given a failed re-read: the route's error wins
    let reread = companion_row(
        "ag-1".into(),
        followed(Some("reading the session: timed out")),
        &[sidecar(&canonical, Some("http://127.0.0.1:1"), Some("old"))],
    );
    assert_eq!(
        reread.last_error.as_deref(),
        Some("reading the session: timed out")
    );

    // given no sidecar yet
    let none = companion_row("ag-1".into(), followed(None), &[]);
    assert!(!none.running && none.port.is_none());
}

fn ok(response: &Response) -> bool {
    matches!(response, Response::ConversationActionResult { .. })
}

#[tokio::test]
async fn given_a_turn_that_starts_while_an_undo_waits_on_the_server_should_refuse_before_staging() {
    // given: an idle chat, and a server slow to list its messages
    let world = world().await;
    world.send("hello").await;
    let snapshot = world.until(|s| s.session.title.is_some()).await;
    let item_id = prompt_id(&snapshot);
    world.pause("GET /api/session/ses_turns/message", 600);

    // when: a turn starts while the undo waits for the list
    let undo = async {
        world
            .act(ConversationAction::Rewind {
                item_id,
                option_id: "undo".into(),
            })
            .await
    };
    let prompt = async {
        tokio::time::sleep(Duration::from_millis(150)).await;
        world.send("slow").await;
    };
    let (undo, ()) = tokio::join!(undo, prompt);

    // then: the check under the lock caught it, and OpenCode was not touched
    assert_eq!(code(&undo), "INVALID_STATE", "{undo:?}");
    assert!(message(&undo).contains("wait for the turn"), "{undo:?}");
    assert!(
        world
            .seen("POST", "/api/session/ses_turns/revert")
            .is_empty()
    );
}

#[tokio::test]
async fn given_two_actions_on_one_chat_should_run_them_one_at_a_time() {
    // given: a server that takes 400 ms per rename
    let world = world().await;
    world.send("hello").await;
    world.until(|s| s.session.title.is_some()).await;
    world.pause("PATCH /api/session/ses_turns", 400);

    // when: two renames arrive together
    let started = tokio::time::Instant::now();
    let rename = |title: &str| {
        world.act(ConversationAction::Rename {
            title: title.into(),
        })
    };
    let (first, second) = tokio::join!(rename("One"), rename("Two"));

    // then: both ran, the second after the first
    assert!(ok(&first) && ok(&second), "{first:?} {second:?}");
    assert_eq!(world.seen("PATCH", "/api/session/ses_turns").len(), 2);
    assert!(
        started.elapsed() >= Duration::from_millis(800),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn given_a_sidecar_still_starting_should_say_so_then_serve_once_it_is_up() {
    // given: a sidecar that takes 2 s to come up, and actions that wait 300 ms
    let world = world_routed(crate::chat::FAKE_ACP_TURNS, |mut launch| {
        launch.args[1] = format!("sleep 2; {}", launch.args[1]);
        OpencodeRoute::with_launch(launch).with_start_budget(Duration::from_millis(300))
    })
    .await;
    world.send("hello").await;
    world.until(|s| s.thread.native_session_id.is_some()).await;

    // when
    let early = world
        .act(ConversationAction::Rename {
            title: "Early".into(),
        })
        .await;

    // then: a starting state, not a timeout; the start went on and serves
    assert_eq!(code(&early), "INVALID_STATE", "{early:?}");
    assert!(message(&early).contains("still starting"), "{early:?}");
    let mut later = early;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        later = world
            .act(ConversationAction::Rename {
                title: "Later".into(),
            })
            .await;
        if ok(&later) {
            break;
        }
    }
    assert!(ok(&later), "{later:?}");
}

#[test]
fn given_the_route_should_give_its_actions_more_time_than_the_default() {
    let route = OpencodeRoute::default();
    let rename = route
        .timeout(&ConversationAction::Rename { title: "t".into() })
        .unwrap();
    let stats = route.timeout(&ConversationAction::Stats).unwrap();
    assert!(rename > crate::chat::ACTION_TIMEOUT);
    // the reply waits longer than the work it covers
    assert!(rename > START_BUDGET + 4 * CALL_TIMEOUT);
    assert!(stats > START_BUDGET + CALL_TIMEOUT + STATS_TIMEOUT);
}

#[tokio::test]
async fn given_an_undo_during_a_slow_re_read_should_not_bring_the_removed_prompts_back() {
    // given: two exchanges, and MCP status slow to read
    let world = world().await;
    world.send("hello").await;
    let snapshot = world.until(|s| s.session.title.is_some()).await;
    let first = prompt_id(&snapshot);
    world.pause("GET /api/mcp", 700);
    world.send("again").await;
    world
        .until(|s| {
            s.items
                .iter()
                .filter(|i| matches!(i.body, ItemBody::UserMessage { .. }))
                .count()
                == 2
                && !turn_running(s)
        })
        .await;

    // when: the undo lands while the turn end's re-read waits on the server
    let undo = world
        .act(ConversationAction::Rewind {
            item_id: first.clone(),
            option_id: "undo".into(),
        })
        .await;
    assert!(ok(&undo), "{undo:?}");
    tokio::time::sleep(Duration::from_millis(1500)).await;

    // then: no re-read put a prompt back
    let after = world.snapshot().await;
    assert!(
        !after
            .items
            .iter()
            .any(|i| matches!(i.body, ItemBody::UserMessage { .. })),
        "{:#?}",
        after.items
    );
}

#[test]
fn given_a_turn_since_the_undo_should_void_the_stash() {
    let saved = SavedStash {
        session: "ses_turns".into(),
        turn: Some("turn-1".into()),
        items: vec![(Some("msg_1".into()), prompt("p1", "hello"))],
    };
    assert!(stash_holds(&saved, "ses_turns", Some("turn-1")));
    // a later turn, another session, or nothing kept
    assert!(!stash_holds(&saved, "ses_turns", Some("turn-2")));
    assert!(!stash_holds(&saved, "ses_other", Some("turn-1")));
    let empty = SavedStash {
        items: vec![],
        ..saved
    };
    assert!(!stash_holds(&empty, "ses_turns", Some("turn-1")));
}

#[tokio::test]
async fn given_missed_updates_should_drop_a_stash_a_later_turn_made_permanent() {
    // given: a stash saved before the chat's latest turn (its start missed)
    let world = world().await;
    world.send("hello").await;
    world.until(|s| s.session.title.is_some()).await;
    let chat = world.engine.chat(&world.agent_id).await.unwrap();
    let stale = serde_json::to_value(SavedStash {
        session: "ses_turns".into(),
        turn: Some("turn-before".into()),
        items: vec![(Some("msg_1".into()), prompt("p0", "earlier"))],
    })
    .unwrap();
    chat.apply_host_change(Vec::new(), STASH_KEY, Some(stale))
        .await;

    // when: the follower resyncs after lagging
    drop_void_stash(&chat).await;

    // then
    assert_eq!(chat.host_state(STASH_KEY).await, None);
    let redo = world.act(ConversationAction::Redo).await;
    assert_eq!(code(&redo), "INVALID_STATE", "{redo:?}");
}

#[tokio::test]
async fn given_a_sign_in_left_open_should_not_keep_a_closed_chat_alive() {
    // given: a sign-in the server never finishes
    let world = world().await;
    world.send("hello").await;
    world.until(|s| s.session.title.is_some()).await;
    let started = world
        .act(ConversationAction::McpAuthenticate {
            server: "docs".into(),
        })
        .await;
    assert!(
        matches!(
            started,
            Response::ConversationActionResult {
                result: ActionResult::AuthUrl { .. },
                ..
            }
        ),
        "{started:?}"
    );
    let chat = Arc::downgrade(&world.engine.chat(&world.agent_id).await.unwrap());

    // when: the chat is closed
    world
        .engine
        .handle_request(Ipc::Kill {
            project_root: world.project.clone(),
            target: pu_core::protocol::KillTarget::Agent(world.agent_id.clone()),
            exclude: vec![],
        })
        .await;

    // then: nothing holds it, the sign-in's follower included
    for _ in 0..100 {
        if chat.upgrade().is_none() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!(
        "the closed chat is still held ({} strong)",
        chat.strong_count()
    );
}

#[tokio::test]
async fn given_a_chat_reopened_within_the_release_grace_should_be_followed_and_hold_the_sidecar() {
    // given: a running sidecar that takes 2 s to exit once released
    let tmp = tempfile::TempDir::new().unwrap();
    let (_, _, responder) = server();
    let stub = stub(responder).await;
    let mut launch = fake_launch(tmp.path(), stub.port, "127.0.0.1");
    launch.args[1] = launch.args[1].replace("exec cat > /dev/null", "cat > /dev/null; sleep 2");
    let route = OpencodeRoute::with_launch(launch.clone());
    route.sidecars().get(tmp.path(), &launch).await.unwrap();
    let dir = tmp.path().to_string_lossy().into_owned();
    let open = || {
        let session = ChatSession::new(
            "ag-reopen",
            "/project",
            crate::chat::fake_launch(tmp.path(), "sleep 30"),
            None,
            None,
            Arc::new(|| {}),
        );
        let context = ActionContext {
            agent_id: "ag-reopen".into(),
            agent_type: "opencode".into(),
            project_root: "/project".into(),
            cwd: dir.clone(),
            native_session_id: None,
            session: Arc::clone(&session),
        };
        (session, context)
    };

    // when: the chat closes, and opens again while its release runs
    let (first, context) = open();
    route.attach(context);
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(first);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (second, context) = open();
    route.attach(context);
    tokio::time::sleep(Duration::from_millis(3000)).await;

    // then: the reopened chat is followed and holds the worktree's slot
    let rows = route.health("/project").await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].agent_id, "ag-reopen");
    let slots = route.sidecars().health().await;
    let canonical = canonical_dir(tmp.path()).to_string_lossy().into_owned();
    let slot = slots
        .iter()
        .find(|s| s.directory == canonical)
        .expect("a slot");
    assert_eq!(slot.users, 1, "{slots:?}");
    drop(second);
}

/// A stored chat being viewed runs nothing the project chose. OpenCode's
/// server then starts with the chat itself.
#[tokio::test]
async fn given_a_stored_chat_should_start_the_server_only_if_the_project_did_not_choose_the_program()
 {
    for project_program in [false, true] {
        // given: a stored chat that has a session
        let tmp = tempfile::TempDir::new().unwrap();
        let (_, _, responder) = server();
        let stub = stub(responder).await;
        let route = OpencodeRoute::with_launch(fake_launch(tmp.path(), stub.port, "127.0.0.1"));
        let mut launch = crate::chat::fake_launch(tmp.path(), crate::chat::FAKE_ACP_TURNS);
        launch.project_program = project_program;
        launch.origin = Some(SessionOrigin::Open {
            session_id: "ses_turns".into(),
        });
        let session =
            ChatSession::new("ag-viewed", "/project", launch, None, None, Arc::new(|| {}));
        assert!(session.native_session_id().await.is_some());

        // when: it is opened to be read
        route.attach(ActionContext {
            agent_id: "ag-viewed".into(),
            agent_type: "opencode".into(),
            project_root: "/project".into(),
            cwd: tmp.path().to_string_lossy().into_owned(),
            native_session_id: session.native_session_id().await,
            session: Arc::clone(&session),
        });

        // then
        let ran = tmp.path().join("args");
        let starts = async || {
            for _ in 0..200 {
                if ran.exists() {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            false
        };
        if project_program {
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert!(!ran.exists(), "viewing the chat ran the project's program");
            session.send("hello").await.unwrap();
        }
        assert!(starts().await, "project_program: {project_program}");
        session.stop().await;
        route.sidecars().shutdown_all().await;
    }
}
