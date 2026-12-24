use std::path::Path;

use pu_core::protocol::Response;
use pu_core::read::{
    ReadError, ReadRecord, ReadReport, RecordKind, Runtime, SourceKind, Transcript, paginate,
};

use std::sync::{Arc, LazyLock};

use pu_transport::budget::{Limits, physical_memory};
use tokio::sync::{Semaphore, SemaphorePermit};

use crate::parts::Room;
use crate::read_source::{
    Binding, SourceError, commit_binding, discover_codex, load_binding, read_jsonl, read_opencode,
    resolve_exact,
};

use super::Engine;

/// A transcript over this many bytes is long.
const LONG: u64 = 8 * 1024 * 1024;

/// A turn to load a transcript. It goes where the load goes, for that can't be
/// stopped: a client that leaves and asks again waits for its own first load.
struct LoadTurn {
    _any: SemaphorePermit<'static>,
    _long: Option<SemaphorePermit<'static>>,
}

/// Wait for a turn to load the transcript at `path`. Each takes several times
/// its size meanwhile, so few are loaded at once, whoever asks (one on a
/// machine with less than 4 GiB, two with less than 8, then four), and only
/// one that is long.
async fn load_turn(path: &Path) -> LoadTurn {
    static LONGS: Semaphore = Semaphore::const_new(1);
    static LOADS: LazyLock<Semaphore> =
        LazyLock::new(|| Semaphore::new(Limits::for_memory(physical_memory()).builds));
    let bytes = tokio::fs::metadata(path).await.map_or(0, |file| file.len());
    // The long one's first: those that wait for it leave the rest to others.
    let long = match bytes > LONG {
        true => Some(LONGS.acquire().await.expect("never closed")),
        false => None,
    };
    LoadTurn {
        _any: LOADS.acquire().await.expect("never closed"),
        _long: long,
    }
}

/// Run `load` off the async runtime. It keeps `held`, its turn and the room it
/// takes, until what it loaded is dropped, whether anybody still waits for it
/// or not. The turn is what bounds how much loads take together; the room only
/// keeps this one charged.
async fn load_with<T: Send + 'static, H: Send + 'static>(
    held: H,
    load: impl FnOnce() -> T + Send + 'static,
) -> Result<(T, H), tokio::task::JoinError> {
    tokio::task::spawn_blocking(move || (load(), held)).await
}

/// Records an agent's native session in the manifest, then tells status
/// subscribers: the session id is on the agent's status report, and nothing
/// else would push it.
async fn commit_binding_notifying(
    notify: Arc<dyn Fn() + Send + Sync>,
    root: String,
    agent: String,
    expected_pid: Option<u32>,
    expected_session: Option<String>,
    binding: Binding,
) -> Result<(), SourceError> {
    let result = tokio::task::spawn_blocking(move || {
        commit_binding(
            Path::new(&root),
            &agent,
            expected_pid,
            expected_session.as_deref(),
            &binding,
        )
    })
    .await
    .unwrap_or_else(|e| Err(SourceError::Io(std::io::Error::other(e))));
    if result.is_ok() {
        notify();
    }
    result
}

