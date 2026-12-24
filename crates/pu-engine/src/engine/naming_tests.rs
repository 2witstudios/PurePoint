//! Agents nobody named, against a stand-in ACP agent that titles its session
//! when a message says `titled`, and fails any title session.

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
    *'"session/prompt"'*'<message>'*)
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"error\":{\"code\":-32603,\"message\":\"no titles\"}}" ;;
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
    engine: Arc<Engine>,
    root: String,
    _tmp: tempfile::TempDir,
}

impl Fixture {
    async fn new() -> Self {
        let tmp = tempfile::TempDir::new().unwrap();
        // As a shell in it says: a transcript is found by its folder.
        let project = tmp.path().canonicalize().unwrap().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let root = project.to_string_lossy().to_string();
        let engine = Arc::new(Engine::new());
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
        // Every test here shares the title sessions that may run at once, and
        // one test keeps its own for as long as a title may take.
        for _ in 0..4_500 {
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
    let note = Path::new(&f.root).join(format!(".pu/agent-context/{second}.md"));
    assert!(
        std::fs::read_to_string(note)
            .unwrap()
            .contains("Terminal 2")
    );
    f.rename(&second, "Logs").await;
    let sessions = f.engine.sessions.lock().await;
    assert_eq!(sessions[&second].name, "Logs");
    drop(sessions);
    f.rename(&second, "Terminal 2").await;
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
    let note = Path::new(&f.root).join(format!(".pu/agent-context/{titled}.md"));
    assert!(
        std::fs::read_to_string(note)
            .unwrap()
            .contains("Login redirect loop")
    );
    assert_eq!(f.named(&untitled), ("Magic Johnson".into(), None));
    assert_eq!(f.named(&other), ("Penny Lane".into(), None));

    // and: a person who picks such a name later keeps it
    f.rename(&titled, "Chris Paul").await;
    f.engine.replace_point_guard_names(marker).await;
    assert_eq!(f.named(&titled), ("Chris Paul".into(), None));
}

/// A stand-in for any known ACP agent. It has every mode an agent may be
/// asked for, and titles a conversation only in a title session.
const KNOWN_ACP: &str = r#"#!/bin/sh
if [ "$1" = --version ]; then echo 99.0.0; exit 0; fi
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*)
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"protocolVersion\":1,\"agentCapabilities\":{\"loadSession\":true}}}" ;;
    *'"session/new"'*)
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"sessionId\":\"ses_known\",\"modes\":{\"currentModeId\":\"other\",\"availableModes\":[{\"id\":\"other\",\"name\":\"Other\"},{\"id\":\"default\",\"name\":\"Default\"},{\"id\":\"approve\",\"name\":\"Approve\"},{\"id\":\"ask\",\"name\":\"Ask\"}]}}}" ;;
    *'"session/prompt"'*)
      case "$line" in *'<message>'*) text='Login redirect loop' ;; *) text=ok ;; esac
      echo "{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"ses_known\",\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"$text\"}}}}"
      echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"stopReason\":\"end_turn\"}}" ;;
    *) [ -z "$id" ] || echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{}}" ;;
  esac
done
"#;

const KNOWN_CODEX: &str = r#"#!/bin/sh
if [ "$1" = --version ]; then echo codex-cli 99.0.0; exit 0; fi
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"thread/start"'*)
      printf '{"id":%s,"result":{"thread":{"id":"thread"},"model":"fixture"}}\n' "$id" ;;
    *'"turn/start"'*)
      case "$line" in *'<message>'*) text='Login redirect loop' ;; *) text=ok ;; esac
      printf '{"id":%s,"result":{"turn":{"id":"turn-1"}}}\n' "$id"
      printf '{"method":"turn/started","params":{"threadId":"thread","turn":{"id":"turn-1"}}}\n'
      printf '{"method":"item/completed","params":{"threadId":"thread","turnId":"turn-1","item":{"type":"agentMessage","id":"reply","text":"%s"}}}\n' "$text"
      printf '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"turn-1","status":"completed"}}}\n' ;;
    *) [ -z "$id" ] || printf '{"id":%s,"result":{}}\n' "$id" ;;
  esac
