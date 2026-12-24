//! Agents nobody named, against a stand-in ACP agent that titles its session
//! when a message says `titled`.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use pu_core::conversation::{NativeSession, SessionOrigin};
use pu_core::protocol::{Request, Response};
use pu_core::types::{AgentEntry, LaunchedBy, Naming};
use serde_json::json;

use super::Engine;
use super::chat_actions::{ActionContext, ActionFuture, ActionRoute};

const TITLING: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*)
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"protocolVersion\":1,\"agentCapabilities\":{\"loadSession\":true}}}" ;;
    *'"session/new"'*|*'"session/load"'*)
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"sessionId\":\"ses_titles\"}}" ;;
    *'"session/prompt"'*)
      case "$line" in *titled*)
        echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_titles","update":{"sessionUpdate":"session_info_update","title":"\"Login redirect loop.\""}}}' ;;
      esac
      echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_titles","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"ok"}}}}'
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}}" ;;
  esac
done
"#;

struct Fixture {
    engine: Engine,
    root: String,
    _tmp: tempfile::TempDir,
}

impl Fixture {
    async fn new() -> Self {
        let tmp = tempfile::TempDir::new().unwrap();
        let project = tmp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let root = project.to_string_lossy().to_string();
        let engine = Engine::new();
        engine
            .handle_request(Request::Init {
                project_root: root.clone(),
            })
            .await;
        let script = tmp.path().join("agent.sh");
        std::fs::write(&script, TITLING).unwrap();
        std::fs::write(
            project.join(".pu/config.yaml"),
            format!(
                "agents:\n  fake:\n    name: fake\n    command: sh {}\n    driver: acp\n    mode: chat\n",
                script.display()
            ),
        )
        .unwrap();
        Self {
            engine,
            root,
            _tmp: tmp,
        }
    }

    async fn ask(&self, request: serde_json::Value) -> Response {
        let request = serde_json::from_value(request).unwrap();
        self.engine.handle_request(request).await
    }

    async fn spawn(&self, more: serde_json::Value) -> String {
        let mut request = json!({
            "type": "spawn", "project_root": self.root, "prompt": "", "agent": "fake", "root": true,
        });
        request
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        match self.ask(request).await {
            Response::SpawnResult { agent_id, .. } => agent_id,
            other => panic!("expected SpawnResult, got {other:?}"),
        }
    }

    async fn send(&self, agent_id: &str, text: &str) {
        let sent = self
            .ask(json!({"type": "conversation_send", "agent_id": agent_id, "text": text}))
            .await;
        assert!(!matches!(sent, Response::Error { .. }), "{sent:?}");
    }

    async fn rename(&self, agent_id: &str, name: &str) {
        let renamed = self
            .ask(json!({
                "type": "rename", "project_root": self.root, "agent_id": agent_id, "name": name,
            }))
            .await;
        assert!(matches!(renamed, Response::RenameResult { .. }));
    }

    fn entry(&self, agent_id: &str) -> AgentEntry {
        let mut manifest = pu_core::manifest::read_manifest(Path::new(&self.root)).unwrap();
        manifest.find_agent_mut(agent_id).unwrap().clone()
    }

    fn named(&self, agent_id: &str) -> (String, Option<Naming>) {
        let entry = self.entry(agent_id);
        (entry.name, entry.naming)
    }

