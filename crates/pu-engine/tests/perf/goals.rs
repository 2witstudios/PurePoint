//! One scenario per goal. Each starts its own daemon in its own temp HOME so
//! goals cannot slow each other down, runs one discarded warm-up iteration,
//! then times `ctx.runs` iterations from the client's side of the socket.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pu_core::protocol::{KillTarget, Request, Response, SuspendTarget};
use pu_core::types::AgentStatus;

use super::daemon::{self, Daemon, Result, alive, make_repo, root, submits, wait_for, wait_ready};
use super::report::PerfEvent;

#[derive(Clone)]
pub struct Ctx {
    pub runs: usize,
    pub events: Arc<Mutex<Vec<PerfEvent>>>,
}

/// Which goals each scenario measures, in report order.
pub const SCENARIOS: &[(&str, &[&str])] = &[
    ("AG-2", &["AG-2"]),
    ("AG-3", &["AG-3"]),
    ("AG-4", &["AG-4"]),
    ("AG-5", &["AG-5 send", "AG-5 status", "AG-5 logs"]),
    ("AG-6", &["AG-6"]),
    ("AG-7", &["AG-7"]),
    ("AG-8", &["AG-8", "AG-8 reads", "AG-8 builds", "AG-8 burst"]),
    ("LAUNCH-3", &["LAUNCH-3"]),
];

/// Samples per goal, in the order [`SCENARIOS`] lists them.
pub type Samples = Vec<Vec<f64>>;

pub async fn run(scenario: &str, ctx: Ctx) -> Result<Samples> {
    match scenario {
        "AG-2" => ag2(&ctx).await,
        "AG-3" => ag3(&ctx).await,
        "AG-4" => ag4(&ctx).await,
        "AG-5" => ag5(&ctx).await,
        "AG-6" => ag6(&ctx).await,
        "AG-7" => ag7(&ctx).await,
        "AG-8" => ag8(&ctx).await,
        "LAUNCH-3" => launch3(&ctx).await,
        other => Err(format!("unknown scenario {other}")),
    }
}

/// A temp HOME with canonical paths (macOS's /var is a symlink, and the
/// engine canonicalizes project roots).
struct Home {
    _dir: tempfile::TempDir,
    path: PathBuf,
}

impl Home {
    fn new() -> Result<Self> {
        let dir = tempfile::TempDir::new().map_err(|e| e.to_string())?;
        let path =
            pu_core::canon::CanonicalPath::canonical(dir.path()).map_err(|e| e.to_string())?;
        Ok(Self { _dir: dir, path })
    }

    async fn project(&self, daemon: &Daemon, name: &str) -> Result<PathBuf> {
        self.project_with(daemon, name, &[]).await
    }

    /// [`Self::project`], whose fake agents take `knobs` (see `fake_tui.py`).
    async fn project_with(&self, daemon: &Daemon, name: &str, knobs: &[&str]) -> Result<PathBuf> {
        let project = self.path.join(name);
        make_repo(&project)?;
        daemon.init_with(&project, knobs).await?;
        Ok(project)
    }
}

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

/// ASCII words of exactly `len` bytes, unique per `seed`, ending in a letter.
fn prompt(seed: usize, len: usize) -> String {
    let mut text = String::with_capacity(len + 64);
    let mut word = 0;
    while text.len() < len {
        text.push_str(&format!("run{seed} word{word} lorem ipsum dolor "));
        word += 1;
    }
    text.truncate(len - 1);
    text.push('z');
    text
}

async fn pids(daemon: &Daemon, project: &Path) -> Result<Vec<(String, u32)>> {
    match daemon
        .request(&Request::Status {
            project_root: root(project),
            agent_id: None,
        })
        .await?
    {
        Response::StatusReport { agents, worktrees } => Ok(agents
            .into_iter()
            .map(|a| (a.id, a.pid))
            .chain(
                worktrees
                    .into_iter()
                    .flat_map(|w| w.agents.into_values().map(|a| (a.id, a.pid))),
            )
            .filter_map(|(id, pid)| Some((id, pid?)))
            .collect()),
        other => Err(format!("status: unexpected {other:?}")),
    }
}