done
"#;

/// Kimi, Copilot and Vibe call a session by its first message until it has a
/// title, or for good.
#[tokio::test]
async fn given_a_session_called_by_its_message_should_still_take_a_title() {
    use std::os::unix::fs::PermissionsExt;

    let echo = r#"echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_known","update":{"sessionUpdate":"session_info_update","title":"Fix the login"}}}'; text=ok"#;
    let script = KNOWN_ACP.replace("*) text=ok ;;", &format!("*) {echo} ;;"));
    assert!(script.contains(echo));
    for agent in ["kimi", "copilot"] {
        let f = Fixture::new().await;
        let program = f._tmp.path().join(agent);
        std::fs::write(&program, &script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(
            Path::new(&f.root).join(".pu/config.yaml"),
            format!(
                "agents:\n  {agent}:\n    name: {agent}\n    command: {}\n    mode: chat\n",
                program.display()
            ),
        )
        .unwrap();

        let id = f
            .spawn(json!({"agent": agent, "prompt": "Fix the login"}))
            .await;

        f.becomes(&id, "Login redirect loop", None).await;
        f.engine.stop_all_chats(Duration::from_secs(5)).await;
    }
}

/// Vibe's own title comes after the message it first calls the session by.
#[tokio::test]
async fn given_an_echoed_title_then_a_real_one_should_take_the_real_one() {
    let f = Fixture::new().await;
    let real = r#"echo '{"jsonrpc":"2.0","method":"session/update""#;
    let echo = r#"echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses_titles","update":{"sessionUpdate":"session_info_update","title":"This one is titled"}}}'"#;
    let script = TITLING.replacen(real, &format!("{echo}\n        {real}"), 1);
    assert!(script.contains(echo));
    std::fs::write(f._tmp.path().join("agent.sh"), script).unwrap();

    let id = f.spawn(json!({"prompt": "This one is titled"})).await;

    f.becomes(&id, "Login redirect loop", None).await;
    f.engine.stop_all_chats(Duration::from_secs(5)).await;
}

/// Claude is asked for one title, and may answer with how the message opens.
/// No better one follows, so it is the name.
#[tokio::test]
async fn given_claude_titles_a_chat_by_how_its_message_opens_should_take_it() {
    let f = Fixture::new().await;
    let script = r#"
case "$*" in *--help*) echo stream-json; exit ;; esac
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"generate_session_title"'*) reply='{"title":"Fix the login page"}' ;;
    *'"control_request"'*) reply='{}' ;;
    *'"type":"user"'*)
      echo '{"type":"system","subtype":"init","session_id":"ses_claude"}'
      echo '{"type":"result","subtype":"success","is_error":false,"result":"ok","session_id":"ses_claude"}'
      continue ;;
    *) continue ;;
  esac
  echo "{\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"$id\",\"response\":$reply}}"
done
"#;
    let agent = f._tmp.path().join("agent.sh");
    std::fs::write(&agent, script).unwrap();
    std::fs::write(
        Path::new(&f.root).join(".pu/config.yaml"),
        format!(
            "agents:\n  fake:\n    name: fake\n    command: sh {}\n    driver: claude\n    mode: chat\n",
            agent.display()
        ),
    )
    .unwrap();

    let message = "Fix the login page and also check why the logout hangs";
    let id = f.spawn(json!({"prompt": message})).await;
    f.settle(&id).await;
    let chat = f.engine.chat(&id).await.unwrap();
    for _ in 0..500 {
        if chat.snapshot().await.session.title.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        chat.snapshot().await.session.title.as_deref(),
        Some("Fix the login page")
    );
    tokio::time::sleep(Duration::from_millis(300)).await;

    assert_eq!(f.named(&id), ("Fix the login page".into(), None));
    f.engine.stop_all_chats(Duration::from_secs(5)).await;
}