    async fn becomes(&self, agent_id: &str, name: &str, naming: Option<Naming>) {
        let wanted = (name.to_owned(), naming);
        for _ in 0..500 {
            if self.named(agent_id) == wanted {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(self.named(agent_id), wanted);
    }

    /// Until every turn is over and what it said was applied.
    async fn settle(&self, agent_id: &str) {
        let chat = self.engine.chat(agent_id).await.unwrap();
        for _ in 0..500 {
            let snapshot = chat.snapshot().await;
            if !snapshot.is_running() && snapshot.queued.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn given_a_spawn_with_no_name_should_record_a_pending_placeholder() {
    let f = Fixture::new().await;

    let unnamed = f.spawn(json!({})).await;
    let blank = f.spawn(json!({"name": " "})).await;
    let chosen = f.spawn(json!({"name": "Mine"})).await;

    assert_eq!(
        f.named(&unnamed),
        ("New Fake".into(), Some(Naming::Pending))
    );
    assert_eq!(f.named(&blank), ("New Fake".into(), Some(Naming::Pending)));
    assert_eq!(f.named(&chosen), ("Mine".into(), None));
}

#[tokio::test]
async fn given_terminals_should_number_them_and_name_a_command_after_its_program() {
    let f = Fixture::new().await;

    let first = f.spawn(json!({"agent": "terminal"})).await;
    let second = f.spawn(json!({"agent": "terminal"})).await;
    let command = f
        .spawn(json!({"agent": "terminal", "command": "/bin/sleep 30"}))
        .await;

    assert_eq!(f.named(&first), ("Terminal".into(), None));
    assert_eq!(f.named(&second), ("Terminal 2".into(), None));
    assert_eq!(f.named(&command), ("sleep".into(), None));
    f.engine
        .handle_request(Request::Kill {
            project_root: f.root.clone(),
            target: pu_core::protocol::KillTarget::All,
            exclude: vec![],
        })
        .await;
}

#[tokio::test]
async fn given_a_first_message_by_any_path_should_name_the_agent_from_it() {
    let f = Fixture::new().await;
    let draft = Some(Naming::Draft);

    // A prompt given at spawn
    let spawned = f.spawn(json!({"prompt": "Fix the login"})).await;
    f.becomes(&spawned, "Fix the login", draft).await;

    // A plain send: a greeting names nothing, the next message does
    let sent = f.spawn(json!({})).await;
    f.send(&sent, "hey").await;
    f.settle(&sent).await;
    assert_eq!(f.named(&sent), ("New Fake".into(), Some(Naming::Pending)));
    f.send(&sent, "Fix the logout").await;
    f.becomes(&sent, "Fix the logout", draft).await;
    f.send(&sent, "And the header").await;
    f.settle(&sent).await;
    assert_eq!(f.named(&sent), ("Fix the logout".into(), draft));

    // A tracked submission from another agent, whose identity is not text
    let submitted = f.spawn(json!({})).await;
    let receipt = f
        .ask(json!({
            "type": "conversation_submit", "agent_id": submitted, "request_id": "one",
            "text": "Fix the footer", "sender_agent_id": sent,
        }))
        .await;
    assert!(
        matches!(receipt, Response::ConversationReceipt { .. }),
        "{receipt:?}"
    );
    f.becomes(&submitted, "Fix the footer", draft).await;
}

#[tokio::test]
async fn given_a_session_title_should_take_it_once() {
    let f = Fixture::new().await;
    let id = f.spawn(json!({"prompt": "This one is titled"})).await;
    f.becomes(&id, "Login redirect loop", None).await;

    // Its note says the new name too
    let note = Path::new(&f.root).join(format!(".pu/agent-context/{id}.md"));
    for _ in 0..200 {
        if std::fs::read_to_string(&note).is_ok_and(|note| note.contains("Login redirect loop")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        std::fs::read_to_string(&note)
            .unwrap()
            .contains("Login redirect loop")
    );

    f.rename(&id, "Mine").await;
    f.send(&id, "titled again").await;
    f.settle(&id).await;
    assert_eq!(f.named(&id), ("Mine".into(), None));
}

#[tokio::test]
async fn given_a_chosen_name_should_never_replace_it() {
    let f = Fixture::new().await;

    // Chosen at spawn
    let chosen = f.spawn(json!({"name": "Mine", "prompt": "titled"})).await;
    f.settle(&chosen).await;
    assert_eq!(f.named(&chosen), ("Mine".into(), None));

    // Renamed while its title was still on the way
    let raced = f.spawn(json!({"prompt": "Fix the login"})).await;
    f.becomes(&raced, "Fix the login", Some(Naming::Draft))
        .await;
    f.rename(&raced, "Fix the login").await;
    f.send(&raced, "titled").await;
    f.settle(&raced).await;
    assert_eq!(f.named(&raced), ("Fix the login".into(), None));
}

#[tokio::test]
async fn given_a_restart_between_draft_and_title_should_keep_the_draft_then_take_the_title() {
    let f = Fixture::new().await;
    let draft = Some(Naming::Draft);
    let id = f.spawn(json!({"prompt": "Fix the login"})).await;
    f.becomes(&id, "Fix the login", draft).await;
    f.settle(&id).await;
    f.engine.stop_all_chats(Duration::from_secs(5)).await;

    // when
    let next = Engine::new();
    next.handle_request(Request::Init {
        project_root: f.root.clone(),
    })
    .await;
    let chat = next.chat(&id).await.unwrap();
    assert_eq!(f.named(&id), ("Fix the login".into(), draft));

    // then
    chat.send("titled").await.unwrap();
    f.becomes(&id, "Login redirect loop", None).await;
    next.stop_all_chats(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn given_a_saved_title_never_applied_should_apply_it_when_the_chat_loads() {
    let f = Fixture::new().await;
    let id = f.spawn(json!({"prompt": "titled"})).await;
    f.becomes(&id, "Login redirect loop", None).await;
    f.settle(&id).await;
    f.engine.stop_all_chats(Duration::from_secs(5)).await;
    pu_core::manifest::update_manifest(Path::new(&f.root), |mut manifest| {
        let agent = manifest.find_agent_mut(&id).unwrap();
        agent.name = "Fix the login".into();
        agent.naming = Some(Naming::Draft);
        manifest
    })
    .unwrap();

    let next = Engine::new();
    next.handle_request(Request::Init {
        project_root: f.root.clone(),
    })
    .await;
    next.chat(&id).await.unwrap();

    f.becomes(&id, "Login redirect loop", None).await;
}

struct Past;

impl ActionRoute for Past {
    fn handles(&self, action: &pu_core::conversation::ConversationAction) -> bool {
        *action == pu_core::conversation::ConversationAction::ListSessions
    }
    fn run(
        &self,
        context: ActionContext,
        _: pu_core::conversation::ConversationAction,
    ) -> ActionFuture {
        Box::pin(async move {
            Ok(pu_core::conversation::ActionResult::Sessions {
                sessions: vec![NativeSession {
                    id: "ses_past".into(),
                    cwd: context.cwd,
                    label: "Header spacing".into(),
                    updated_at_ms: None,
                    created_at_ms: None,
                }],
            }
            .into())
        })
    }
}

#[tokio::test]
async fn given_a_fork_or_an_opened_session_should_name_it_after_where_it_came_from() {
    let f = Fixture::new().await;
    f.engine.register_action_route("fake", Arc::new(Past));
    let named = f.spawn(json!({"name": "Mine"})).await;
    let unnamed = f.spawn(json!({})).await;
    let sibling = async |parent: &str, origin| {
        let id = f
            .engine
            .spawn_sibling(parent, origin, LaunchedBy::Local)
            .await
            .unwrap();
        f.named(&id)
    };
    let fork = || SessionOrigin::Fork {
        session_id: "ses_titles".into(),
        native_at: None,
    };
    let open = |id: &str| SessionOrigin::Open {
        session_id: id.into(),
    };
    let pending = Some(Naming::Pending);

    assert_eq!(sibling(&named, fork()).await, ("Mine (fork)".into(), None));
    assert_eq!(
        sibling(&unnamed, fork()).await,
        ("New Fake (fork)".into(), pending)
    );
    assert_eq!(
        sibling(&named, open("ses_past")).await,
        ("Header spacing".into(), None)
    );
    assert_eq!(
        sibling(&named, open("ses_unlisted")).await,
        ("New Fake".into(), pending)
    );
}

#[tokio::test]
async fn given_point_guard_names_should_replace_them_once_where_a_title_was_saved() {
    let f = Fixture::new().await;
    let titled = f
        .spawn(json!({"name": "Penny Iverson", "prompt": "titled"}))
        .await;
    let untitled = f.spawn(json!({"name": "Magic Johnson"})).await;
    let other = f
        .spawn(json!({"name": "Penny Lane", "prompt": "titled"}))
        .await;
    f.settle(&titled).await;
    f.settle(&other).await;
    f.engine.stop_all_chats(Duration::from_secs(5)).await;
    let marker = Path::new(&f.root).join("marker");

    // when
    f.engine.replace_point_guard_names(marker.clone()).await;

    // then
    assert_eq!(f.named(&titled), ("Login redirect loop".into(), None));
    assert_eq!(f.named(&untitled), ("Magic Johnson".into(), None));
    assert_eq!(f.named(&other), ("Penny Lane".into(), None));

    // and: a person who picks such a name later keeps it
    f.rename(&titled, "Chris Paul").await;
    f.engine.replace_point_guard_names(marker).await;
    assert_eq!(f.named(&titled), ("Chris Paul".into(), None));
}
