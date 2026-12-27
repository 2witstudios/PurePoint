//! Read-only observation of the server an OpenCode terminal shows.
use super::{LaunchState, Prepared, install, now_ms};
use pu_core::signals::*;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

pub(super) struct Observer {
    server: Server,
    outcome_fence: OutcomeFence,
}

#[derive(Clone)]
struct NativeObservation {
    snapshot: SignalSnapshot,
    idle_revision: Option<i64>,
    materialized: bool,
}
impl NativeObservation {
    /// Evidence reports the running service's own version; it is never gated on.
    fn with_version(mut self, version: &str) -> Self {
        if let Some(evidence) = self.snapshot.evidence.as_mut() {
            evidence.tool_version = version.into();
        }
        self
    }
}

/// The server the terminal was told to show.
#[derive(Clone)]
struct Server {
    url: reqwest::Url,
    password: Option<String>,
}

impl Server {
    /// As the terminal's own arguments and environment name it.
    fn of(args: &[String], env: &[(String, String)]) -> Option<Self> {
        let mut args = args.iter();
        let url = loop {
            let arg = args.next()?;
            match arg.strip_prefix("--server") {
                Some("") => break args.next()?.as_str(),
                Some(value) if value.starts_with('=') => break &value[1..],
                _ => {}
            }
        };
        let url = reqwest::Url::parse(url).ok()?;
        // The password never leaves this computer.
        let here = url.scheme() == "http"
            && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.path() == "/";
        here.then(|| Self {
            url,
            password: env
                .iter()
                .rev()
                .find(|(key, _)| key == pu_core::opencode_server::PASSWORD_ENV)
                .map(|(_, password)| password.clone()),
        })
    }
}

struct OutcomeFence {
    minimum_idle: Option<i64>,
    high_water: Option<i64>,
    initialized: bool,
    materialized: bool,
}
impl Default for OutcomeFence {
    fn default() -> Self {
        Self {
            minimum_idle: None,
            high_water: None,
            initialized: true,
            materialized: false,
        }
    }
}
impl OutcomeFence {
    fn resumed(revision: Option<i64>, initialized: bool) -> Self {
        Self {
            minimum_idle: revision,
            high_water: revision,
            initialized,
            materialized: true,
        }
    }
    fn apply(&mut self, value: NativeObservation) -> Option<SignalSnapshot> {
        if self.materialized && !value.materialized {
            return None;
        }
        // Native projector.ts advances time.idle strictly on every terminal,
        // including same-millisecond completion and wall-clock rollback. It is
        // a native revision, not our receipt timestamp or metadata updated time.
        if value.idle_revision < self.high_water {
            return None;
        }
        self.high_water = value.idle_revision;
        self.materialized |= value.materialized;
        if !self.initialized {
            self.minimum_idle = value.idle_revision;
            self.initialized = true;
        }
        let mut snapshot = value.snapshot;
        // This is a fresh, authenticated full view of the same native session.
        // A server the person chose can keep executing while its TUI is gone;
        // live activity/requests therefore remain valid when that TUI resumes.
        // They are current conditions, unlike a persisted past terminal event.
        if snapshot.activity == SignalActivity::Working {
            self.minimum_idle = self.minimum_idle.max(value.idle_revision);
        }
        if snapshot.outcome.is_some() && value.idle_revision <= self.minimum_idle {
            snapshot.outcome = None;
            if let Some(evidence) = snapshot.evidence.as_mut() {
                evidence.event_id = format!(
                    "opencode-state:{}:idle:{}",
                    snapshot.identity.native_session_id, value.idle_revision?
                );
            }
        }
        Some(snapshot)
    }
}