/// An agent that asks for a sign-in, and notes each folder it is started in.
fn signed_out(log: &Path) -> String {
    format!(
        r#"pwd >> "{}"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*) echo "{{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{{\"protocolVersion\":1,\"agentCapabilities\":{{\"loadSession\":true}}}}}}" ;;
    *) echo "{{\"jsonrpc\":\"2.0\",\"id\":$id,\"error\":{{\"code\":-32000,\"message\":\"Authentication required\"}}}}" ;;
  esac
done
"#,
        log.display()
    )
}

/// Signing in may open a browser. The chat says why; a hidden session cannot.
#[tokio::test]
async fn given_a_signed_out_agent_should_start_no_title_session() {
    let f = Fixture::new().await;
    let log = f._tmp.path().join("folders");
    std::fs::write(f._tmp.path().join("agent.sh"), signed_out(&log)).unwrap();

    let id = f.spawn(json!({"prompt": "Fix the login"})).await;
    f.settle(&id).await;
    tokio::time::sleep(Duration::from_secs(1)).await;

    assert_eq!(f.named(&id), ("Fix the login".into(), Some(Naming::Draft)));
    let folders = std::fs::read_to_string(log).unwrap();
    assert!(!folders.is_empty());
    assert!(!folders.contains("pu-title-"), "{folders}");
}

/// The session it had before a restart does not say it can open one now.
#[tokio::test]
async fn given_an_agent_signed_out_since_a_restart_should_start_no_title_session() {
    let f = Fixture::new().await;
    // A greeting asks for no title, so none is under way at the restart.
    let id = f.spawn(json!({"prompt": "hey"})).await;
    f.settle(&id).await;
    f.engine.stop_all_chats(Duration::from_secs(5)).await;
    let log = f._tmp.path().join("folders");
    std::fs::write(f._tmp.path().join("agent.sh"), signed_out(&log)).unwrap();

    let next = Engine::new();
    next.handle_request(Request::Init {
        project_root: f.root.clone(),
    })
    .await;
    let chat = next.chat(&id).await.unwrap();
    assert!(chat.snapshot().await.thread.native_session_id.is_some());
    let _ = chat.send("Fix the login").await;
    tokio::time::sleep(Duration::from_secs(3)).await;

    assert_eq!(f.named(&id), ("Fix the login".into(), Some(Naming::Draft)));
    let folders = std::fs::read_to_string(log).unwrap();
    assert!(!folders.is_empty());
    assert!(!folders.contains("pu-title-"), "{folders}");
    next.stop_all_chats(Duration::from_secs(5)).await;
}

