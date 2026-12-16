//! Local Point Guard sessions have their own lookup and store. They never appear
//! in manifests or resolve through ordinary-agent or inventory requests.
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use base64::Engine as _;
use pu_core::conversation::{DriverKind, PermissionMode, UserMessage};
use pu_core::private_fs;
use pu_core::protocol::{Request, Response};
use sha3::{Digest, Sha3_256};

use super::Engine;
use super::chat::{
    chat_error, conversation_page, conversation_updates, ok_or_error, sent_or_error,
};
use crate::chat::{ChatSession, Launch, StoredConversation};

fn error(code: &str, message: impl Into<String>) -> Response {
    Response::Error {
        code: code.into(),
        message: message.into(),
        detail: None,
    }
}

fn read_store(path: &Path) -> io::Result<Option<StoredConversation>> {
    match private_fs::open_private_no_follow(path) {
        Ok(file) => {
            private_fs::check_private_file(&file, path)?;
            serde_json::from_reader(file)
                .map(Some)
                .map_err(io::Error::other)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn valid_session(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || matches!(byte, b'a'..=b'f')
            }
        })
}

fn allowed(request: &Request, session: &str) -> bool {
    match request {
        Request::ConversationGet { agent_id, .. }
        | Request::ConversationPoll { agent_id, .. }
        | Request::ConversationSend { agent_id, .. }
        | Request::ConversationAttachmentRead { agent_id, .. }
        | Request::ConversationSetModel { agent_id, .. }
        | Request::ConversationSetMode { agent_id, .. }
        | Request::ConversationSetEffort { agent_id, .. }
        | Request::ConversationSetSetting { agent_id, .. }
        | Request::ConversationAction { agent_id, .. }
        | Request::ConversationCompact { agent_id }
        | Request::ConversationInterrupt { agent_id }
        | Request::ConversationRespond { agent_id, .. } => agent_id == session,
        Request::AttachFile { upload_id, .. } => upload_id.starts_with(&format!("pg-{session}-")),
        _ => false,
    }
}

#[derive(serde::Deserialize)]
struct OwnerSelection {
    read_authorization_hash: String,
    write_authorization_hash: String,
    backend_scope: String,
    selected: String,
    sessions: Vec<String>,
    cwd: String,
    command: String,
    args: Vec<String>,
}

fn authorization_hash(token: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(Sha3_256::digest(token.as_bytes()))
}

pub(super) fn owner_selection_path(registry: &Path) -> PathBuf {
    registry.with_extension("point-guard.json")
}

fn read_owner_selection(registry: &Path) -> io::Result<OwnerSelection> {
    let path = owner_selection_path(registry);
    let file = private_fs::open_private_no_follow(&path)?;
    private_fs::check_private_file(&file, &path)?;
    serde_json::from_reader(file.take(2 * 1024 * 1024)).map_err(io::Error::other)
}

fn is_read(request: &Request) -> bool {
    matches!(
        request,
        Request::ConversationGet { .. }
            | Request::ConversationPoll { .. }
            | Request::ConversationAttachmentRead { .. }
    )
}