async fn kill_all(daemon: &Daemon, project: &Path) -> Result<()> {
    daemon
        .request(&Request::Kill {
            project_root: root(project),
            target: KillTarget::All,
            exclude: vec![],
        })
        .await
        .map(drop)
}

/// AG-2: spawn request → worktree created and PTY started (no prompt, so the
/// reply comes as soon as both exist).
async fn ag2(ctx: &Ctx) -> Result<Samples> {
    let home = Home::new()?;
    let d = Daemon::start(&home.path, ctx.events.clone()).await?;
    let p = home.project(&d, "ag2").await?;
    let mut samples = Vec::new();
    for i in 0..=ctx.runs {
        let t = Instant::now();
        let (agent, worktree) = d.spawn(&p, Some(&format!("ag2-{i}")), "").await?;
        let elapsed = ms(t);
        let worktree = worktree.ok_or("worktree spawn returned no worktree")?;
        if !worktree_path(&p, &worktree)?.is_dir() {
            return Err(format!("worktree {worktree} missing after spawn"));
        }
        wait_ready(&p, &agent).await?;
        if i > 0 {
            samples.push(elapsed);
        }
        d.delete_worktree(&p, &worktree).await?;
    }
    d.shutdown().await?;
    Ok(vec![samples])
}

/// The fake drawn like Claude Code 2.1.337's input box: a read of more than
/// 300 characters becomes a paste placeholder (measured: 256 bytes per read
/// typed, 300 pasted), each read takes 5ms to render (real Claude typed a
/// 4KB prompt as 32 echoed 128-byte writes in 123ms, under 4ms each, on the
/// measuring machine), and a long prompt scrolls inside a 10-row box under
/// `↑ N more`.
const CLAUDE_LIKE: &[&str] = &[
    "PASTE_THRESHOLD=300",
    "RENDER_DELAY_MS=5",
    "BOX_ROWS=10",
    "DRAW_PER_READ=1",
];

/// AG-3: with the input box ready, `pu send` a 4KB prompt; the reply comes
/// once the engine has seen it submitted. Every character must arrive. The
/// fake renders like Claude Code ([`CLAUDE_LIKE`]).
async fn ag3(ctx: &Ctx) -> Result<Samples> {
    let home = Home::new()?;
    let d = Daemon::start(&home.path, ctx.events.clone()).await?;
    let p = home.project_with(&d, "ag3", CLAUDE_LIKE).await?;
    let (agent, _) = d.spawn(&p, None, "").await?;
    wait_ready(&p, &agent).await?;
    let mut samples = Vec::new();
    for i in 0..=ctx.runs {
        let text = prompt(i, 4096);
        // Start from a ready box as the engine defines it: drawn, empty and
        // quiet for its settle time since the previous submit's redraw, so
        // the interval is typing and submitting, not the readiness wait.
        let settle = pu_engine::delivery::DeliveryOptions::default().ready_settle;
        tokio::time::sleep(settle + Duration::from_millis(50)).await;
        let t = Instant::now();
        d.request(&Request::Input {
            agent_id: agent.clone(),
            data: text.clone().into_bytes(),
            submit: true,
            cancel_on_disconnect: false,
        })
        .await?;
        let elapsed = ms(t);
        if submits(&p, &agent).last() != Some(&text) {
            return Err(format!(
                "run {i}: the fake did not receive the full 4KB prompt"
            ));
        }
        if i > 0 {
            samples.push(elapsed);
        }
    }
    kill_all(&d, &p).await?;
    d.shutdown().await?;
    Ok(vec![samples])
}

