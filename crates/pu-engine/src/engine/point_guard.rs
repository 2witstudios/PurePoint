//! Local Point Guard sessions have their own lookup and store. They never appear
//! in manifests or resolve through ordinary-agent or inventory requests.
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use base64::Engine as _;
use pu_core::conversation::{DriverKind, PermissionMode, UserMessage};
use pu_core::private_fs;
use pu_core::protocol::{Request, Response};

use super::Engine;
use super::chat::{
    chat_error, conversation_page, conversation_updates, ok_or_error, sent_or_error,
};
use crate::chat::{ChatSession, Launch, StoredConversation};

fn error(code: &str, message: impl Into<String>) -> Response {
    Response::Error {
        code: code.into(),
        message: message.into(),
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
        | Request::ConversationCompact { agent_id }
        | Request::ConversationInterrupt { agent_id }
        | Request::ConversationRespond { agent_id, .. } => agent_id == session,
        Request::AttachFile { upload_id, .. } => upload_id.starts_with(&format!("pg-{session}-")),
        _ => false,
    }
}

impl Engine {
    pub(super) async fn handle_point_guard(
        &self,
        backend_scope: String,
        id: String,
        cwd: String,
        command: String,
        args: Vec<String>,
        request: Request,
    ) -> Response {
        if backend_scope.len() != 64
            || !backend_scope.bytes().all(|byte| byte.is_ascii_hexdigit())
            || !valid_session(&id)
            || !Path::new(&command).is_absolute()
            || !Path::new(&cwd).is_absolute()
            || !allowed(&request, &id)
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
        let mut env = self.agent_env().await;
        crate::signals::strip_inherited(&mut env);
        let launch = Launch {
            kind: DriverKind::Acp,
            command,
            args,
            cwd,
            env,
            env_remove: vec![
                "PU_AGENT_ID".into(),
                "PU_PROJECT_ROOT".into(),
                "CLAUDECODE".into(),
            ],
            permission: PermissionMode::default(),
            codex_sandbox: None,
            model: None,
            session_id: None,
            version: None,
            version_note: None,
        };
        let session = match self.open_point_guard(&backend_scope, &id, launch).await {
            Ok(session) => session,
            Err(response) => return response,
        };
        match request {
            Request::ConversationGet {
                limit,
                before_item_id,
                ..
            } => conversation_page(&session, limit, before_item_id.as_deref()).await,
            Request::ConversationPoll {
                after_revision,
                limit,
                ..
            } => conversation_updates(&session, after_revision, limit).await,
            Request::ConversationSend {
                text,
                attachments,
                mentions,
                ..
            } => {
                let result = session
                    .send_message(UserMessage {
                        text,
                        attachments,
                        mentions,
                    })
                    .await;
                sent_or_error(&id, result)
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
        let session = ChatSession::point_guard(id, launch, stored, store, window);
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
      echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"backend-exact"}}' ;;
    *'"session/load"'*)
      case "$line" in
        *'"sessionId":"backend-exact"'*)
          echo load >> calls
          echo '{"jsonrpc":"2.0","id":2,"result":{}}' ;;
        *) exit 1 ;;
      esac ;;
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
                    backend_scope: "a".repeat(64),
                    session: self.id.clone(),
                    cwd: self.root.path().to_string_lossy().into_owned(),
                    command: self
                        .root
                        .path()
                        .join("adapter")
                        .to_string_lossy()
                        .into_owned(),
                    args: Vec::new(),
                    request: Box::new(request),
                })
                .await
        }

        fn get(&self) -> Request {
            Request::ConversationGet {
                agent_id: self.id.clone(),
                limit: None,
                before_item_id: None,
            }
        }

        async fn send(&self, engine: &Engine, text: &str) -> Response {
            self.request(
                engine,
                Request::ConversationSend {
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
    async fn given_point_guard_acp_should_reopen_exactly_and_answer_only_the_live_request() {
        let case = Case::new();
        let engine = case.daemon();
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