impl Engine {
    pub(super) async fn handle_point_guard(
        &self,
        authorization: &str,
        id: String,
        request: Request,
    ) -> Response {
        let forbidden = || {
            error(
                "FORBIDDEN",
                "Point Guard requires authorization from the local desktop bridge.",
            )
        };
        if authorization.len() != 64 || !authorization.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return forbidden();
        }
        let Some(registry) = self.project_registry_path.clone() else {
            return forbidden();
        };
        let Ok(Ok(owner)) =
            tokio::task::spawn_blocking(move || read_owner_selection(&registry)).await
        else {
            return forbidden();
        };
        // Only the digest is persisted. The bridge keeps the random credential in memory.
        let reading = is_read(&request);
        let expected = if reading {
            &owner.read_authorization_hash
        } else {
            &owner.write_authorization_hash
        };
        if *expected != authorization_hash(authorization) {
            return forbidden();
        }
        if owner.backend_scope.len() != 64
            || !owner
                .backend_scope
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
            || !valid_session(&id)
            || !Path::new(&owner.command).is_absolute()
            || !Path::new(&owner.cwd).is_absolute()
            || !allowed(&request, &id)
            || (id != owner.selected && !(reading && owner.sessions.contains(&id)))
        {
            return error(
                "INVALID_ARGUMENT",
                "Use the selected Point Guard conversation on this computer.",
            );
        }
        if self.chat_shutdown.load(Ordering::Acquire) {
            return error(
                "INVALID_STATE",
                "The local daemon is shutting down. Inspect history before sending again.",
            );
        }
        let launch = Launch {
            disclaim: crate::run_responsibility::local_runs_disclaim(),
            kind: DriverKind::Acp,
            command: owner.command,
            project_program: false,
            args: owner.args,
            cwd: owner.cwd,
            env: Vec::new(),
            env_remove: vec![
                "CLAUDE_CODE_OAUTH_TOKEN".into(),
                "PU_AGENT_ID".into(),
                "PU_PROJECT_ROOT".into(),
                "CLAUDECODE".into(),
            ],
            permission: PermissionMode::default(),
            codex_sandbox: None,
            model: None,
            session_id: None,
            origin: None,
            host_capabilities: Default::default(),
            version: None,
            version_note: None,
            remote_control: None,
            allow_safety_checks: false,
            launch_notes: Vec::new(),
            workspace_context: None,
            // The Point Guard adapter starts no work of its own; reopening
            // it on the next message is cheap.
            idle_stop: Some(crate::chat::IDLE_STOP),
        };
        let session = match self
            .open_point_guard(&owner.backend_scope, &id, launch)
            .await
        {
            Ok(session) => session,
            Err(response) => return response,
        };
        match request {
            Request::ConversationGet {
                limit,
                before_item_id,
                queue_preview,
                ..
            } => conversation_page(&session, limit, before_item_id.as_deref(), queue_preview).await,
            Request::ConversationPoll {
                after_revision,
                limit,
                queue_preview,
                ..
            } => conversation_updates(&session, after_revision, limit, queue_preview).await,
            Request::ConversationSend {
                text,
                attachments,
                mentions,
                expected_session_id,
                ..
            } => {
                let result = session
                    .submit_message_bound(
                        UserMessage {
                            text,
                            attachments,
                            mentions,
                            sender: None,
                        },
                        expected_session_id.as_deref(),
                    )
                    .await;
                sent_or_error(&id, result.map(|ids| ids.turn_id))
            }
            Request::ConversationSetModel { model, .. } => {
                ok_or_error(session.set_model(&model).await)
            }
            Request::ConversationSetMode { mode, .. } => ok_or_error(session.set_mode(&mode).await),
            Request::ConversationInterrupt { .. } => ok_or_error(session.interrupt().await),
            Request::ConversationCompact { .. } => sent_or_error(&id, session.compact().await),
            Request::ConversationRespond {
                request_id,
                decision,
                ..
            } => ok_or_error(session.respond(&request_id, &decision).await),
            Request::ConversationAttachmentRead {
                item_id,
                attachment_index,
                offset,
                ..
            } => {
                match session
                    .read_attachment(&item_id, attachment_index, offset)
                    .await
                {
                    Ok((bytes, done)) => Response::ConversationAttachmentData {
                        data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
                        done,
                    },
                    Err(error) => chat_error(error),
                }
            }
            request @ Request::AttachFile { .. } => {
                if !session.snapshot().await.capabilities.attachments {
                    return error(
                        "NOT_SUPPORTED",
                        "The Point Guard adapter does not support attachments.",
                    );
                }
                self.handle_attach_file(request).await
            }
            _ => unreachable!("Point Guard operations are allowlisted above"),
        }
    }

    async fn open_point_guard(
        &self,
        scope: &str,
        id: &str,
        launch: Launch,
    ) -> Result<Arc<ChatSession>, Response> {
        let mut sessions = self.point_guard_chats.lock().await;
        if self.chat_shutdown.load(Ordering::Acquire) {
            return Err(error("INVALID_STATE", "The local daemon is shutting down."));
        }
        let key = format!("{scope}/{id}");
        if let Some(session) = sessions.get(&key) {
            return Ok(session.clone());
        }
        let Some(directory) = self.project_registry_path.as_deref().and_then(Path::parent) else {
            return Err(error(
                "CONFIG_ERROR",
                "Point Guard requires a local daemon with persistent state.",
            ));
        };
        let directory = directory.join("point-guard-conversations").join(scope);
        let file = format!("{id}.json");
        let (store, stored) = tokio::task::spawn_blocking(move || open_store(directory, file))
            .await
            .map_err(io::Error::other)
            .and_then(|result| result)
            .map_err(|cause| {
                error(
                    "IO_ERROR",
                    format!("Could not open Point Guard history: {cause}"),
                )
            })?;
        let revision = stored.as_ref().map_or(0, |saved| saved.snapshot.revision);
        let window = self
            .chat_epochs
            .as_ref()
            .map(|epochs| epochs.window_after(revision))
            .transpose()
            .map_err(|cause| {
                error(
                    "IO_ERROR",
                    format!("Could not reserve Point Guard revisions: {cause}"),
                )
            })?;
        let session =
            ChatSession::point_guard(id, launch, stored, store, window, self.login_env.clone());
        sessions.insert(key, session.clone());
        Ok(session)
    }
}