impl Engine {
    pub(super) async fn watch_codex_binding(
        &self,
        project_root: String,
        agent_id: String,
        cwd: String,
    ) {
        let sessions = self.sessions.clone();
        let pid = match sessions.lock().await.get(&agent_id) {
            Some(h) => h.pid,
            None => return,
        };
        let launch = self
            .signal_states
            .lock()
            .unwrap()
            .get(&agent_id)
            .map(|state| state.launch_id());
        #[cfg(unix)]
        let key = (pid, cwd.clone());
        #[cfg(windows)]
        let key = (
            pid,
            cwd.clone(),
            crate::read_source::codex_home(&self.agent_env().await),
        );
        let Some(discovery) = self.native_sources.codex_reader(launch.as_deref(), key) else {
            tracing::warn!(
                agent_id,
                "native identity discovery capacity unavailable; exact ID required"
            );
            return;
        };
        let notify = self.status_notifier(&project_root);
        tokio::spawn(async move {
            let mut captured = None;
            loop {
                let owned = sessions
                    .lock()
                    .await
                    .get(&agent_id)
                    .is_some_and(|h| h.pid == pid && h.exit_rx.borrow().is_none());
                if !owned && captured.is_none() {
                    tracing::warn!(
                        agent_id,
                        pid,
                        "Codex exited before exact identity capture; pu read requires --session ID"
                    );
                    break;
                }
                if captured.is_none() {
                    match discovery.discover().await {
                        Ok(binding) => captured = Some(binding),
                        Err(SourceError::Ambiguous) => {
                            tracing::warn!(
                                agent_id,
                                "ambiguous Codex session binding; exact ID required"
                            );
                            break;
                        }
                        Err(_) => {}
                    }
                }
                if let Some(binding) = &captured {
                    let result = commit_binding_notifying(
                        notify.clone(),
                        project_root.clone(),
                        agent_id.clone(),
                        Some(pid),
                        None,
                        binding.clone(),
                    )
                    .await;
                    match result {
                        Ok(()) => break,
                        // Manifest publication can lag the first owned rollout descriptor.
                        Err(SourceError::IdentityUnavailable) if owned => {}
                        _ => {
                            tracing::warn!(
                                agent_id,
                                "native binding was not committed; ownership changed or persistence failed"
                            );
                            break;
                        }
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        });
    }

    pub(super) async fn handle_read(
        &self,
        project_root: &str,
        agent_id: &str,
        limit: usize,
        since: Option<&str>,
        requested_session: Option<&str>,
        room: Option<Room>,
    ) -> Response {
        if !(1..=200).contains(&limit) {
            return read_error(ReadError::InvalidLimit.into());
        }
        if !self.sessions.lock().await.contains_key(agent_id)
            && let Ok(session) = self.chat(agent_id).await
            && (project_root.is_empty()
                || pu_core::canon::same_path(&session.project_root, Path::new(project_root)))
        {
            return self.read_chat(&session, since, limit).await;
        }
        let live = {
            let sessions = self.sessions.lock().await;
            sessions.get(agent_id).map(|h| {
                (
                    h.agent_type.clone(),
                    h.cwd.clone(),
                    h.pid,
                    h.started_at,
                    h.output_buffer.clone(),
                )
            })
        };
        let (agent_type, cwd, session_id, terminal_command, expected_pid) =
            if project_root.is_empty() {
                match &live {
                    Some((kind, cwd, ..)) => (
                        kind.clone(),
                        cwd.clone(),
                        None,
                        false,
                        live.as_ref().map(|x| x.2),
                    ),
                    None => return Self::agent_not_found(agent_id),
                }
            } else {
                let manifest = match self.read_manifest_async(project_root).await {
                    Ok(m) => m,
                    Err(e) => return Self::error_response(&e),
                };
                match manifest.find_agent(agent_id) {
                    Some(pu_core::types::AgentLocation::Root(agent)) => (
                        agent.agent_type.clone(),
                        self.root_agent_cwd(project_root).to_owned(),
                        agent.session_id.clone(),
                        agent.command.is_some(),
                        agent.pid,
                    ),
                    Some(pu_core::types::AgentLocation::Worktree { worktree, agent }) => (
                        agent.agent_type.clone(),
                        worktree.path.clone(),
                        agent.session_id.clone(),
                        agent.command.is_some(),
                        agent.pid,
                    ),
                    None => return Self::agent_not_found(agent_id),
                }
            };
        let runtime = match agent_type.as_str() {
            kind if super::finished_output::reads_as_terminal(kind, terminal_command) => {
                // No transcript we can read: what its screen shows, labelled so.
                Runtime::Terminal
            }
            "claude" => Runtime::Claude,
            "codex" => Runtime::Codex,
            "opencode" => Runtime::Opencode,
            // "pi": any other type reads as a terminal, above.
            _ => Runtime::Pi,
        };
        if runtime == Runtime::Terminal {
            if requested_session.is_some() {
                return read_error(SourceError::IdentityMismatch);
            }
            // Live while its session is held; once reaped, or after a restart,
            // what was kept when its process ended.
            let (text, generation, pid, started) = match live {
                Some((_, _, pid, started, buffer)) => {
                    let (text, generation) = buffer.terminal_snapshot();
                    (text, generation, pid, started)
                }
                None => match Self::finished_output(project_root, agent_id).await {
                    Some(kept) => (kept.text, kept.generation, kept.pid, kept.started_at),
                    None => {
                        return Response::Error {
                            code: "READ_SOURCE_UNAVAILABLE".into(),
                            message: "this terminal has no live process and no kept output".into(),
                            detail: None,
                        };
                    }
                },
            };
            let session = format!("terminal:{pid}:{started}");
            let source = format!("{agent_id}:{session}:{generation}");
            let transcript = Transcript {
                records: text
                    .lines()
                    .enumerate()
                    .map(|(i, line)| ReadRecord {
                        sender: None,
                        id: format!("row:{i}"),
                        kind: RecordKind::Terminal,
                        text: line.to_owned(),
                        tool_name: None,
                        tool_call_id: None,
                        is_error: None,
                    })
                    .collect(),
                pending_tail: false,
                revision: String::new(),
            };
            return match paginate(&source, &transcript, since, limit) {
                Ok(page) => Response::ReadResult(ReadReport {
                    agent_id: agent_id.into(),
                    runtime,
                    session_id: session,
                    source_kind: SourceKind::TerminalText,
                    page,
                }),
                Err(e) => read_error(e.into()),
            };
        }
        if requested_session
            .is_some_and(|id| session_id.as_deref().is_some_and(|saved| id != saved))
        {
            return read_error(SourceError::IdentityMismatch);
        }
        let env = self.agent_env().await;
        let root = project_root.to_owned();
        let agent = agent_id.to_owned();
        let known = requested_session.map(str::to_owned).or(session_id.clone());
        let cwd_expected = cwd.clone();
        let loaded =
            tokio::task::spawn_blocking(move || load_binding(Path::new(&root), &agent)).await;
        let needs_bind = session_id.is_none() || !matches!(&loaded, Ok(Ok(_)));
        let binding = match loaded {
            Ok(Ok(binding)) => binding,
            Ok(Err(SourceError::Io(e))) if e.kind() == std::io::ErrorKind::NotFound => {
                let resolved = if let Some(id) = known.as_deref() {
                    let id = id.to_owned();
                    let cwd = cwd.clone();
                    tokio::task::spawn_blocking(move || resolve_exact(runtime, &id, &cwd, &env))
                        .await
                        .unwrap_or_else(|e| Err(SourceError::Io(std::io::Error::other(e))))
                } else if runtime == Runtime::Codex {
                    match &live {
                        #[cfg(unix)]
                        Some((_, _, pid, ..)) => discover_codex(*pid, &cwd).await,
                        #[cfg(windows)]
                        Some((_, _, pid, ..)) => {
                            let home = crate::read_source::codex_home(&env);
                            discover_codex(*pid, &cwd, home).await
                        }
                        None => Err(SourceError::IdentityUnavailable),
                    }
                } else {
                    Err(SourceError::IdentityUnavailable)
                };
                match resolved {
                    Ok(binding) => binding,
                    Err(e) => return read_error(e),
                }
            }
            Ok(Err(e)) => return read_error(e),
            Err(e) => {
                return Response::Error {
                    code: "READ_SOURCE_UNAVAILABLE".into(),
                    message: e.to_string(),
                    detail: None,
                };
            }
        };
        if binding.runtime != runtime
            || binding.cwd != cwd_expected
            || known.as_ref().is_some_and(|id| id != &binding.session_id)
        {
            return read_error(SourceError::IdentityMismatch);
        }
        let persist_binding = binding.clone();
        let expected_session = session_id.clone();
        let source = format!(
            "{project_root}:{agent_id}:{runtime:?}:{}:{}",
            binding.session_id,
            binding.path.display()
        );
        let session_id = binding.session_id.clone();
        let turn = load_turn(&binding.path).await;
        let load = move || match runtime {
            Runtime::Opencode => read_opencode(&binding),
            _ => read_jsonl(&binding),
        };
        // The turn is kept until the page is cut from it.
        let (transcript, _held) = match load_with((turn, room), load).await {
            Ok((transcript, held)) => (Ok(transcript), Some(held)),
            Err(error) => (Err(error), None),
        };
        match transcript {
            Ok(Ok(transcript)) => {
                if needs_bind && !project_root.is_empty() {
                    let result = commit_binding_notifying(
                        self.status_notifier(project_root),
                        project_root.to_owned(),
                        agent_id.to_owned(),
                        expected_pid,
                        expected_session,
                        persist_binding,
                    )
                    .await;
                    if let Err(e) = result {
                        return read_error(e);
                    }
                }
                match paginate(&source, &transcript, since, limit) {
                    Ok(page) => Response::ReadResult(ReadReport {
                        agent_id: agent_id.into(),
                        runtime,
                        session_id,
                        source_kind: SourceKind::Transcript,
                        page,
                    }),
                    Err(e) => read_error(e.into()),
                }
            }
            Ok(Err(e)) => read_error(e),
            Err(e) => Response::Error {
                code: "READ_SOURCE_UNAVAILABLE".into(),
                message: e.to_string(),
                detail: None,
            },
        }
    }
}

fn read_error(error: SourceError) -> Response {
    let code = match &error {
        SourceError::IdentityUnavailable => "READ_IDENTITY_UNAVAILABLE",
        SourceError::Ambiguous => "READ_AMBIGUOUS_SOURCE",
        SourceError::IdentityMismatch => "READ_IDENTITY_MISMATCH",
        SourceError::UnsupportedSchema(_) => "READ_UNSUPPORTED_SCHEMA",
        SourceError::Io(_) | SourceError::Database(_) => "READ_SOURCE_UNAVAILABLE",
        SourceError::Parse(ReadError::InvalidCursor) => "READ_INVALID_CURSOR",
        SourceError::Parse(ReadError::StaleCursor) => "READ_STALE_CURSOR",
        SourceError::Parse(ReadError::InvalidLimit) => "INVALID_ARGUMENT",
        SourceError::Parse(ReadError::TooLarge) => "READ_SOURCE_TOO_LARGE",
        SourceError::Parse(_) => "READ_INVALID_TRANSCRIPT",
    };
    Response::Error {
        code: code.into(),
        message: error.to_string(),
        detail: None,
    }
}

#[cfg(test)]
mod tests {
    use super::super::Engine;
    use super::{LONG, Runtime, load_turn, load_with, paginate};
    use crate::read_source::Binding;
    use pu_core::canon::CanonicalPath;
    use pu_core::protocol::{Request, Response};

    /// What `docs/product/machines.md` counts for a transcript being loaded.
    #[test]
    fn given_a_transcript_should_take_eight_times_its_size_at_most_to_load() {
        use std::fmt::Write as _;
        let mut lines = String::new();
        let mut parent = "null".to_owned();
        for n in 0.. {
            let text = "a line of an answer. ".repeat(n % 40);
            writeln!(
                lines,
                r#"{{"type":"assistant","uuid":"u{n}","parentUuid":{parent},"sessionId":"s","cwd":"/w","version":"2.0","timestamp":"2026-12-22T10:00:00Z","message":{{"id":"m{n}","role":"assistant","model":"opus","content":[{{"type":"text","text":"{text}"}}],"usage":{{"input_tokens":1,"cache_read_input_tokens":2,"output_tokens":3}}}}}}"#
            )
            .unwrap();
            parent = format!("\"u{n}\"");
            if lines.len() > 6 * 1024 * 1024 {
                break;
            }
        }
        let size = lines.len();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        std::fs::write(&path, lines).unwrap();
        let (runtime, heap) = crate::heap_count::Heap::runtime(1);
        let before = heap.live();
        heap.peak();

        let load = move || {
            let bytes = std::fs::read(path).unwrap();
            let transcript = pu_core::read::parse_jsonl(Runtime::Claude, &bytes).unwrap();
            paginate("s", &transcript, None, 200).unwrap().records.len()
        };
        let records = runtime.block_on(runtime.spawn_blocking(load)).unwrap();

        let peak = heap.peak().saturating_sub(before);
        assert_eq!(records, 200);
        assert!(peak > size, "it is counted: {peak}");
        assert!(peak <= 8 * size, "{peak} for {size}");
    }

    /// A device that drops a request and asks again doesn't stack loads: one
    /// that runs keeps its turn and stays charged, though nobody waits for it.
    #[tokio::test]
    async fn given_a_device_that_drops_a_load_and_asks_again_should_not_stack_them() {
        use crate::parts::Parts;
        use pu_transport::budget::{Making, Member};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex, mpsc};
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let long = dir.path().join("long");
        let file = std::fs::File::create(&long).unwrap();
        file.set_len(LONG + 1).unwrap();
        let member = Member::standalone(64 * 1024 * 1024);
        let (stream, _end) = crate::ipc_server::conn::channel_for(member.clone()).await;
        let account = stream.reader.account();
        account.prove();
        let idle = member.used();
        let (end, ended) = mpsc::channel::<()>();
        let (began, ended) = (Arc::new(AtomicUsize::new(0)), Arc::new(Mutex::new(ended)));
        let ask = || {
            let (account, long) = (account.clone(), long.clone());
            let (began, ended) = (began.clone(), ended.clone());
            tokio::spawn(async move {
                let (parts, _rx) = Parts::wire(Some(account));
                let read = || async {
                    let room = parts.room_in_use();
                    let held = (load_turn(&long).await, room);
                    let (began, ended) = (began.clone(), ended.clone());
                    let load = move || {
                        began.fetch_add(1, Ordering::SeqCst);
                        let _ = ended.lock().unwrap().recv();
                    };
                    load_with(held, load).await.unwrap().0
                };
                parts.build(Making::Read, read).await.is_ok()
            })
        };
        let loads = async |count: usize| {
            let wait = async {
                while began.load(Ordering::SeqCst) < count {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(30), wait)
                .await
                .expect("the load never starts");
        };

        let first = ask();
        loads(1).await;
        first.abort();
        assert!(first.await.is_err(), "dropped mid-load");
        assert!(member.used() > idle, "it runs on uncharged");
        let again = ask();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(began.load(Ordering::SeqCst), 1, "they stack");

        end.send(()).unwrap();
        loads(2).await;
        end.send(()).unwrap();
        assert!(again.await.unwrap());
        assert_eq!(member.used(), idle, "all of it is given back");
    }

    // Ownership by held descriptor (`exec 3<`); the Windows counterpart below
    // proves the same binding with creation-time ownership.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn given_two_codex_processes_in_one_directory_should_bind_their_owned_rollouts() {
        // given: actual PTYs, descriptors and native files; no model/network execution
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonical().unwrap();
        let root_s = root.to_str().unwrap();
        let engine = Engine::new();
        engine
            .login_env
            .set(vec![
                ("HOME".into(), root_s.into()),
                ("PATH".into(), "/usr/bin:/bin:/usr/sbin:/sbin".into()),
            ])
            .unwrap();
        engine
            .handle_request(Request::Init {
                project_root: root_s.into(),
            })
            .await;
        let script = root.join("worker.sh");
        std::fs::write(&script, r#"mkdir -p "$HOME/.codex/sessions"
source="$HOME/.codex/sessions/rollout-$PU_AGENT_ID.jsonl"
printf '{"type":"session_meta","payload":{"id":"%s","source":"cli","cwd":"%s"}}\n' "$PU_AGENT_ID" "$PWD" > "$source"
printf '{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"%s"}]}}\n' "$PU_AGENT_ID" >> "$source"
exec 3< "$source"
sleep 30
"#).unwrap();
        std::fs::write(root.join(".pu/config.yaml"), format!("agents:\n  codex:\n    name: Codex\n    command: {}\n    interactive: true\n    launchArgs: []\n", serde_json::to_string(&format!("/bin/sh {}", script.display())).unwrap())).unwrap();
        let mut agents = Vec::new();
        for _ in 0..2 {
            let req = serde_json::from_value(serde_json::json!({"type":"spawn","project_root":root_s,"prompt":"","agent":"codex","root":true,"no_trigger":true})).unwrap();
            match engine.handle_request(req).await {
                Response::SpawnResult { agent_id, .. } => agents.push(agent_id),
                other => panic!("{other:?}"),
            }
        }
        // Wait for the background binder itself. Calling Read first would hide
        // a broken watcher because Read also has an explicit discovery fallback.
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let manifest = pu_core::manifest::read_manifest(&root).unwrap();
                if agents.iter().all(|id| {
                    manifest
                        .agents
                        .get(id)
                        .is_some_and(|agent| agent.session_id.as_deref() == Some(id.as_str()))
                }) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("Automatic owned-session binding must finish without Read");
        // when: automatic capture must bind each process, without explicit --session
        let reports = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let mut reports = Vec::new();
                for id in &agents {
                    if let Response::ReadResult(report) = engine
                        .handle_request(Request::Read {
                            project_root: root_s.into(),
                            agent_id: id.clone(),
                            limit: 50,
                            since: None,
                            session_id: None,
                        })
                        .await
                    {
                        reports.push(report);
                    }
                }
                if reports.len() == 2 {
                    break reports;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await;
        engine.kill_agents(&agents).await;
        // then
        let reports = reports.unwrap();
        assert_ne!(reports[0].session_id, reports[1].session_id);
        for (report, id) in reports.iter().zip(&agents) {
            assert_eq!(&report.session_id, id);
            assert_eq!(&report.page.records[0].text, id);
        }
    }

    /// Windows: two Codex stand-ins in one directory, each writing a dated
    /// rollout under the `CODEX_HOME` of the agent environment, are bound to
    /// their own rollouts by the background binder and read through `Read`.
    /// Ownership there comes from creation time, so each launch writes its
    /// rollout before the next one starts (concurrent startup in one cwd is
    /// ambiguous by design, WINAPP-051).
    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn given_two_codex_processes_in_one_directory_should_bind_their_owned_rollouts() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonical().unwrap();
        let root_s = root.to_str().unwrap();
        let codex_home = root.join("codex-home");
        let engine = Engine::new();
        let mut env = crate::win_env::daemon_env();
        env.retain(|(k, _)| !k.eq_ignore_ascii_case("CODEX_HOME"));
        env.push((
            "CODEX_HOME".into(),
            codex_home.to_string_lossy().into_owned(),
        ));
        engine.login_env.set(env).unwrap();
        engine
            .handle_request(Request::Init {
                project_root: root_s.into(),
            })
            .await;
        let script = root.join("worker.ps1");
        std::fs::write(
            &script,
            r#"$dir = Join-Path $env:CODEX_HOME ("sessions\{0:yyyy}\{0:MM}\{0:dd}" -f (Get-Date))
New-Item -ItemType Directory -Force $dir | Out-Null
$cwd = [System.IO.Directory]::GetCurrentDirectory()
$meta = @{ type = 'session_meta'; payload = @{ id = $env:PU_AGENT_ID; source = 'cli'; cwd = $cwd } } | ConvertTo-Json -Compress -Depth 5
$text = @{ type = 'output_text'; text = $env:PU_AGENT_ID }
$item = @{ type = 'response_item'; payload = @{ type = 'message'; role = 'assistant'; content = @($text) } } | ConvertTo-Json -Compress -Depth 6
[System.IO.File]::WriteAllText((Join-Path $dir "rollout-$env:PU_AGENT_ID.jsonl"), "$meta`n$item`n")
Start-Sleep 60
"#,
        )
        .unwrap();
        let command = format!("pwsh -NoProfile -NoLogo -File {}", script.display());
        std::fs::write(
            root.join(".pu/config.yaml"),
            format!(
                "agents:\n  codex:\n    name: Codex\n    command: {}\n    interactive: true\n    launchArgs: []\n",
                serde_json::to_string(&command).unwrap()
            ),
        )
        .unwrap();
        let mut agents = Vec::new();
        for _ in 0..2 {
            let req = serde_json::from_value(serde_json::json!({"type":"spawn","project_root":root_s,"prompt":"","agent":"codex","root":true,"no_trigger":true})).unwrap();
            let id = match engine.handle_request(req).await {
                Response::SpawnResult { agent_id, .. } => agent_id,
                other => panic!("{other:?}"),
            };
            // Wait for the background binder itself (Read has its own
            // discovery fallback, which would hide a broken watcher).
            let bound = tokio::time::timeout(std::time::Duration::from_secs(30), async {
                loop {
                    let manifest = pu_core::manifest::read_manifest(&root).unwrap();
                    if manifest
                        .agents
                        .get(&id)
                        .is_some_and(|agent| agent.session_id.as_deref() == Some(id.as_str()))
                    {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            })
            .await;
            agents.push(id);
            if bound.is_err() {
                engine.kill_agents(&agents).await;
                panic!("Automatic owned-session binding must finish without Read");
            }
        }
        let mut reports = Vec::new();
        for id in &agents {
            match engine
                .handle_request(Request::Read {
                    project_root: root_s.into(),
                    agent_id: id.clone(),
                    limit: 50,
                    since: None,
                    session_id: None,
                })
                .await
            {
                Response::ReadResult(report) => reports.push(report),
                other => {
                    engine.kill_agents(&agents).await;
                    panic!("{other:?}");
                }
            }
        }
        engine.kill_agents(&agents).await;
        assert_ne!(reports[0].session_id, reports[1].session_id);
        for (report, id) in reports.iter().zip(&agents) {
            assert_eq!(&report.session_id, id);
            assert_eq!(&report.page.records[0].text, id);
        }
    }

    #[tokio::test]
    async fn given_suspended_agent_should_read_its_bound_transcript_without_a_live_terminal() {
        // given
        let temp = tempfile::tempdir().unwrap();
        let root = temp
            .path()
            .canonical()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let engine = Engine::new();
        engine
            .handle_request(Request::Init {
                project_root: root.clone(),
            })
            .await;
        pu_core::manifest::update_manifest(temp.path(), |mut m| {
            let agent = serde_json::from_value(serde_json::json!({"id":"ag-read","name":"read","agentType":"claude","status":"running","startedAt":"2026-10-10T00:00:00Z","sessionId":"session1","suspended":true})).unwrap();
            m.agents.insert("ag-read".into(), agent);
            m
        }).unwrap();
        let source = temp.path().join("session1.jsonl");
        std::fs::write(&source, "{\"type\":\"assistant\",\"uuid\":\"a1\",\"sessionId\":\"session1\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"Persisted result\"}]}}\n").unwrap();
        let dir = temp.path().join(".pu/read-bindings");
        std::fs::create_dir_all(&dir).unwrap();
        let binding = Binding {
            version: 1,
            runtime: pu_core::read::Runtime::Claude,
            session_id: "session1".into(),
            path: source,
            cwd: root.clone(),
        };
        std::fs::write(
            dir.join("ag-read.json"),
            serde_json::to_vec(&binding).unwrap(),
        )
        .unwrap();
        // when
        let response = engine
            .handle_request(Request::Read {
                project_root: root,
                agent_id: "ag-read".into(),
                limit: 50,
                since: None,
                session_id: None,
            })
            .await;
        // then
        match response {
            Response::ReadResult(report) => {
                assert_eq!(report.page.records[0].text, "Persisted result")
            }
            other => panic!("expected read result, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn given_a_committed_binding_should_tell_status_subscribers_and_not_on_a_mismatch() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(temp.path().join(".pu")).unwrap();
        let mut m = pu_core::types::Manifest::new(temp.path().to_string_lossy().into_owned());
        m.agents.insert(
            "ag-one".into(),
            serde_json::from_value(serde_json::json!({
                "id": "ag-one", "name": "one", "agentType": "codex",
                "status": "running", "startedAt": "2026-10-10T00:00:00Z", "pid": 22,
            }))
            .unwrap(),
        );
        pu_core::manifest::write_manifest(temp.path(), &m).unwrap();
        let binding = Binding {
            version: 1,
            runtime: pu_core::read::Runtime::Codex,
            session_id: "s-1".into(),
            path: temp.path().join("s-1.jsonl"),
            cwd: temp.path().to_string_lossy().into_owned(),
        };
        let told = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let notify: std::sync::Arc<dyn Fn() + Send + Sync> = {
            let told = told.clone();
            std::sync::Arc::new(move || {
                told.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            })
        };
        let root = temp.path().to_string_lossy().into_owned();

        let mismatch = super::commit_binding_notifying(
            notify.clone(),
            root.clone(),
            "ag-one".into(),
            Some(11),
            None,
            binding.clone(),
        )
        .await;
        assert!(mismatch.is_err());
        assert_eq!(told.load(std::sync::atomic::Ordering::SeqCst), 0);

        super::commit_binding_notifying(notify, root, "ag-one".into(), Some(22), None, binding)
            .await
            .unwrap();
        // The session id is on the agent's status report.
        assert_eq!(told.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            pu_core::manifest::read_manifest(temp.path())
                .unwrap()
                .agents["ag-one"]
                .session_id
                .as_deref(),
            Some("s-1")
        );
    }

    /// `pu read` of a terminal agent, as text, or its refusal code.
    #[cfg(unix)]
    async fn read_terminal(engine: &Engine, root: &str, id: &str) -> Result<String, String> {
        match engine
            .handle_request(Request::Read {
                project_root: root.into(),
                agent_id: id.into(),
                limit: 200,
                since: None,
                session_id: None,
            })
            .await
        {
            Response::ReadResult(report) => Ok(report
                .page
                .records
                .iter()
                .map(|r| r.text.as_str())
                .collect::<Vec<_>>()
                .join("\n")),
            Response::Error { code, .. } => Err(code),
            other => panic!("unexpected read answer: {other:?}"),
        }
    }

    /// A finished command's output stayed readable only until its
    /// session handle was reaped. It is kept until the agent is removed,
    /// across a daemon restart too.
    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_finished_command_should_keep_its_output_readable_until_the_agent_is_removed() {
        let (engine, id, tmp) =
            crate::test_helpers::init_and_spawn_command(Some("printf 'kept-%s\\n' output")).await;
        let root = tmp.path().join("project").to_string_lossy().into_owned();
        let mut exit = engine.sessions.lock().await[&id].exit_rx.clone();
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            exit.wait_for(Option::is_some),
        )
        .await
        .expect("the command ends")
        .unwrap();
        let kept = Engine::finished_output_path(std::path::Path::new(&root), &id);
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while !kept.exists() {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the output is kept");
        pu_core::private_fs::check_private(&kept).unwrap();

        // The reaper takes its session handle.
        engine.sessions.lock().await.remove(&id);
        let text = read_terminal(&engine, &root, &id).await.unwrap();
        assert!(text.contains("kept-output"), "{text}");

        // Another daemon on the same project.
        let restarted = Engine::new();
        let text = read_terminal(&restarted, &root, &id).await.unwrap();
        assert!(text.contains("kept-output"), "{text}");

        // Removed with the agent.
        assert!(matches!(
            restarted
                .handle_request(Request::Kill {
                    project_root: root.clone(),
                    target: pu_core::protocol::KillTarget::Agent(id.clone()),
                    exclude: Vec::new(),
                })
                .await,
            Response::KillResult { .. }
        ));
        assert!(!kept.exists());
        assert!(read_terminal(&restarted, &root, &id).await.is_err());
    }
}