/// AG-4: a swarm of five agents in one worktree (`RunSwarm`), until every
/// prompt is delivered; divided by one worktree spawn with a prompt, timed in
/// the same iteration.
async fn ag4(ctx: &Ctx) -> Result<Samples> {
    const PROMPT_BYTES: usize = 200;
    let home = Home::new()?;
    let d = Daemon::start(&home.path, ctx.events.clone()).await?;
    let p = home.project(&d, "ag4").await?;
    let mut samples = Vec::new();
    for i in 0..=ctx.runs {
        let text = prompt(i, PROMPT_BYTES);
        let swarm_name = format!("ag4-{i}");
        for request in [
            serde_json::json!({"type": "save_agent_def", "project_root": root(&p),
                "name": swarm_name, "agent_type": "claude", "inline_prompt": text,
                "scope": "local"}),
            serde_json::json!({"type": "save_swarm_def", "project_root": root(&p),
                "name": swarm_name, "worktree_count": 1, "scope": "local",
                "roster": [{"role": "builder", "agent_def": swarm_name, "quantity": 5}]}),
        ] {
            d.request(&serde_json::from_value(request).map_err(|e| e.to_string())?)
                .await?;
        }

        let t = Instant::now();
        let (one, one_worktree) = d.spawn(&p, Some(&format!("ag4-{i}-solo")), &text).await?;
        let single = ms(t);

        let t = Instant::now();
        let reply = d
            .request(&Request::RunSwarm {
                project_root: root(&p),
                swarm_name: swarm_name.clone(),
                vars: Default::default(),
                base_commit: None,
            })
            .await?;
        let swarm = ms(t);

        let Response::RunSwarmResult { spawned_agents } = reply else {
            return Err(format!("run {i}: swarm: unexpected {reply:?}"));
        };
        if spawned_agents.len() != 5 {
            return Err(format!("run {i}: swarm spawned {spawned_agents:?}"));
        }
        for agent in spawned_agents.iter().chain([&one]) {
            // The fake is a wrapper command, so the engine follows the task
            // with its workspace-context pointer (`terminal_prompt`): one
            // submit that starts with the task. A duplicate is two submits,
            // a drop none.
            let got = submits(&p, agent);
            if got.len() != 1 || !got[0].starts_with(&text) {
                return Err(format!(
                    "run {i}: {agent} did not get its prompt exactly once: {got:?}"
                ));
            }
        }
        if i > 0 {
            samples.push(swarm / single);
        }
        let manifest = pu_core::manifest::read_manifest(&p).map_err(|e| e.to_string())?;
        let crew = manifest
            .worktrees
            .values()
            .find(|wt| wt.agents.contains_key(&spawned_agents[0]))
            .ok_or("no swarm worktree")?
            .id
            .clone();
        for worktree in [one_worktree.ok_or("no worktree")?, crew] {
            d.delete_worktree(&p, &worktree).await?;
        }
    }
    d.shutdown().await?;
    Ok(vec![samples])
}

/// AG-5: targeted commands by agent ID alone (no project), as the CLI sends
/// them, with 20 registered projects each running one agent. `send` is the
/// CLI's two requests (chat probe, then the keystrokes with `--no-enter`) so
/// the number is lookup and routing; typing a whole prompt is AG-3.
async fn ag5(ctx: &Ctx) -> Result<Samples> {
    let home = Home::new()?;
    let d = Daemon::start(&home.path, ctx.events.clone()).await?;
    let mut target = None;
    for n in 0..20 {
        let p = home.project(&d, &format!("ag5-{n:02}")).await?;
        let (agent, _) = d.spawn(&p, None, "").await?;
        target = Some((p, agent));
    }
    let (p, agent) = target.expect("20 projects");
    wait_ready(&p, &agent).await?;

    let (mut send, mut status, mut logs) = (Vec::new(), Vec::new(), Vec::new());
    for i in 0..=ctx.runs {
        let t = Instant::now();
        let probe: Request = serde_json::from_value(serde_json::json!({
            "type": "conversation_submit",
            "agent_id": agent,
            "request_id": format!("perf-{i}"),
            "text": "x",
            "follow_up": true,
        }))
        .map_err(|e| e.to_string())?;
        match d.request(&probe).await {
            Err(e) if e.starts_with("NOT_A_CHAT") || e.starts_with("AGENT_NOT_FOUND") => {}
            other => return Err(format!("chat probe: unexpected {other:?}")),
        }
        d.request(&Request::Input {
            agent_id: agent.clone(),
            data: b"x".to_vec(),
            submit: false,
            cancel_on_disconnect: false,
        })
        .await?;
        let s = ms(t);

        let t = Instant::now();
        match d
            .request(&Request::Status {
                project_root: String::new(),
                agent_id: Some(agent.clone()),
            })
            .await?
        {
            Response::AgentStatus(report) if report.id == agent => {}
            other => return Err(format!("status <id>: unexpected {other:?}")),
        }
        let st = ms(t);

        let t = Instant::now();
        match d
            .request(&Request::Logs {
                agent_id: agent.clone(),
                tail: 500,
            })
            .await?
        {
            Response::LogsResult { .. } => {}
            other => return Err(format!("logs <id>: unexpected {other:?}")),
        }
        let l = ms(t);

        if i > 0 {
            send.push(s);
            status.push(st);
            logs.push(l);
        }
    }
    for n in 0..20 {
        kill_all(&d, &home.path.join(format!("ag5-{n:02}"))).await?;
    }
    d.shutdown().await?;
    Ok(vec![send, status, logs])
}