fn open_store(
    directory: PathBuf,
    file: String,
) -> io::Result<(PathBuf, Option<StoredConversation>)> {
    private_fs::create_private_dir(&directory)?;
    let path = directory.join(file);
    let stored = read_store(&path)?;
    Ok((path, stored))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use pu_core::conversation::{Decision, ItemBody, Snapshot, TurnStatus};
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    const ADAPTER: &str = r#"#!/bin/sh
if [ -n "${CLAUDE_CODE_OAUTH_TOKEN:-}" ]; then exit 1; fi
touch adapter-started
controls='"models":{"currentModelId":"small","availableModels":[{"modelId":"small"},{"modelId":"large"}]},"modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]}'
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*)
      if [ -f no-resume ]; then
        echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
      else
        echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}'
      fi ;;
    *'"session/new"'*)
      echo new >> calls
      if [ -f settings ]; then
        printf '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"backend-exact",%s}}\n' "$controls"
      else
        echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"backend-exact"}}'
      fi ;;
    *'"session/load"'*)
      case "$line" in
        *'"sessionId":"backend-exact"'*)
          echo load >> calls
          if [ -f hang-load ]; then
            echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"backend-exact","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"stale history"}}}}'
            echo '{"jsonrpc":"2.0","id":1,"result":{}}'
            continue
          fi
          if [ -f fail-load ]; then
            echo '{"jsonrpc":"2.0","id":2,"error":{"code":-32603,"message":"load rejected"}}'
            continue
          fi
          if [ -f settings ]; then
            printf '{"jsonrpc":"2.0","id":2,"result":{%s}}\n' "$controls"
          else
            echo '{"jsonrpc":"2.0","id":2,"result":{}}'
          fi ;;
        *) exit 1 ;;
      esac ;;
    *'"session/set_model"'*|*'"session/set_mode"'*)
      id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id" ;;
    *'"session/prompt"'*)
      echo prompt >> calls
      echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"backend-exact","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"A **rich** response."}}}}'
      echo '{"jsonrpc":"2.0","id":"ignored","method":"session/request_permission","params":{"sessionId":"wrong","toolCall":{"toolCallId":"invalid"},"options":[]}}'
      echo '{"jsonrpc":"2.0","id":"approve","method":"session/request_permission","params":{"sessionId":"backend-exact","toolCall":{"toolCallId":"tool-1","kind":"execute","title":"Show current folder","rawInput":{"command":"pwd"}},"options":[{"kind":"allow_once","name":"Allow once","optionId":"exact/yes"},{"kind":"reject_once","name":"Deny","optionId":"exact/no"}]}}' ;;
    *'"id":"approve"'*'"optionId":"exact/yes"'*)
      echo answer >> calls
      echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}' ;;
  esac