fn client() -> Option<reqwest::Client> {
    // A no-op when another client got here first. Building one without it panics.
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_millis(300))
        .timeout(Duration::from_secs(1))
        .build()
        .ok()
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn prepare_launch(
    project: &str,
    cwd: &str,
    agent: &str,
    worktree: Option<String>,
    session: &str,
    args: &[String],
    env: &[(String, String)],
    resuming: bool,
) -> Option<Prepared> {
    let mut prepared = prepare(project, agent, worktree, session, args, env)?;
    if resuming {
        let identity = prepared.state.identity.lock().unwrap().clone();
        let Some(super::NativeObserver::OpenCode(observer)) = prepared.observer.as_mut() else {
            return None;
        };
        let baseline = tokio::time::timeout(Duration::from_millis(500), async {
            poll(&client()?, &observer.server, &identity, cwd).await
        })
        .await
        .ok()
        .flatten();
        observer.outcome_fence = match baseline {
            Some(value) => OutcomeFence::resumed(value.idle_revision, true),
            None => OutcomeFence::resumed(None, false),
        };
    }
    Some(prepared)
}

pub(super) fn prepare(
    project: &str,
    agent: &str,
    worktree: Option<String>,
    session: &str,
    args: &[String],
    env: &[(String, String)],
) -> Option<Prepared> {
    if !crate::read_source::valid_session_id(session) {
        return None;
    }
    let server = Server::of(args, env)?;
    let launch = pu_core::id::session_id();
    let artifacts = install::Artifacts::new(Path::new(project), &launch).ok()?;
    let socket = artifacts.bind_signal().ok()?;
    let identity = SignalIdentity {
        agent_id: agent.into(),
        worktree_id: worktree,
        launch_id: launch,
        generation: 1,
        native_session_id: session.into(),
    };
    Some(Prepared {
        socket,
        token: String::new(),
        tool: "opencode".into(),
        version: "unknown".into(),
        state: Arc::new(LaunchState {
            reducer: Mutex::new(None),
            previews: Mutex::default(),
            identity: Mutex::new(identity),
            native_snapshot: Mutex::new(None),
            macos_qualification: None,
            _artifacts: artifacts,
        }),
        output: None,
        observer: Some(super::NativeObserver::OpenCode(Observer {
            server,
            outcome_fence: OutcomeFence::default(),
        })),
    })
}