/// AG-6: kill five running agents in one request, until the reply is in and
/// every process is gone.
async fn ag6(ctx: &Ctx) -> Result<Samples> {
    let home = Home::new()?;
    let d = Daemon::start(&home.path, ctx.events.clone()).await?;
    let p = home.project(&d, "ag6").await?;
    let mut samples = Vec::new();
    for i in 0..=ctx.runs {
        for _ in 0..5 {
            let (agent, _) = d.spawn(&p, None, "").await?;
            wait_ready(&p, &agent).await?;
        }
        let live = pids(&d, &p).await?;
        if live.len() != 5 {
            return Err(format!("expected 5 live agents, found {}", live.len()));
        }
        let t = Instant::now();
        let reply = d
            .request(&Request::Kill {
                project_root: root(&p),
                target: KillTarget::All,
                exclude: vec![],
            })
            .await?;
        let Response::KillResult { killed, .. } = reply else {
            return Err(format!("kill: unexpected {reply:?}"));
        };
        if killed.len() != 5 {
            return Err(format!("kill reported {} of 5 agents", killed.len()));
        }
        wait_for(Duration::from_secs(10), || {
            live.iter().all(|(_, pid)| !alive(*pid))
        })
        .await
        .map_err(|_| "agents still running 10s after kill".to_string())?;
        if i > 0 {
            samples.push(ms(t));
        }
    }
    d.shutdown().await?;
    Ok(vec![samples])
}

/// Bytes and file count AG-7 puts in the worktree's `target/`.
const AG7_FILES: usize = 10_000;
const AG7_FILE_BYTES: usize = 20 * 1024;