done
"#;

    struct Case {
        root: tempfile::TempDir,
        id: String,
    }

    async fn expire_startup_watchdog() {
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(36)).await;
        tokio::time::resume();
    }

    impl Case {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let command = root.path().join("adapter");
            std::fs::write(&command, ADAPTER).unwrap();
            std::fs::set_permissions(command, std::fs::Permissions::from_mode(0o700)).unwrap();
            Self {
                root,
                id: pu_core::id::session_id(),
            }
        }

        fn authorize(&self) {
            self.select("a", std::slice::from_ref(&self.id));
        }

        fn select(&self, scope: &str, history: &[String]) {
            let path = self.root.path().join("projects.point-guard.json");
            private_fs::write_private_file(
                &path,
                &serde_json::to_vec(&serde_json::json!({
                    "read_authorization_hash": authorization_hash(&"1".repeat(64)),
                    "write_authorization_hash": authorization_hash(&"2".repeat(64)),
                    "backend_scope": scope.repeat(64),
                    "selected": self.id,
                    "sessions": history,
                    "cwd": self.root.path(), "command": self.root.path().join("adapter"),
                    "args": [],
                }))
                .unwrap(),
            )
            .unwrap();
        }

        fn daemon(&self) -> Engine {
            let path = self.root.path().join("projects.json");
            Engine::with_project_registry(path.clone())
                .unwrap()
                .with_chat_revisions(&path)
                .unwrap()
        }

        async fn request(&self, engine: &Engine, request: Request) -> Response {
            engine
                .handle_request(Request::PointGuardConversation {
                    authorization: if is_read(&request) { "1" } else { "2" }.repeat(64),
                    session: self.id.clone(),
                    request: Box::new(request),
                })
                .await
        }

        fn get(&self) -> Request {
            Request::ConversationGet {
                queue_preview: false,
                agent_id: self.id.clone(),
                limit: None,
                before_item_id: None,
            }
        }

        async fn send(&self, engine: &Engine, text: &str) -> Response {
            self.request(
                engine,
                Request::ConversationSend {
                    expected_session_id: None,
                    agent_id: self.id.clone(),
                    text: text.into(),
                    attachments: Vec::new(),
                    mentions: Vec::new(),
                },
            )
            .await
        }

        async fn respond(&self, engine: &Engine, id: &str, option_id: &str) -> Response {
            self.request(
                engine,
                Request::ConversationRespond {
                    agent_id: self.id.clone(),
                    request_id: id.into(),
                    decision: Decision {
                        option_id: Some(option_id.into()),
                        ..Default::default()
                    },
                },
            )
            .await
        }

        async fn seed_session(&self, engine: &Engine) {
            std::fs::write(self.root.path().join("settings"), "").unwrap();
            self.authorize();
            assert!(matches!(
                self.send(engine, "Open the session").await,
                Response::ConversationSent { .. }
            ));
            let pending = self
                .wait(engine, |snapshot| !snapshot.requests.is_empty())
                .await;
            assert!(matches!(
                self.respond(engine, &pending.requests[0].id, "exact/yes")
                    .await,
                Response::Ok
            ));
            self.wait(engine, |snapshot| {
                snapshot
                    .turn
                    .as_ref()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            })
            .await;
        }

        async fn set_model(&self, engine: &Engine) {
            let response = self
                .request(
                    engine,
                    Request::ConversationSetModel {
                        agent_id: self.id.clone(),
                        model: "large".into(),
                    },
                )
                .await;
            assert!(matches!(response, Response::Ok), "{response:?}");
        }

        async fn set_mode(&self, engine: &Engine) {
            let response = self
                .request(
                    engine,
                    Request::ConversationSetMode {
                        agent_id: self.id.clone(),
                        mode: "plan".into(),
                    },
                )
                .await;
            assert!(matches!(response, Response::Ok), "{response:?}");
        }

        async fn chat(&self, engine: &Engine) -> Arc<ChatSession> {
            engine.point_guard_chats.lock().await[&format!("{}/{}", "a".repeat(64), self.id)]
                .clone()
        }

        async fn wait(&self, engine: &Engine, done: impl Fn(&Snapshot) -> bool) -> Snapshot {
            tokio::time::timeout(Duration::from_secs(6), async {
                loop {
                    let Response::Conversation { snapshot } =
                        self.request(engine, self.get()).await
                    else {
                        panic!("expected a Point Guard snapshot");
                    };
                    if done(&snapshot) {
                        break *snapshot;
                    }
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }
            })
            .await
            .expect("Point Guard snapshot did not reach the expected state")
        }
    }

    #[tokio::test]
    async fn given_settings_only_reopens_should_keep_the_loaded_adapter_past_the_watchdog() {
        let case = Case::new();
        let engine = case.daemon();
        case.seed_session(&engine).await;
        let chat = case.chat(&engine).await;
        chat.age_past_idle_deadline().await;
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(61)).await;
        tokio::time::resume();
        tokio::time::timeout(Duration::from_secs(2), async {
            while chat.pid().await.is_some() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the idle supervisor should evict the adapter");
        case.set_model(&engine).await;
        case.wait(&engine, |s| {
            s.session.current_model.as_deref() == Some("large")
        })
        .await;
        let pid = chat.pid().await.unwrap();
        expire_startup_watchdog().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            chat.pid().await,
            Some(pid),
            "a successful settings-only load stays live"
        );
        engine.stop_all_chats(Duration::from_secs(3)).await;
        drop(engine);

        let engine = case.daemon();
        case.set_mode(&engine).await;
        let snapshot = case
            .wait(&engine, |s| {
                s.session.current_mode.as_deref() == Some("plan")
            })
            .await;
        assert_eq!(
            snapshot.thread.native_session_id.as_deref(),
            Some("backend-exact")
        );
        let chat = case.chat(&engine).await;
        let pid = chat.pid().await.unwrap();
        expire_startup_watchdog().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            chat.pid().await,
            Some(pid),
            "a restarted daemon keeps the loaded adapter"
        );
        assert_eq!(
            std::fs::read_to_string(case.root.path().join("calls")).unwrap(),
            "new\nprompt\nanswer\nload\nload\n"
        );
        engine.stop_all_chats(Duration::from_secs(3)).await;
    }

    #[tokio::test]
    async fn given_a_rejected_settings_load_should_report_the_failure_and_preserve_exact_resume() {
        let case = Case::new();
        let engine = case.daemon();
        case.seed_session(&engine).await;
        engine.stop_all_chats(Duration::from_secs(3)).await;
        drop(engine);

        let engine = case.daemon();
        std::fs::write(case.root.path().join("fail-load"), "").unwrap();
        case.set_mode(&engine).await;
        let snapshot = case
            .wait(&engine, |s| {
                s.items.iter().any(|item| {
                    matches!(&item.body,
            ItemBody::Notice { text, .. } if text.contains("could not be reopened"))
                })
            })
            .await;
        let chat = case.chat(&engine).await;
        assert_eq!(chat.pid().await, None);
        assert_eq!(
            snapshot.thread.native_session_id.as_deref(),
            Some("backend-exact")
        );
        assert!(snapshot.items.iter().any(|item| matches!(&item.body,
            ItemBody::Notice { text, .. } if text.contains("load rejected"))));
    }

    #[tokio::test]
    async fn given_a_hung_settings_load_should_time_out_despite_stale_rpc_and_replay() {
        let case = Case::new();
        let engine = case.daemon();
        case.seed_session(&engine).await;
        engine.stop_all_chats(Duration::from_secs(3)).await;
        drop(engine);

        let engine = case.daemon();
        std::fs::write(case.root.path().join("hang-load"), "").unwrap();
        case.set_model(&engine).await;
        let chat = case.chat(&engine).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            while !std::fs::read_to_string(case.root.path().join("calls"))
                .unwrap()
                .ends_with("load\n")
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let waiting = chat.snapshot().await;
        assert!(!waiting.items.iter().any(|item| matches!(&item.body,
            ItemBody::Notice { text, .. } if text.contains("did not finish opening"))));
        expire_startup_watchdog().await;
        let snapshot = case
            .wait(&engine, |s| {
                s.items.iter().any(|item| {
                    matches!(&item.body,
            ItemBody::Notice { text, .. } if text.contains("did not finish opening"))
                })
            })
            .await;
        assert_eq!(
            snapshot.thread.native_session_id.as_deref(),
            Some("backend-exact")
        );
        assert!(!snapshot.items.iter().any(|item| matches!(&item.body,
            ItemBody::AssistantMessage { text } if text.contains("stale history"))));
        assert_ne!(snapshot.session.current_model.as_deref(), Some("large"));
        tokio::time::timeout(Duration::from_secs(4), async {
            while chat.pid().await.is_some() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the hung adapter should exit when the watchdog fires");
    }

    #[tokio::test]
    async fn given_generic_daemon_ipc_should_not_grant_point_guard_authority() {
        let case = Case::new();
        let engine = case.daemon();
        let response = case.request(&engine, case.get()).await;
        assert!(matches!(response, Response::Error { code, .. } if code == "FORBIDDEN"));
        assert!(engine.login_env.get().is_none());
    }

    #[tokio::test]
    async fn given_cold_owner_reads_should_not_launch_or_grant_mutation_authority() {
        let case = Case::new();
        case.authorize();
        let engine = case.daemon();
        let snapshot = case.wait(&engine, |_| true).await;
        let raw = case
            .request(
                &engine,
                Request::ConversationPoll {
                    queue_preview: false,
                    agent_id: case.id.clone(),
                    after_revision: snapshot.revision,
                    limit: Some(5),
                },
            )
            .await;
        assert!(matches!(raw, Response::ConversationUpdates { .. }));
        let wire = serde_json::to_string(&raw).unwrap();
        assert!(!wire.contains("authorization") && !wire.contains("adapter"));
        assert!(engine.login_env.get().is_none());
        assert!(!case.root.path().join("adapter-started").exists());

        let raw = serde_json::json!({
            "type": "point_guard_conversation",
            "session": case.id,
            "command": "/tmp/caller-supplied-executable",
            "cwd": "/tmp",
            "backend_scope": "f".repeat(64),
            "request": {"type": "conversation_get", "agent_id": case.id},
        });
        let refused = engine
            .handle_request(serde_json::from_value(raw).unwrap())
            .await;
        assert!(matches!(refused, Response::Error { code, .. } if code == "FORBIDDEN"));

        let refused = engine
            .handle_request(Request::PointGuardConversation {
                authorization: "1".repeat(64),
                session: case.id.clone(),
                request: Box::new(Request::ConversationSend {
                    expected_session_id: None,
                    agent_id: case.id.clone(),
                    text: "An ordinary relay cannot send this".into(),
                    attachments: Vec::new(),
                    mentions: Vec::new(),
                }),
            })
            .await;
        assert!(matches!(refused, Response::Error { code, .. } if code == "FORBIDDEN"));
        assert!(engine.login_env.get().is_none());
        assert!(!case.root.path().join("adapter-started").exists());

        let foreign = pu_core::id::session_id();
        let refused = engine
            .handle_request(Request::PointGuardConversation {
                authorization: "1".repeat(64),
                session: foreign.clone(),
                request: Box::new(Request::ConversationGet {
                    queue_preview: false,
                    agent_id: foreign,
                    limit: None,
                    before_item_id: None,
                }),
            })
            .await;
        assert!(matches!(refused, Response::Error { code, .. } if code == "INVALID_ARGUMENT"));
        assert!(engine.login_env.get().is_none());
    }

    #[tokio::test]
    async fn given_registered_daemon_folder_should_keep_owner_selection_private() {
        let case = Case::new();
        case.authorize();
        let registry = case.root.path().join("projects.json");
        std::fs::write(&registry, serde_json::to_vec(&[case.root.path()]).unwrap()).unwrap();
        let engine = case.daemon();
        let source = owner_selection_path(&registry)
            .to_string_lossy()
            .into_owned();
        let ordinary = case.root.path().join("ordinary.txt");
        std::fs::write(&ordinary, "project file").unwrap();
        assert!(matches!(
            engine
                .handle_request(Request::FsRead {
                    path: ordinary.to_string_lossy().into_owned(),
                    max_bytes: 1000,
                })
                .await,
            Response::FsReadResult { .. }
        ));
        for request in [
            Request::FsRead {
                path: source.clone(),
                max_bytes: 1000,
            },
            Request::FsWrite {
                path: source,
                data_base64: "e30=".into(),
                expected_modified_ms: None,
                create_dirs: false,
            },
        ] {
            assert!(
                matches!(engine.handle_request(request).await, Response::Error { code, .. } if code == "path_not_allowed")
            );
        }
    }

    #[tokio::test]
    async fn given_an_old_approval_should_reject_it_after_session_and_backend_switches() {
        let mut case = Case::new();
        case.authorize();
        let engine = case.daemon();
        let mut stale = None;
        let mut history = Vec::new();
        for (index, scope) in ["a", "a", "b"].into_iter().enumerate() {
            if index > 0 {
                case.id = pu_core::id::session_id();
            }
            if scope == "b" {
                history.clear();
            }
            history.push(case.id.clone());
            case.select(scope, &history);
            assert!(matches!(
                case.send(&engine, "Wait for approval").await,
                Response::ConversationSent { .. }
            ));
            let snapshot = case
                .wait(&engine, |snapshot| !snapshot.requests.is_empty())
                .await;
            let id = &snapshot.requests[0].id;
            if let Some(stale) = stale.as_deref() {
                assert_ne!(stale, id);
                assert!(
                    matches!(case.respond(&engine, stale, "exact/yes").await, Response::Error { code, .. } if code == "NOT_FOUND")
                );
                assert_eq!(case.wait(&engine, |_| true).await.requests[0].id, *id);
            }
            assert!(matches!(
                case.respond(&engine, id, "exact/yes").await,
                Response::Ok
            ));
            case.wait(&engine, |snapshot| {
                snapshot
                    .turn
                    .as_ref()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            })
            .await;
            stale = Some(id.clone());
        }
        engine.stop_all_chats(Duration::from_secs(3)).await;
    }

    #[tokio::test]
    async fn given_point_guard_acp_should_reopen_exactly_and_answer_only_the_live_request() {
        let case = Case::new();
        case.authorize();
        let engine = case.daemon();
        engine
            .login_env
            .set(vec![("CLAUDE_CODE_OAUTH_TOKEN".into(), "synthetic".into())])
            .unwrap();
        assert!(
            matches!(engine.handle_request(case.get()).await, Response::Error { code, .. } if code == "AGENT_NOT_FOUND")
        );
        assert!(matches!(
            case.send(&engine, "First phone turn").await,
            Response::ConversationSent { .. }
        ));
        let awaiting = case
            .wait(&engine, |snapshot| !snapshot.requests.is_empty())
            .await;
        assert_eq!(
            awaiting.thread.native_session_id.as_deref(),
            Some("backend-exact")
        );
        assert_eq!(awaiting.requests.len(), 1);
        let old_request = &awaiting.requests[0].id;
        assert!(
            matches!(case.respond(&engine, old_request, "wrong option").await, Response::Error { code, .. } if code == "INVALID_ARGUMENT")
        );
        assert!(matches!(
            case.respond(&engine, old_request, "exact/yes").await,
            Response::Ok
        ));
        let complete = |snapshot: &Snapshot| {
            snapshot
                .turn
                .as_ref()
                .is_some_and(|turn| turn.status == TurnStatus::Completed)
        };
        case.wait(&engine, complete).await;
        engine.stop_all_chats(Duration::from_secs(3)).await;
        drop(engine);

        let engine = case.daemon();
        assert_eq!(
            case.wait(&engine, |_| true)
                .await
                .thread
                .native_session_id
                .as_deref(),
            Some("backend-exact")
        );
        assert!(matches!(
            case.send(&engine, "After daemon startup").await,
            Response::ConversationSent { .. }
        ));
        let awaiting = case
            .wait(&engine, |snapshot| !snapshot.requests.is_empty())
            .await;
        let live_request = &awaiting.requests[0].id;
        assert_ne!(old_request, live_request);
        assert!(
            matches!(case.respond(&engine, old_request, "exact/yes").await, Response::Error { code, .. } if code == "NOT_FOUND")
        );
        assert!(matches!(
            case.respond(&engine, live_request, "exact/yes").await,
            Response::Ok
        ));
        let completed = case.wait(&engine, complete).await;
        assert_eq!(
            completed
                .items
                .iter()
                .filter(|item| matches!(item.body, ItemBody::UserMessage { .. }))
                .count(),
            2
        );
        assert_eq!(
            std::fs::read_to_string(case.root.path().join("calls")).unwrap(),
            "new\nprompt\nanswer\nload\nprompt\nanswer\n"
        );
        engine.stop_all_chats(Duration::from_secs(3)).await;
        drop(engine);

        std::fs::write(case.root.path().join("no-resume"), "").unwrap();
        let engine = case.daemon();
        assert!(matches!(
            case.send(&engine, "Cannot reopen").await,
            Response::ConversationSent { .. }
        ));
        let failed = case
            .wait(&engine, |snapshot| {
                snapshot
                    .turn
                    .as_ref()
                    .is_some_and(|turn| turn.status == TurnStatus::Failed)
            })
            .await;
        assert_eq!(
            failed.thread.native_session_id.as_deref(),
            Some("backend-exact")
        );
        assert_eq!(
            std::fs::read_to_string(case.root.path().join("calls")).unwrap(),
            "new\nprompt\nanswer\nload\nprompt\nanswer\n"
        );
        engine.stop_all_chats(Duration::from_secs(3)).await;
    }
}