/// It asks before no tool, and lists every session it had. The daemon's own
/// launch of it says less about which agent it is than one the kit adds.
#[tokio::test]
async fn given_opencode_should_title_without_tools_and_forget_the_session() {
    use std::os::unix::fs::PermissionsExt;

    let f = Fixture::new().await;
    let program = f._tmp.path().join("opencode");
    let log = f._tmp.path().join("runs");
    let script = KNOWN_ACP.replacen(
        "while",
        &format!(
            "echo \"$(pwd) $OPENCODE_PERMISSION $*\" >> \"{}\"\nwhile",
            log.display()
        ),
        1,
    );
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        Path::new(&f.root).join(".pu/config.yaml"),
        format!(
            "agents:\n  opencode:\n    name: opencode\n    command: {}\n    mode: chat\n",
            program.display()
        ),
    )
    .unwrap();

    let id = f
        .spawn(json!({"agent": "opencode", "prompt": "Fix the login"}))
        .await;
    f.becomes(&id, "Login redirect loop", None).await;

    let mut titled = Vec::new();
    for _ in 0..500 {
        let runs = std::fs::read_to_string(&log).unwrap();
        titled = runs
            .lines()
            .filter(|run| run.contains("pu-title-"))
            .map(str::to_owned)
            .collect();
        if titled.len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(titled.len(), 2, "{titled:?}");
    assert!(titled[0].contains(r#" {"*":"deny"} acp"#), "{titled:?}");
    assert!(
        titled[1].ends_with("session delete ses_known"),
        "{titled:?}"
    );
    f.engine.stop_all_chats(Duration::from_secs(5)).await;
}

/// Copilot keeps its sessions in the person's GitHub account unless told not
/// to. A chat's sessions are theirs to keep there. One too old for the flag
/// gives no title.
#[tokio::test]
async fn given_copilot_should_keep_only_its_title_session_out_of_the_account() {
    use std::os::unix::fs::PermissionsExt;

    let too_old = r#"case "$*" in *--sync-session*) exit 1 ;; esac"#;
    for (refusal, wanted) in [
        ("", ("Login redirect loop".to_owned(), None)),
        (too_old, ("Fix the login".to_owned(), Some(Naming::Draft))),
    ] {
        let f = Fixture::new().await;
        let program = f._tmp.path().join("copilot");
        let log = f._tmp.path().join("runs");
        let script = KNOWN_ACP.replacen(
            "while",
            &format!(
                "echo \"$(pwd) $*\" >> \"{}\"\n{refusal}\nwhile",
                log.display()
            ),
            1,
        );
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(
            Path::new(&f.root).join(".pu/config.yaml"),
            format!(
                "agents:\n  copilot:\n    name: copilot\n    command: {}\n    mode: chat\n",
                program.display()
            ),
        )
        .unwrap();

        let id = f
            .spawn(json!({"agent": "copilot", "prompt": "Fix the login"}))
            .await;
        f.settle(&id).await;
        let mut runs = String::new();
        for _ in 0..4_500 {
            runs = std::fs::read_to_string(&log).unwrap();
            if runs.contains("pu-title-") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // Long enough for a second try.
        tokio::time::sleep(Duration::from_secs(1)).await;
        f.becomes(&id, &wanted.0, wanted.1).await;

        runs = std::fs::read_to_string(&log).unwrap_or(runs);
        let (titles, chats): (Vec<_>, Vec<_>) =
            runs.lines().partition(|run| run.contains("pu-title-"));
        assert_eq!(titles.len(), 1, "{runs}");
        assert!(titles[0].contains("--acp"), "{runs}");
        assert!(titles[0].ends_with(" --sync-session=off"), "{runs}");
        assert!(!chats.is_empty(), "{runs}");
        assert!(
            chats.iter().all(|run| !run.contains("--sync-session")),
            "{runs}"
        );
        f.engine.stop_all_chats(Duration::from_secs(5)).await;
    }
}

/// Every agent the kit knows, so that one added there cannot be left out: a
/// new driver does not compile here, and a new agent has to pass.
#[tokio::test]
async fn given_any_known_agent_should_title_its_chat_through_that_agent() {
    use pu_core::conversation::{AGENTS, DriverKind};
    use std::os::unix::fs::PermissionsExt;

    let f = Fixture::new().await;
    let bin = Path::new(&f.root).join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let mut config = String::from("agents:\n");
    let mut asked = Vec::new();
    for agent in AGENTS {
        let script = match agent.driver {
            // It titles its own session: `given_a_session_title_...`.
            DriverKind::Claude => continue,
            DriverKind::Codex => KNOWN_CODEX.to_owned(),
            DriverKind::Pi => crate::chat::FAKE_PI.replace("hi there", "Login redirect loop"),
            DriverKind::Acp => KNOWN_ACP.to_owned(),
        };
        // Its own program's name, or it is not run as the agent it is.
        let program = bin.join(agent.programs[0]);
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        config += &format!(
            "  {id}:\n    name: {id}\n    command: {}\n    mode: chat\n",
            program.display(),
            id = agent.id
        );
        asked.push(agent.id);
    }
    std::fs::write(Path::new(&f.root).join(".pu/config.yaml"), config).unwrap();

    let mut chats = Vec::new();
    for agent in asked {
        let id = f
            .spawn(json!({"agent": agent, "prompt": "Fix the login"}))
            .await;
        chats.push((agent, id));
    }

    let wanted = ("Login redirect loop".to_owned(), None);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
    let mut left = Vec::new();
    while tokio::time::Instant::now() < deadline {
        left = chats
            .iter()
            .filter(|(_, id)| f.named(id) != wanted)
            .map(|(agent, id)| (*agent, f.named(id)))
            .collect();
        if left.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(left.is_empty(), "not titled: {left:?}");
    f.engine.stop_all_chats(Duration::from_secs(5)).await;
}

/// Qoder and Antigravity open one when nobody is signed in, and a terminal
/// does not say whether anybody is.
#[tokio::test]
async fn given_a_terminal_agent_that_may_open_a_browser_should_keep_its_opening_words() {
    use std::os::unix::fs::PermissionsExt;

    let f = Fixture::new().await;
    let log = f._tmp.path().join("folders");
    let script = KNOWN_ACP.replacen("while", &format!("pwd >> \"{}\"\nwhile", log.display()), 1);
    let mut config = String::from("agents:\n");
    // The last is Qoder under a name of the person's own.
    let agents = [
        ("qoder", "qodercli"),
        ("antigravity", "agy"),
        ("mine", "qodercli"),
    ];
    for (agent, program) in agents {
        let folder = f._tmp.path().join(agent);
        std::fs::create_dir(&folder).unwrap();
        let program = folder.join(program);
        std::fs::write(&program, &script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        config += &format!(
            "  {agent}:\n    name: {agent}\n    command: {}\n    driver: acp\n",
            program.display()
        );
    }
    std::fs::write(Path::new(&f.root).join(".pu/config.yaml"), config).unwrap();
    let mut ids = Vec::new();
    for (agent, _) in agents {
        let spawn = json!({"agent": agent, "mode": "terminal", "prompt": "Fix the login"});
        ids.push(f.spawn(spawn).await);
    }

    let mut reads = super::terminal_names::Reads::default();
    f.engine.name_terminals(&f.root, &mut reads).await;
    tokio::time::sleep(Duration::from_secs(3)).await;

    for id in &ids {
        let named = f.named(id);
        assert_eq!(named, ("Fix the login".into(), Some(Naming::Draft)));
    }
    let folders = std::fs::read_to_string(&log).unwrap();
    assert!(!folders.contains("pu-title-"), "{folders}");
    f.engine
        .handle_request(Request::Kill {
            project_root: f.root.clone(),
            target: pu_core::protocol::KillTarget::All,
            exclude: vec![],
        })
        .await;
}

#[tokio::test]
async fn given_an_agent_in_a_terminal_should_name_it_from_its_prompt_then_title_it() {
    let f = Fixture::new().await;
    let script = f._tmp.path().join("agent.sh");
    std::fs::write(&script, KNOWN_ACP).unwrap();
    let id = f
        .spawn(json!({"mode": "terminal", "prompt": "Fix the login", "plan_mode": true}))
        .await;
    let silent = f.spawn(json!({"mode": "terminal"})).await;
    let chosen = f
        .spawn(json!({"mode": "terminal", "prompt": "Fix the login", "name": "Mine"}))
        .await;
    let pending = Some(Naming::Pending);
    assert_eq!(f.named(&id), ("New Fake".into(), pending));

    let mut reads = super::terminal_names::Reads::default();
    f.engine.name_terminals(&f.root, &mut reads).await;

    assert_eq!(f.entry(&id).name, "Fix the login");
    f.becomes(&id, "Login redirect loop", None).await;
    assert_eq!(f.named(&silent), ("New Fake".into(), pending));
    assert_eq!(f.named(&chosen), ("Mine".into(), None));
    f.engine
        .handle_request(Request::Kill {
            project_root: f.root.clone(),
            target: pu_core::protocol::KillTarget::All,
            exclude: vec![],
        })
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_an_agent_started_in_a_terminal_without_a_prompt_should_name_it_from_its_transcript()
{
    let f = Fixture::new().await;
    let home = f._tmp.path().canonicalize().unwrap();
    f.engine
        .login_env
        .set(vec![
            ("HOME".into(), home.to_string_lossy().into_owned()),
            ("PATH".into(), "/usr/bin:/bin:/usr/sbin:/sbin".into()),
        ])
        .unwrap();
    // Asked for a title, it answers as Codex does; in a terminal, it keeps
    // the transcript that names it.
    let script = home.join("worker.sh");
    std::fs::write(
        &script,
        r#"case "$*" in *app-server*) exec sh "$HOME/codex.sh" ;; esac
mkdir -p "$HOME/.codex/sessions"
source="$HOME/.codex/sessions/rollout-$PU_AGENT_ID.jsonl"
printf '{"type":"session_meta","payload":{"id":"%s","source":"cli","cwd":"%s"}}\n' "$PU_AGENT_ID" "$PWD" > "$source"
for text in hey 'Fix the logout'; do
  printf '{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"%s"}]}}\n' "$text" >> "$source"
done
exec 3< "$source"
sleep 30
"#,
    )
    .unwrap();
    std::fs::write(home.join("codex.sh"), KNOWN_CODEX).unwrap();
    std::fs::write(
        Path::new(&f.root).join(".pu/config.yaml"),
        format!(
            "agents:\n  codex:\n    name: codex\n    command: /bin/sh {}\n    launchArgs: []\n",
            script.display()
        ),
    )
    .unwrap();
    let id = f.spawn(json!({"agent": "codex", "mode": "terminal"})).await;

    for _ in 0..500 {
        // A new one each time, so that no wait is left between reads.
        let mut reads = super::terminal_names::Reads::default();
        f.engine.name_terminals(&f.root, &mut reads).await;
        if f.named(&id).1 != Some(Naming::Pending) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let read = f
        .engine
        .handle_read(&f.root, &id, 200, None, None, None)
        .await;
    assert_ne!(
        f.named(&id).1,
        Some(Naming::Pending),
        "it was never named: {read:?}"
    );
    f.becomes(&id, "Login redirect loop", None).await;
    f.engine.kill_agents(&[id]).await;
}

/// What goes wrong in a title session is its own: the chat shows no sign of
/// it, and none of its use.
#[tokio::test]
async fn given_a_title_session_that_fails_or_answers_should_leave_no_trace_on_the_chat() {
    let f = Fixture::new().await;
    let script = f._tmp.path().join("agent.sh");
    let signed_out = r#"{\"code\":-32000,\"message\":\"Authentication required\"}"#;
    let limit = r#"{\"code\":-32603,\"message\":\"You have hit your usage limit\"}"#;
    let no_titles = r#"{\"code\":-32603,\"message\":\"no titles\"}"#;
    assert!(TITLING.contains(no_titles));
    let titles = KNOWN_ACP.replace(
        r#"{\"stopReason\":\"end_turn\"}"#,
        r#"{\"stopReason\":\"end_turn\",\"usage\":{\"inputTokens\":$([ "$text" = ok ] && echo 1 || echo 777),\"outputTokens\":1,\"totalTokens\":2}}"#,
    );
    for (case, agent) in [
        ("signed out", TITLING.replace(no_titles, signed_out)),
        ("over its limit", TITLING.replace(no_titles, limit)),
        ("titled", titles),
    ] {
        std::fs::write(&script, agent).unwrap();
        let id = f.spawn(json!({"prompt": "Fix the login"})).await;
        if case == "titled" {
            f.becomes(&id, "Login redirect loop", None).await;
        } else {
            f.becomes(&id, "Fix the login", Some(Naming::Draft)).await;
        }
        f.settle(&id).await;
        // Long enough for a title session that fails to have done so.
        tokio::time::sleep(Duration::from_secs(1)).await;

        let chat = f.engine.chat(&id).await.unwrap().snapshot().await;
        let turn = chat.turn.as_ref().unwrap();
        assert_eq!(
            turn.status,
            pu_core::conversation::TurnStatus::Completed,
            "{case}"
        );
        assert_eq!(turn.error, None, "{case}");
        assert_eq!(chat.items.len(), 2, "{case}: {:?}", chat.items);
        let said = serde_json::to_string(&chat).unwrap();
        for trace in [
            "<message>",
            "Authentication",
            "usage limit",
            // The number itself: a random ID may hold these digits.
            ":777",
            "sign in",
        ] {
            assert!(!said.contains(trace), "{case}: {trace} in {said}");
        }
    }
}