fn fill_target(worktree: &Path) -> Result<()> {
    let chunk = vec![b'x'; AG7_FILE_BYTES];
    for n in 0..AG7_FILES {
        let dir = worktree.join(format!("target/debug/deps/d{:03}", n % 100));
        if n < 100 {
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(dir.join(format!("f{n}.o")), &chunk).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// AG-7: delete a worktree holding 200MB of small build files, until the
/// command returns and the worktree is gone from where it was.
async fn ag7(ctx: &Ctx) -> Result<Samples> {
    let home = Home::new()?;
    let d = Daemon::start(&home.path, ctx.events.clone()).await?;
    let p = home.project(&d, "ag7").await?;
    let mut samples = Vec::new();
    for i in 0..=ctx.runs {
        let reply = d
            .request(&Request::CreateWorktree {
                project_root: root(&p),
                name: Some(format!("ag7-{i}")),
                base: None,
                fetch_base: false,
                allow_local_base: false,
                base_commit: None,
            })
            .await?;
        let Response::CreateWorktreeResult { worktree_id, .. } = reply else {
            return Err(format!("create worktree: unexpected {reply:?}"));
        };
        let path = worktree_path(&p, &worktree_id)?;
        let filled = path.clone();
        tokio::task::spawn_blocking(move || fill_target(&filled))
            .await
            .map_err(|e| e.to_string())??;
        let t = Instant::now();
        d.delete_worktree(&p, &worktree_id).await?;
        let elapsed = ms(t);
        if path.exists() {
            return Err(format!("{} still exists after delete", path.display()));
        }
        if i > 0 {
            samples.push(elapsed);
        }
        // The files are deleted in the background after the reply. Let that
        // finish, untimed, before the next iteration: a user does not delete
        // worktrees back to back, and a 200MB removal still running would
        // stall the next delete's manifest fsync (F_FULLFSYNC on macOS).
        wait_for_empty_trash(&trash_beside(&path)).await?;
    }
    d.shutdown().await?;
    Ok(vec![samples])
}

/// Where the daemon put worktree `id`: its manifest path. The daemon runs
/// under a temp HOME, so this process cannot work the path out itself.
fn worktree_path(project: &Path, id: &str) -> Result<PathBuf> {
    let manifest = pu_core::manifest::read_manifest(project).map_err(|e| e.to_string())?;
    manifest
        .worktrees
        .get(id)
        .map(|wt| PathBuf::from(&wt.path))
        .ok_or_else(|| format!("worktree {id} is not in the manifest"))
}

/// The trash of the worktree home `worktree` is in.
fn trash_beside(worktree: &Path) -> PathBuf {
    worktree
        .parent()
        .map_or_else(PathBuf::new, |home| home.join(".trash"))
}

/// Wait until the worktree `trash` holds nothing but its `.gitignore`.
async fn wait_for_empty_trash(trash: &Path) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let left = std::fs::read_dir(trash)
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|e| e.file_name() != ".gitignore")
                    .count()
            })
            .unwrap_or(0);
        if left == 0 {
            return Ok(());
        }
        if Instant::now() > deadline {
            return Err(format!("{} still holds {left} entries", trash.display()));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// AG-8: an agent dies (SIGKILL from outside, so the engine learns of it the
/// way it learns of any exit) until all three status subscribers have an
/// event showing it stopped; how many times the manifest was read, and how
/// many status builds it took, until the first of them saw it. Then a burst:
/// ten renames sent within 50ms, each a state change, and the status builds
/// they cost against what coalescing allows: one at the first change, plus
/// one per 50ms window the changes took to land.
async fn ag8(ctx: &Ctx) -> Result<Samples> {
    const SUBSCRIBERS: usize = 3;
    const BURST: u32 = 10;
    const BURST_SPACING: Duration = Duration::from_millis(5);
    // The engine's status coalescing window (`engine::status_feed`).
    const STATUS_COALESCE_MS: f64 = 50.0;
    let home = Home::new()?;
    let d = Daemon::start(&home.path, ctx.events.clone()).await?;
    let p = home.project(&d, "ag8").await?;
    let (mut latency, mut reads, mut builds, mut burst_builds) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for i in 0..=ctx.runs {
        let (agent, _) = d.spawn(&p, None, "").await?;
        wait_ready(&p, &agent).await?;
        let pid = pids(&d, &p)
            .await?
            .into_iter()
            .find_map(|(id, pid)| (id == agent).then_some(pid))
            .ok_or("agent has no pid")?;
        let mut subscribers = Vec::new();
        for _ in 0..SUBSCRIBERS {
            subscribers.push(d.subscribe_status(&p).await?);
        }
        // Let the spawn's own writes and pushes finish before the change.
        tokio::time::sleep(Duration::from_millis(300)).await;

        let from_us = pu_engine::perf::unix_micros();
        let t = Instant::now();
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        let seen = futures_join_all(subscribers.iter_mut().map(|s| {
            let agent = agent.clone();
            async move {
                loop {
                    if let Response::StatusEvent { agents, .. } = s.next().await? {
                        let running = agents
                            .iter()
                            .any(|a| a.id == agent && a.status == AgentStatus::Running);
                        if !running {
                            return Ok::<_, String>(Instant::now());
                        }
                    }
                }
            }
        }))
        .await;
        let (mut first, mut last) = (None::<Instant>, t);
        for at in seen {
            let at = at?;
            first = Some(first.map_or(at, |f| f.min(at)));
            last = last.max(at);
        }
        let elapsed = last.duration_since(t).as_secs_f64() * 1000.0;
        // The reads and builds the change took to reach the subscribers: those
        // before the first one saw it (they all get the same event). An exit
        // pushes once more after its manifest write, a coalescing window later
        // by design; a subscriber slow to read must not count that one too
        // (MESH-ISSUE.55).
        let delivered = first.unwrap_or(last).duration_since(t);
        let to_us = from_us + delivered.as_micros() as u64;
        // Stderr can trail the socket; wait for the window's events to land.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let events = d.events();
        let read_count = count_ended(&events, "manifest_read", from_us, to_us);
        let build_count = count_started(&events, "status_fanout", from_us, to_us);

        // The burst, while the same three subscribers listen.
        let burst_from = pu_engine::perf::unix_micros();
        let burst_start = tokio::time::Instant::now();
        let renamed = futures_join_all((0..BURST).map(|n| {
            let request = Request::Rename {
                project_root: root(&p),
                agent_id: agent.clone(),
                name: format!("ag8-{i}-{n}"),
            };
            let d = &d;
            async move {
                tokio::time::sleep_until(burst_start + BURST_SPACING * n).await;
                d.request(&request).await
            }
        }))
        .await;
        for reply in renamed {
            reply?;
        }
        // Long enough for any trailing build to start and be logged.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let burst_to = pu_engine::perf::unix_micros();
        let events = d.events();
        let burst_count = count_started(&events, "status_fanout", burst_from, burst_to);
        // Each rename is one fsync'd manifest write, so the ten changes land
        // over however long the disk takes. The feed may build once at the
        // first change and once per coalescing window after it.
        let landed: Vec<u64> = events
            .iter()
            .filter(|e| e.op == "manifest_write" && (burst_from..=burst_to).contains(&e.at_us))
            .map(|e| e.at_us)
            .collect();
        if landed.len() != BURST as usize {
            return Err(format!(
                "burst: {} manifest writes, expected {BURST}",
                landed.len()
            ));
        }
        let span_ms = (landed.iter().max().unwrap() - landed.iter().min().unwrap()) as f64 / 1000.0;
        let allowed = 1.0 + (span_ms / STATUS_COALESCE_MS).ceil();
        drop(subscribers);
        if i > 0 {
            latency.push(elapsed);
            reads.push(read_count as f64);
            builds.push(build_count as f64);
            burst_builds.push(burst_count as f64 / allowed);
        }
        d.request(&Request::Kill {
            project_root: root(&p),
            target: KillTarget::Agent(agent),
            exclude: vec![],
        })
        .await?;
    }
    d.shutdown().await?;
    Ok(vec![latency, reads, builds, burst_builds])
}

/// Daemon events named `op` that ended within `from_us..=to_us`.
fn count_ended(events: &[PerfEvent], op: &str, from_us: u64, to_us: u64) -> usize {
    events
        .iter()
        .filter(|e| e.op == op && (from_us..=to_us).contains(&e.at_us))
        .count()
}

/// Daemon spans named `op` that started within `from_us..=to_us`.
fn count_started(events: &[PerfEvent], op: &str, from_us: u64, to_us: u64) -> usize {
    events
        .iter()
        .filter(|e| e.op == op && (from_us..=to_us).contains(&e.at_us.saturating_sub(e.elapsed_us)))
        .count()
}

/// Size of the Claude transcript each LAUNCH-3 agent resumes. The audit found
/// 214 local transcripts totalling 248MB (mean 1.2MB, largest 18MB); agents
/// worth resuming have run a while, so this sits above the mean.
const TRANSCRIPT_BYTES: usize = 4 * 1024 * 1024;

/// Writes a well-formed Claude transcript for the agent's session where
/// Claude keeps it, so resume pays its transcript repair scan as it would.
fn seed_transcript(home: &Path, project: &Path, agent: &str) -> Result<()> {
    let manifest = pu_core::manifest::read_manifest(project).map_err(|e| e.to_string())?;
    let session = match manifest.find_agent(agent) {
        Some(pu_core::types::AgentLocation::Root(a)) => a.session_id.clone(),
        _ => None,
    }
    .ok_or_else(|| format!("{agent} has no Claude session id"))?;
    let escaped: String = root(project)
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let dir = home.join(".claude/projects").join(escaped);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut text = String::with_capacity(TRANSCRIPT_BYTES + 2048);
    let mut parent = serde_json::Value::Null;
    let mut n = 0;
    while text.len() < TRANSCRIPT_BYTES {
        let uuid = format!("00000000-0000-4000-8000-{n:012}");
        let role = if n % 2 == 0 { "user" } else { "assistant" };
        let line = serde_json::json!({
            "parentUuid": parent,
            "uuid": uuid,
            "sessionId": session,
            "type": role,
            "message": { "role": role, "content": prompt(n, 900) },
        });
        text.push_str(&line.to_string());
        text.push('\n');
        parent = serde_json::Value::String(uuid);
        n += 1;
    }
    std::fs::write(dir.join(format!("{session}.jsonl")), text).map_err(|e| e.to_string())
}

/// LAUNCH-3: 5 suspended agents in 3 projects, each with a 4MB transcript;
/// from starting a cold engine until each is running again, doing what the
/// app does at launch: per project a status, then a resume for every
/// suspended agent, all at once. The daemon's login-shell probe runs with the
/// temp HOME's empty profile, so a real user's shell startup is not included.
async fn launch3(ctx: &Ctx) -> Result<Samples> {
    let home = Home::new()?;
    let d = Daemon::start(&home.path, ctx.events.clone()).await?;
    let mut agents: Vec<(PathBuf, String)> = Vec::new();
    let mut projects = Vec::new();
    for (n, count) in [2, 2, 1].into_iter().enumerate() {
        let p = home.project(&d, &format!("launch3-{n}")).await?;
        for _ in 0..count {
            let (agent, _) = d.spawn(&p, None, "").await?;
            wait_ready(&p, &agent).await?;
            seed_transcript(&home.path, &p, &agent)?;
            agents.push((p.clone(), agent));
        }
        projects.push(p);
    }
    let mut d = Some(d);
    let mut samples = Vec::new();
    for i in 0..=ctx.runs {
        // Quit: suspend everything, stop the daemon.
        let running = d.take().expect("daemon running");
        for p in &projects {
            running
                .request(&Request::Suspend {
                    project_root: root(p),
                    target: SuspendTarget::All,
                })
                .await?;
        }
        running.shutdown().await?;
        for (p, agent) in &agents {
            std::fs::remove_file(daemon::perf_dir(p).join(format!("{agent}.ready"))).ok();
        }

        // Launch.
        let t = Instant::now();
        let started = Daemon::start(&home.path, ctx.events.clone()).await?;
        let resumed = futures_join_all(projects.iter().map(|p| {
            let started = &started;
            let mine: Vec<&String> = agents
                .iter()
                .filter(|(q, _)| q == p)
                .map(|(_, a)| a)
                .collect();
            async move {
                started
                    .request(&Request::Status {
                        project_root: root(p),
                        agent_id: None,
                    })
                    .await?;
                let replies = futures_join_all(mine.into_iter().map(|agent| async move {
                    started
                        .request(&Request::Resume {
                            project_root: root(p),
                            agent_id: agent.clone(),
                            op_id: None,
                        })
                        .await
                }))
                .await;
                for reply in replies {
                    match reply? {
                        Response::ResumeResult {
                            status: AgentStatus::Running,
                            ..
                        } => {}
                        other => return Err(format!("resume: unexpected {other:?}")),
                    }
                }
                Ok::<_, String>(())
            }
        }))
        .await;
        let elapsed = ms(t);
        for r in resumed {
            r?;
        }
        for (p, agent) in &agents {
            wait_ready(p, agent).await?;
        }
        if i > 0 {
            samples.push(elapsed);
        }
        d = Some(started);
    }
    let last = d.expect("daemon running");
    for p in &projects {
        kill_all(&last, p).await?;
    }
    last.shutdown().await?;
    Ok(vec![samples])
}

/// Runs futures concurrently on this task, in order of the results.
async fn futures_join_all<F: std::future::Future>(
    futures: impl IntoIterator<Item = F>,
) -> Vec<F::Output> {
    let mut pinned: Vec<_> = futures.into_iter().map(Box::pin).collect();
    let mut outputs: Vec<Option<F::Output>> = pinned.iter().map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut pending = false;
        for (future, output) in pinned.iter_mut().zip(outputs.iter_mut()) {
            if output.is_none() {
                match future.as_mut().poll(cx) {
                    std::task::Poll::Ready(value) => *output = Some(value),
                    std::task::Poll::Pending => pending = true,
                }
            }
        }
        if pending {
            std::task::Poll::Pending
        } else {
            std::task::Poll::Ready(())
        }
    })
    .await;
    outputs
        .into_iter()
        .map(|o| o.expect("polled to completion"))
        .collect()
}