async fn fetch_json(
    client: &reqwest::Client,
    server: &Server,
    path: &str,
) -> Option<(reqwest::StatusCode, Value)> {
    let url = server.url.join(path).ok()?;
    let mut request = client.get(url);
    if let Some(password) = &server.password {
        request = request.basic_auth("opencode", Some(password));
    }
    let mut response = request.send().await.ok()?;
    let status = response.status();
    if response.content_length().is_some_and(|n| n > 1024 * 1024) {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() + chunk.len() > 1024 * 1024 {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    Some((status, serde_json::from_slice(&bytes).ok()?))
}

async fn get(client: &reqwest::Client, server: &Server, path: &str) -> Option<Value> {
    let (status, value) = fetch_json(client, server, path).await?;
    status.is_success().then_some(value)
}

async fn get_session(
    client: &reqwest::Client,
    server: &Server,
    path: &str,
    session: &str,
) -> Option<Option<Value>> {
    let (status, value) = fetch_json(client, server, path).await?;
    session_response(status, value, session)
}

fn session_response(
    status: reqwest::StatusCode,
    value: Value,
    session: &str,
) -> Option<Option<Value>> {
    if status.is_success() {
        return Some(Some(value));
    }
    if status == reqwest::StatusCode::NOT_FOUND
        && value["_tag"] == "SessionNotFoundError"
        && value["sessionID"].as_str() == Some(session)
    {
        return Some(None);
    }
    None
}

/// One complete view of the session, or `None` when it changed meanwhile or
/// the server did not answer in time.
async fn poll(
    client: &reqwest::Client,
    server: &Server,
    identity: &SignalIdentity,
    cwd: &str,
) -> Option<NativeObservation> {
    let view = async {
        let sid = &identity.native_session_id;
        let session = format!("/api/session/{sid}");
        let health = get(client, server, "/api/info").await?;
        let version = health["version"].as_str()?;
        let before = get(client, server, "/api/session/active").await?;
        before["data"].as_object()?;
        let info = get_session(client, server, &session, sid).await?;
        let permissions =
            get_session(client, server, &format!("{session}/permission"), sid).await?;
        let forms = get_session(client, server, &format!("{session}/form"), sid).await?;
        // Never combine the old outcome with a newly started/stopped execution.
        let after = get(client, server, "/api/session/active").await?;
        if before["data"][sid] != after["data"][sid]
            || info != get_session(client, server, &session, sid).await?
        {
            return None;
        }
        let observed = observation(
            identity,
            cwd,
            info.as_ref(),
            &after,
            permissions.as_ref(),
            forms.as_ref(),
            now_ms(),
        )?;
        Some(observed.with_version(version))
    };
    tokio::time::timeout(Duration::from_secs(2), view)
        .await
        .ok()?
}

impl Observer {
    pub(super) fn activate(
        self,
        state: Weak<LaunchState>,
        project: String,
        cwd: String,
        mut exit: tokio::sync::watch::Receiver<Option<i32>>,
        channels: Arc<tokio::sync::Mutex<HashMap<String, tokio::sync::broadcast::Sender<()>>>>,
    ) {
        let Some(client) = client() else {
            return;
        };
        let Some(identity) = state.upgrade().map(|s| s.identity.lock().unwrap().clone()) else {
            return;
        };
        tokio::spawn(async move {
            let mut outcome_fence = self.outcome_fence;
            let mut interval = tokio::time::interval(Duration::from_millis(500));
            let mut publication = super::NativePublication::default();
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {_=interval.tick()=>{},_=exit.changed()=>{}}
                let Some(state) = state.upgrade() else {
                    break;
                };
                let dead = exit.borrow().is_some() || exit.has_changed().is_err();
                let result = if dead {
                    None
                } else {
                    poll(&client, &self.server, &identity, &cwd)
                        .await
                        .and_then(|value| outcome_fence.apply(value))
                };
                let dead = dead || exit.borrow().is_some() || exit.has_changed().is_err();
                {
                    let mut value = state.native_snapshot.lock().unwrap();
                    if !dead && let Some(current) = result {
                        *value = Some(current);
                    } else if let Some(current) = value.as_mut() {
                        current.observation.state = if dead {
                            ObservationState::ProcessDead
                        } else {
                            ObservationState::Disconnected
                        };
                    }
                }
                if publication.should_publish(state.snapshot(), tokio::time::Instant::now())
                    && let Some(tx) = channels.lock().await.get(&project)
                {
                    let _ = tx.send(());
                }
                if dead {
                    break;
                }
            }
        });
    }
}

fn observation(
    identity: &SignalIdentity,
    cwd: &str,
    info: Option<&Value>,
    active: &Value,
    permissions: Option<&Value>,
    forms: Option<&Value>,
    now: i64,
) -> Option<NativeObservation> {
    match (info, permissions, forms) {
        (Some(info), Some(permissions), Some(forms)) => Some(NativeObservation {
            snapshot: snapshot(identity, cwd, info, active, permissions, forms, now)?,
            idle_revision: info["data"]["time"]["idle"].as_i64(),
            materialized: true,
        }),
        (None, None, None)
            if !active["data"]
                .as_object()?
                .contains_key(&identity.native_session_id) =>
        {
            // Before the first prompt, all three native endpoints report the
            // assigned session as not found and the service has no execution.
            // This establishes only initial idle; disappearance of an observed
            // or resumed root is rejected by the per-launch outcome fence.
            Some(NativeObservation {
                materialized: false,
                idle_revision: None,
                snapshot: current_snapshot(
                    identity,
                    SignalActivity::Idle,
                    Vec::new(),
                    None,
                    format!("opencode-draft:{}", identity.native_session_id),
                    now,
                ),
            })
        }
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn snapshot(
    identity: &SignalIdentity,
    cwd: &str,
    info: &Value,
    active: &Value,
    permissions: &Value,
    forms: &Value,
    now: i64,
) -> Option<SignalSnapshot> {
    let info = &info["data"];
    if info["id"].as_str() != Some(&identity.native_session_id)
        || !info["parentID"].is_null()
        || info["location"]["directory"].as_str() != Some(cwd)
    {
        return None;
    }
    let running = active["data"].as_object()?.get(&identity.native_session_id);
    if running.is_some_and(|s| s["type"] != "running") {
        return None;
    }
    let mut pending_attention = Vec::new();
    let mut ids = HashSet::new();
    for (list, kind) in [
        (permissions, AttentionKind::Permission),
        (forms, AttentionKind::Question),
    ] {
        for request in list["data"].as_array()? {
            let id = request["id"].as_str()?;
            if !crate::read_source::valid_session_id(id)
                || request["sessionID"].as_str() != Some(&identity.native_session_id)
                || !ids.insert(id.to_owned())
                || pending_attention.len() >= 64
            {
                return None;
            }
            pending_attention.push(PendingAttention {
                request_id: id.into(),
                kind,
                event_id: format!("opencode-request:{id}"),
                turn_id: None,
                confidence: SignalConfidence::Authoritative,
                actionability: AttentionActionability::default(),
            });
        }
    }
    let idle = info["time"]["idle"].as_i64();
    let outcome = if running.is_some() {
        None
    } else {
        match info["outcome"].as_str() {
            Some(kind) => Some(SignalOutcome {
                kind: match kind {
                    "succeeded" => OutcomeKind::Completed,
                    "failed" => OutcomeKind::Errored,
                    "interrupted" => OutcomeKind::Interrupted,
                    _ => return None,
                },
                event_id: format!("opencode-outcome:{}:{}", identity.native_session_id, idle?),
                turn_id: None,
                confidence: SignalConfidence::Authoritative,
            }),
            None => None,
        }
    };
    let event_id = outcome
        .as_ref()
        .map(|o| o.event_id.clone())
        .unwrap_or_else(|| {
            format!(
                "opencode-state:{}:{}",
                identity.native_session_id, info["time"]["updated"]
            )
        });
    let activity = if running.is_some() {
        SignalActivity::Working
    } else {
        SignalActivity::Idle
    };
    Some(current_snapshot(
        identity,
        activity,
        pending_attention,
        outcome,
        event_id,
        now,
    ))
}

// Every published OpenCode observation, draft or materialized, shares one
// qualification key and lease.
fn current_snapshot(
    identity: &SignalIdentity,
    activity: SignalActivity,
    pending_attention: Vec<PendingAttention>,
    outcome: Option<SignalOutcome>,
    event_id: String,
    now: i64,
) -> SignalSnapshot {
    SignalSnapshot {
        schema_version: 1,
        identity: identity.clone(),
        activity,
        pending_attention,
        outcome,
        observation: SignalObservation {
            state: ObservationState::Current,
            last_received_at_ms: Some(now),
            expires_at_ms: Some(now + 30_000),
        },
        evidence: Some(SignalEvidence {
            tool: "opencode".into(),
            tool_version: "unknown".into(),
            adapter_version: "1".into(),
            confidence: SignalConfidence::Authoritative,
            event_id,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_exact_native_session_not_found_is_an_initial_draft_observation() {
        let missing = json!({"_tag":"SessionNotFoundError","sessionID":"ses_owned"});
        assert_eq!(
            session_response(reqwest::StatusCode::NOT_FOUND, missing.clone(), "ses_owned"),
            Some(None)
        );
        assert!(
            session_response(
                reqwest::StatusCode::NOT_FOUND,
                missing.clone(),
                "ses_foreign"
            )
            .is_none()
        );
        for status in [
            reqwest::StatusCode::UNAUTHORIZED,
            reqwest::StatusCode::INTERNAL_SERVER_ERROR,
        ] {
            assert!(session_response(status, missing.clone(), "ses_owned").is_none());
        }
        assert!(
            session_response(
                reqwest::StatusCode::NOT_FOUND,
                json!({"message":"Not found"}),
                "ses_owned"
            )
            .is_none()
        );
    }

    #[test]
    fn missing_initial_root_is_idle_but_disappearing_or_resumed_root_is_unavailable() {
        let inactive = json!({"data":{}});
        let draft = observation(&identity(), "/owned", None, &inactive, None, None, 100).unwrap();
        assert_eq!(draft.snapshot.activity, SignalActivity::Idle);
        assert!(draft.snapshot.outcome.is_none() && draft.snapshot.pending_attention.is_empty());
        assert!(
            observation(
                &identity(),
                "/owned",
                None,
                &json!({"data":{"ses_owned":{"type":"running"}}}),
                None,
                None,
                100
            )
            .is_none()
        );
        assert!(
            observation(
                &identity(),
                "/owned",
                None,
                &inactive,
                Some(&json!({"data":[]})),
                None,
                100
            )
            .is_none()
        );
        assert!(observation(&identity(), "/owned", None, &json!({}), None, None, 100).is_none());
        let mut fence = OutcomeFence::default();
        assert!(fence.apply(draft.clone()).is_some());
        let mut root = info();
        root["data"]["outcome"] = Value::Null;
        root["data"]["time"]["idle"] = Value::Null;
        let empty = json!({"data":[]});
        let existing = observation(
            &identity(),
            "/owned",
            Some(&root),
            &inactive,
            Some(&empty),
            Some(&empty),
            200,
        )
        .unwrap();
        assert!(fence.apply(existing).is_some());
        assert!(fence.apply(draft.clone()).is_none());
        assert!(OutcomeFence::resumed(None, false).apply(draft).is_none());
    }

    fn identity() -> SignalIdentity {
        SignalIdentity {
            agent_id: "agent".into(),
            worktree_id: Some("worktree".into()),
            launch_id: "launch".into(),
            generation: 1,
            native_session_id: "ses_owned".into(),
        }
    }
    fn info() -> Value {
        json!({"data":{"id":"ses_owned","location":{"directory":"/owned"},"time":{"created":1,"updated":2,"idle":2},"outcome":"succeeded"}})
    }
    fn observed(idle: i64, running: bool) -> NativeObservation {
        let mut native = info();
        native["data"]["time"]["idle"] = json!(idle);
        NativeObservation {
            snapshot: snapshot(
                &identity(),
                "/owned",
                &native,
                &if running {
                    json!({"data":{"ses_owned":{"type":"running"}}})
                } else {
                    json!({"data":{}})
                },
                &json!({"data":[]}),
                &json!({"data":[]}),
                100,
            )
            .unwrap(),
            idle_revision: Some(idle),
            materialized: true,
        }
    }
    #[test]
    fn given_resumed_opencode_should_require_a_new_native_terminal_revision() {
        let mut fence = OutcomeFence::resumed(Some(2), true);
        assert!(fence.apply(observed(2, false)).unwrap().outcome.is_none());
        // The native projector advances time.idle strictly on every terminal,
        // even same-millisecond completions and wall-clock rollback.
        assert_eq!(
            fence
                .apply(observed(3, false))
                .unwrap()
                .outcome
                .unwrap()
                .kind,
            OutcomeKind::Completed
        );
        assert_eq!(
            fence.apply(observed(3, true)).unwrap().activity,
            SignalActivity::Working
        );
        assert!(
            fence.apply(observed(3, false)).unwrap().outcome.is_none(),
            "prior outcome must not reappear after a new execution"
        );
        assert!(fence.apply(observed(4, false)).unwrap().outcome.is_some());
        assert!(
            fence.apply(observed(2, false)).is_none(),
            "reverted native counter is unavailable, not a new terminal"
        );
    }
    #[test]
    fn given_missing_prelaunch_opencode_view_should_baseline_the_first_complete_observation() {
        let mut fence = OutcomeFence::resumed(None, false);
        assert!(fence.apply(observed(50, false)).unwrap().outcome.is_none());
        assert!(fence.apply(observed(50, false)).unwrap().outcome.is_none());
        assert!(fence.apply(observed(51, false)).unwrap().outcome.is_some());
        let mut fresh = OutcomeFence::default();
        assert!(
            fresh.apply(observed(2, false)).unwrap().outcome.is_some(),
            "new root sessions have no inherited outcome"
        );
    }
    #[test]
    fn given_resumed_native_session_still_live_should_preserve_current_work_and_requests() {
        let mut fence = OutcomeFence::resumed(Some(2), true);
        let current = NativeObservation {
            snapshot: snapshot(
                &identity(),
                "/owned",
                &info(),
                &json!({"data":{"ses_owned":{"type":"running"}}}),
                &json!({"data":[{"id":"per_live","sessionID":"ses_owned"}]}),
                &json!({"data":[]}),
                100,
            )
            .unwrap(),
            idle_revision: Some(2),
            materialized: true,
        };
        let current = fence.apply(current).unwrap();
        assert_eq!(current.activity, SignalActivity::Working);
        assert_eq!(current.pending_attention[0].request_id, "per_live");
        assert_eq!(
            current.pending_attention[0].confidence,
            SignalConfidence::Authoritative
        );
        assert!(current.outcome.is_none());
        // Once the live service clears those conditions, do not retain them or
        // resurrect the unchanged terminal from before this observer launch.
        let ended = fence.apply(observed(2, false)).unwrap();
        assert_eq!(ended.activity, SignalActivity::Idle);
        assert!(ended.pending_attention.is_empty());
        assert!(ended.outcome.is_none());
    }
    fn server(url: &str) -> Server {
        let (args, env) = launch(url);
        Server::of(&args, &env).unwrap()
    }
    fn launch(url: &str) -> (Vec<String>, Vec<(String, String)>) {
        let args = ["--server", url, "--session", "ses_owned"];
        let password = ("OPENCODE_PASSWORD".to_owned(), "private-fixture".to_owned());
        (args.map(String::from).to_vec(), vec![password])
    }
    #[test]
    fn given_a_launch_should_observe_only_a_server_on_this_computer() {
        let of = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(ToString::to_string).collect();
            Server::of(&args, &[])
        };
        assert!(of(&["--auto", "--server", "http://127.0.0.1:1234"]).is_some());
        assert!(of(&["--server=http://[::1]:1234/"]).is_some());
        for args in [
            &["--session", "ses_owned"][..],
            &["--server"],
            &["--server", "http://example.com:1234"],
            &["--server", "https://127.0.0.1:1234"],
            &["--server", "http://127.0.0.1:1234/other"],
            &["--server", "http://user@127.0.0.1:1234"],
        ] {
            assert!(of(args).is_none(), "{args:?}");
        }
        assert_eq!(
            server("http://127.0.0.1:1234").password.as_deref(),
            Some("private-fixture")
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn given_its_server_should_read_native_snapshots_without_mutating_requests() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let native = Arc::new(Mutex::new(info()));
        let observed = Arc::new(Mutex::new(Vec::new()));
        let moving = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let server_moving = moving.clone();
        let active_reads = Mutex::new(0);
        let server_native = native.clone();
        let server_observed = observed.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut request = vec![0; 8192];
                let size = stream.read(&mut request).await.unwrap();
                let request = String::from_utf8_lossy(&request[..size]);
                let path = request
                    .lines()
                    .next()
                    .unwrap()
                    .strip_prefix("GET ")
                    .expect("Observer may only GET")
                    .split_whitespace()
                    .next()
                    .unwrap()
                    .to_owned();
                assert!(
                    request
                        .to_ascii_lowercase()
                        .contains("authorization: basic b3blbmnvzgu6chjpdmf0zs1maxh0dxjl")
                );
                server_observed.lock().unwrap().push(path.clone());
                let body = match path.as_str() {
                    "/api/info" => json!({"version":"2.0.28","pid":123}),
                    "/api/session/active" => {
                        let mut reads = active_reads.lock().unwrap();
                        *reads += 1;
                        let moved = server_moving.load(std::sync::atomic::Ordering::SeqCst)
                            && *reads % 2 == 0;
                        match moved {
                            true => json!({"data":{"ses_owned":{"type":"running"}}}),
                            false => json!({"data":{}}),
                        }
                    }
                    "/api/session/ses_owned" => server_native.lock().unwrap().clone(),
                    "/api/session/ses_owned/permission" => {
                        json!({"data":[{"id":"perm_one","sessionID":"ses_owned"}]})
                    }
                    "/api/session/ses_owned/form" => {
                        json!({"data":[{"id":"form_one","sessionID":"ses_owned"}]})
                    }
                    _ => panic!("Unexpected observer endpoint"),
                }
                .to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let temp = tempfile::tempdir().unwrap();
        let server = server(&url);
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(1))
            .build()
            .unwrap();
        let current = poll(&client, &server, &identity(), "/owned").await.unwrap();
        assert_eq!(current.snapshot.pending_attention.len(), 2);
        assert_eq!(
            current.snapshot.outcome.unwrap().kind,
            OutcomeKind::Completed
        );
        assert_eq!(observed.lock().unwrap().len(), 7);
        moving.store(true, std::sync::atomic::Ordering::SeqCst);
        let raced = poll(&client, &server, &identity(), "/owned").await;
        assert!(raced.is_none(), "it started working while it was read");
        moving.store(false, std::sync::atomic::Ordering::SeqCst);
        native.lock().unwrap()["data"]["location"]["directory"] = "/foreign".into();
        assert!(
            poll(&client, &server, &identity(), "/owned")
                .await
                .is_none()
        );
        *native.lock().unwrap() = info();
        let (args, environment) = launch(&url);
        let prepared = prepare(
            temp.path().to_str().unwrap(),
            "agent",
            Some("worktree".into()),
            "ses_owned",
            &args,
            &environment,
        )
        .unwrap();
        let states = super::super::SignalStates::default();
        let (exit_tx, exit_rx) = tokio::sync::watch::channel(None);
        prepared.activate(&states, "project", "/owned", 777, exit_rx, Arc::default());
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let current = states
                    .lock()
                    .unwrap()
                    .get("agent")
                    .and_then(|s| s.snapshot());
                if current.is_some_and(|s| s.pending_attention.len() == 2) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        exit_tx.send(Some(0)).unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let state = states
                    .lock()
                    .unwrap()
                    .get("agent")
                    .and_then(|s| s.snapshot());
                if state.is_some_and(|s| s.observation.state == ObservationState::ProcessDead) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        task.abort();
        let _ = task.await;
    }
    #[test]
    fn given_native_opencode_snapshot_should_project_actual_execution_and_terminal_outcomes() {
        let empty = json!({"data":[]});
        let active = json!({"data":{"ses_owned":{"type":"running"}}});
        let running =
            snapshot(&identity(), "/owned", &info(), &active, &empty, &empty, 100).unwrap();
        assert_eq!(running.activity, SignalActivity::Working);
        assert!(
            running.outcome.is_none(),
            "Old outcome must not reappear during a new execution"
        );
        for (native, expected) in [
            ("succeeded", OutcomeKind::Completed),
            ("failed", OutcomeKind::Errored),
            ("interrupted", OutcomeKind::Interrupted),
        ] {
            let mut session = info();
            session["data"]["outcome"] = native.into();
            let idle = snapshot(
                &identity(),
                "/owned",
                &session,
                &json!({"data":{}}),
                &empty,
                &empty,
                101,
            )
            .unwrap();
            assert_eq!(idle.activity, SignalActivity::Idle);
            assert_eq!(idle.outcome.unwrap().kind, expected);
        }
    }
    #[test]
    fn given_native_pending_lists_should_keep_exact_permission_and_question_ids_and_remove_resolved_requests()
     {
        let permissions = json!({"data":[{"id":"perm_one","sessionID":"ses_owned"}]});
        let forms = json!({"data":[{"id":"form_one","sessionID":"ses_owned"}]});
        let active = json!({"data":{"ses_owned":{"type":"running"}}});
        let pending = snapshot(
            &identity(),
            "/owned",
            &info(),
            &active,
            &permissions,
            &forms,
            100,
        )
        .unwrap();
        assert_eq!(pending.pending_attention.len(), 2);
        assert_eq!(pending.pending_attention[0].kind, AttentionKind::Permission);
        assert_eq!(pending.pending_attention[1].kind, AttentionKind::Question);
        assert_eq!(pending.pending_attention[1].request_id, "form_one");
        let cleared = snapshot(
            &identity(),
            "/owned",
            &info(),
            &active,
            &json!({"data":[]}),
            &json!({"data":[]}),
            101,
        )
        .unwrap();
        assert!(cleared.pending_attention.is_empty());
        assert!(
            pending
                .pending_attention
                .iter()
                .all(|r| !r.actionability.macos && !r.actionability.ios)
        );
    }
    #[test]
    fn given_foreign_child_or_malformed_snapshots_should_refuse_to_attribute_them_to_owned_root() {
        let empty = json!({"data":[]});
        let inactive = json!({"data":{}});
        for field in ["id", "parentID", "location"] {
            let mut session = info();
            session["data"][field] = match field {
                "location" => json!({"directory":"/other"}),
                _ => json!("foreign"),
            };
            assert!(
                snapshot(
                    &identity(),
                    "/owned",
                    &session,
                    &inactive,
                    &empty,
                    &empty,
                    100
                )
                .is_none()
            );
        }
        assert!(
            snapshot(
                &identity(),
                "/owned",
                &info(),
                &inactive,
                &json!({"data":[{"id":"wrong","sessionID":"foreign"}]}),
                &empty,
                100
            )
            .is_none()
        );
        assert!(
            snapshot(
                &identity(),
                "/owned",
                &info(),
                &inactive,
                &json!({"data":null}),
                &empty,
                100
            )
            .is_none()
        );
    }
    #[tokio::test]
    #[ignore = "requires sandbox native OpenCode probe context"]
    async fn native_interactive_observer_probe() {
        let path =
            std::env::var("PUREPOINT_OPENCODE_PROBE_CONTEXT").expect("sandbox context required");
        let context: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let cwd = context["cwd"].as_str().unwrap();
        let env: Vec<(String, String)> = serde_json::from_value(context["env"].clone()).unwrap();
        let args: Vec<String> = serde_json::from_value(context["args"].clone()).unwrap();
        let prepared = prepare(
            cwd,
            "probe",
            None,
            context["session"].as_str().unwrap(),
            &args,
            &env,
        )
        .unwrap();
        let states = Arc::new(Mutex::new(HashMap::new()));
        let (tx, rx) = tokio::sync::watch::channel(None);
        prepared.activate(
            &states,
            cwd,
            cwd,
            context["pid"].as_u64().unwrap() as u32,
            rx,
            Arc::default(),
        );
        let mut captures = Vec::new();
        for _ in 0..300 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if let Some(snapshot) = states
                .lock()
                .unwrap()
                .get("probe")
                .and_then(|s| s.snapshot())
            {
                captures.push(snapshot);
            }
        }
        tx.send(Some(0)).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(
            states
                .lock()
                .unwrap()
                .get("probe")
                .unwrap()
                .snapshot()
                .unwrap()
                .observation
                .state,
            ObservationState::ProcessDead
        );
        std::fs::write(
            Path::new(&path).with_file_name("observer-captures.json"),
            serde_json::to_vec(&captures).unwrap(),
        )
        .unwrap();
        let current: Vec<_> = captures
            .iter()
            .filter(|s| s.is_current(s.observation.last_received_at_ms.unwrap()))
            .collect();
        assert!(
            current
                .iter()
                .any(|s| s.activity == SignalActivity::Working)
        );
        let expected = context["expected"].as_str().unwrap();
        if expected == "error" {
            assert!(current.iter().any(|s| {
                s.outcome
                    .as_ref()
                    .is_some_and(|o| o.kind == OutcomeKind::Errored)
            }));
        } else {
            if expected != "completion" {
                let kind = if expected == "question" {
                    AttentionKind::Question
                } else {
                    AttentionKind::Permission
                };
                assert!(
                    current
                        .iter()
                        .any(|s| s.pending_attention.iter().any(|p| p.kind == kind))
                );
            }
            assert!(current.iter().any(|s| {
                s.pending_attention.is_empty()
                    && s.outcome
                        .as_ref()
                        .is_some_and(|o| o.kind == OutcomeKind::Completed)
            }));
        }
    }
}
