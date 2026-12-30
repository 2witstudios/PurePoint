// No console (WINAPP-010): a console-subsystem daemon started from the Run
// value or by the app would open a window. Stderr is the handle the launcher
// passes, or `~/.pu/daemon.log` when there is none.
#![cfg_attr(windows, windows_subsystem = "windows")]
#![cfg_attr(all(windows, not(test)), deny(clippy::disallowed_methods))]
#![cfg_attr(any(not(windows), test), allow(clippy::disallowed_methods))]

use std::path::PathBuf;

use pu_core::paths;
use pu_engine::daemon_lifecycle;
use pu_engine::engine::Engine;
use pu_engine::ipc_server::IpcServer;

fn main() {
    // `pu-engine responsible-exec -- program args...`: start a chat host or
    // sidecar responsible for itself (C14 Rev 2.2.6). Before any runtime
    // starts: it only replaces itself with the program.
    #[cfg(target_os = "macos")]
    {
        let args: Vec<String> = std::env::args().collect();
        if args.get(1).map(String::as_str) == Some("responsible-exec") {
            let error = pu_engine::guardian::responsibility::responsible_exec(&args[2..]);
            eprintln!("pu-engine responsible-exec: {error}");
            std::process::exit(127);
        }
    }
    daemon_main();
}

fn daemon_main() {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(pu_engine::WORKER_STACK)
        .build()
        .expect("the daemon's runtime")
        .block_on(daemon_run());
}

async fn daemon_run() {
    // Parse args
    let args: Vec<String> = std::env::args().collect();
    // `pu-engine guardian ...`: the run guardian (C14), started by the daemon.
    #[cfg(unix)]
    if args.get(1).map(String::as_str) == Some("guardian") {
        let Some(guardian) = pu_engine::guardian::Args::parse(&args[1..]) else {
            eprintln!("usage: pu-engine guardian --daemon-pid N --database PATH --incarnation ID");
            std::process::exit(2);
        };
        // Its stderr is the daemon's log: sweep refusals are logged there.
        let _ = tracing_subscriber::fmt()
            .with_writer(std::io::stderr)
            .with_ansi(false)
            .try_init();
        pu_engine::guardian::run(&guardian);
        std::process::exit(0);
    }
    // Recorded before anything can replace the binary: a restart after an
    // update (C51) starts what is at this path now.
    let exe_at_start = std::env::current_exe().ok();
    // A replacement a restart started on Windows (C51) waits for the
    // daemon it replaces to let go of the socket.
    #[cfg(windows)]
    if let Some(pid) = args
        .windows(2)
        .find(|w| w[0] == "--after-pid")
        .and_then(|w| w[1].parse::<u32>().ok())
    {
        let _ =
            tokio::task::spawn_blocking(move || daemon_lifecycle::wait_for_process_exit(pid)).await;
    }
    let managed = args.contains(&"--managed".to_string());
    let socket_path = args
        .windows(2)
        .find(|w| w[0] == "--socket")
        .map(|w| PathBuf::from(&w[1]));
    // Exit when this process ends. The app passes its own pid. A test sets
    // PU_DAEMON_PARENT_PID to its own, which reaches a daemon it starts
    // however indirectly (git, a hook, `pu` auto-starting one under setsid),
    // so a test that is killed or times out leaves no daemon behind
    // (MESH-ISSUE.74).
    let parent_pid = args
        .windows(2)
        .find(|w| w[0] == "--parent-pid")
        .map(|w| ("--parent-pid", w[1].clone()))
        .or_else(|| {
            std::env::var("PU_DAEMON_PARENT_PID")
                .ok()
                .map(|pid| ("PU_DAEMON_PARENT_PID", pid))
        })
        .map(|(source, pid)| {
            pid.parse::<u32>().unwrap_or_else(|_| {
                eprintln!("invalid {source} {pid}");
                std::process::exit(1);
            })
        });

    let socket = socket_path.unwrap_or_else(|| {
        paths::daemon_socket_path().unwrap_or_else(|e| {
            eprintln!("failed to resolve socket path: {e}");
            std::process::exit(1);
        })
    });
    let pid_path = daemon_lifecycle::pid_path_for(&socket);

    // Survive the hangup of whatever session started us (an SSH login, a closed
    // terminal) from the very start; IpcServer::run keeps handling it. Tokio
    // never unregisters a handler, so dropping the stream here is fine.
    // Windows has no SIGHUP: a detached GUI-subsystem daemon has no console
    // whose closing could reach it.
    #[cfg(unix)]
    if let Err(e) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()) {
        eprintln!("failed to install SIGHUP handler: {e}");
    }

    #[cfg(windows)]
    daemon_lifecycle::ensure_stderr_log();

    // Setup tracing. `PU_PERF_LOG=1` adds the perf harness's timing events.
    {
        use tracing_subscriber::layer::SubscriberExt;
        use tracing_subscriber::util::SubscriberInitExt;
        tracing_subscriber::registry()
            .with(
                tracing_subscriber::fmt::layer()
                    .with_target(false)
                    .with_writer(std::io::stderr),
            )
            .with(pu_engine::perf::log_filter(
                pu_engine::perf::enabled_by_env(),
            ))
            .init();
    }

    let global_dir = paths::global_pu_dir().ok();
    if let Err(e) = daemon_lifecycle::prepare_socket_dir(&socket, global_dir.as_deref()) {
        eprintln!("failed to prepare socket directory: {e}");
        std::process::exit(1);
    }

    // One daemon per socket, in every mode. Binding unlinks the socket file, so
    // a second daemon (a racing app launch, or the CLI auto-starting one) would
    // steal the path and strand every agent the first one is running.
    let daemon_lock = match daemon_lifecycle::acquire_daemon_lock(&socket) {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            eprintln!(
                "pu-engine already running for {}; exiting",
                socket.display()
            );
            std::process::exit(0);
        }
        Err(e) => {
            eprintln!("failed to take daemon lock: {e}");
            std::process::exit(1);
        }
    };

    // Written in managed mode too, so the app can find and stop a daemon it
    // cannot reach over the socket.
    if let Err(e) = daemon_lifecycle::claim_pid_file(&pid_path) {
        eprintln!("failed to write PID file: {e}");
        std::process::exit(1);
    }

    // Whose home this is, and not a daemon beside it (tests, development).
    let owned_home = global_dir
        .as_deref()
        .filter(|dir| socket.parent() == Some(*dir));
    // The log is that of the daemon on the usual socket, whose lock this one then has.
    let usual = paths::daemon_socket_path().is_ok_and(|usual| usual == socket);
    if let (true, Ok(log)) = (usual, paths::daemon_log_path()) {
        match daemon_lifecycle::renew_log(&log) {
            Ok(true) => tracing::info!(
                "emptied the daemon's log once: an older version could write a tool's key into it"
            ),
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(%error, log = %log.display(), "the daemon's log isn't as it should be. One that an older version wrote can have a key in it that stood in a tool's address: replace such a key, and delete the file")
            }
        }
    }

    tracing::info!(pid = std::process::id(), socket = %socket.display(), managed, "starting pu-engine");

    // Apps launched by launchd get a 256-fd soft limit. Every agent holds PTY
    // fds and every client stream holds a socket, so raise it to the hard limit.
    daemon_lifecycle::raise_fd_limit();

    let registry_path = paths::project_registry_path(&socket);
    let engine = Engine::with_project_registry(registry_path.clone())
        .and_then(|engine| engine.with_chat_revisions(&registry_path))
        .unwrap_or_else(|e| {
            eprintln!("failed to initialize daemon state: {e}");
            std::process::exit(1);
        })
        .with_browser_profile_for(&socket)
        .with_simulators_for(&socket)
        .with_own_tools_for(&socket);
    let engine = match pu_engine::agent_tools::own_cli() {
        Ok(cli) => engine.with_agent_tools(pu_engine::agent_tools::AgentTools::new(&socket, cli)),
        Err(error) => {
            tracing::warn!(%error, "chats go without PurePoint's tools");
            engine
        }
    };
    // The default daemon owns this install's machine identity and enrols one if
    // it has none; a daemon on its own socket (tests, development) only uses an
    // existing one, unless PU_MACHINE_KEY asks for it.
    if let Some(state_dir) = socket.parent() {
        let enrol = global_dir.as_deref() == Some(state_dir)
            || std::env::var_os(pu_core::identity::BACKEND_ENV).is_some();
        match pu_core::identity::BackendChoice::from_env() {
            Ok(choice) => engine.init_machine_identity(state_dir, enrol.then_some(choice)),
            Err(error) => engine.machine_identity_failed(&error),
        }
        engine.init_agents_audit(state_dir);
        // This computer's mesh membership and the revocations in force.
        engine.init_mesh(state_dir);
        engine.take_over_starters();
        // The person's agent skills belong to the daemon that owns this home.
        if global_dir.as_deref() == Some(state_dir) {
            match pu_core::skills::SkillHome::from_env() {
                Ok(home) => engine.init_skills(home),
                Err(error) => tracing::warn!(%error, "no home folder for agent skills"),
            }
        }
    }
    // Before anything writes a manifest: that would drop the old fields.
    engine.migrate_all_triggers(owned_home).await;
    // Which runs disclaim macOS responsibility (C14 Rev 2.2.6), and the
    // trampoline chats and sidecars start through when they do.
    pu_engine::run_responsibility::set(pu_engine::run_responsibility::configured());
    #[cfg(target_os = "macos")]
    if let Ok(exe) = std::env::current_exe() {
        pu_engine::guardian::responsibility::set_trampoline(exe);
    }
    // Durable runs and operations (MESH-STATE). Runs an earlier daemon left
    // behind are settled before this one admits any request (C12).
    // Each socket has its own state (P0 gate C2), so a daemon on another
    // socket never settles this one's runs.
    {
        let state_dir = pu_engine::engine_state::state_dir_for_socket(&socket);
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from(&args[0]));
        match engine.init_engine_state_guarded(&state_dir, exe).await {
            Ok(report) if report.is_empty() => {}
            Ok(report) => tracing::info!(?report, "reconciled runs left by an earlier daemon"),
            Err(e) => {
                eprintln!("failed to open engine state: {e}");
                std::process::exit(1);
            }
        }
    }
    // How the update that restarted this daemon went (C51).
    engine.init_updates(&socket);
    // Revocations in force finish their side effects before any request.
    engine.replay_mesh_revocations().await;
    #[cfg(target_os = "macos")]
    engine.want_proof_of_the_app();
    #[cfg(windows)]
    engine.take_it_from_the_app_alone();
    let server = match IpcServer::bind(&socket, engine) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("failed to bind socket: {e}");
            std::process::exit(1);
        }
    };

    // OpenCode actions ACP cannot reach go through `opencode serve`.
    // Its sidecars are daemon-owned processes: the guardian kills them with
    // the daemon (C14 Rev 2.2.5).
    let opencode = pu_engine::opencode_route::OpencodeRoute::default();
    if let Some(state) = server.engine().engine_state() {
        opencode.sidecars().record_in(state.clone());
    }
    server
        .engine()
        .register_action_route("opencode", std::sync::Arc::new(opencode));

    server.engine().start_simulators();

    // The mesh listener, when this computer is in a mesh (C21).
    server.engine().start_mesh_edge();

    // Merge, install and link the agents' skills.
    server.engine().start_skills();

    // Start background reaper for dead sessions and orphaned channels
    server.engine().start_session_reaper();

    // Refresh managed Git hooks, convert old trigger files and let chats' triggers run
    server
        .engine()
        .start_project_upkeep(paths::global_pu_dir().ok());
    server.engine().start_chat_recovery();
    // Watch chats' pull requests through gh (TRIG-2)
    server.engine().start_pr_watch();
    // Delete the removed project channel's files
    server.engine().start_channel_removal();
    // Delete what Point Guard, its bridge and SSH machines left. Only the
    // daemon that owns this home does: a development daemon on its own socket
    // leaves it alone.
    if let Some(dir) = global_dir.filter(|dir| socket.parent() == Some(dir.as_path())) {
        server.engine().start_point_guard_removal(dir.clone());
        server.engine().start_point_guard_renaming(&dir);
        server.engine().start_ssh_removal(dir);
        #[cfg(target_os = "linux")]
        pu_engine::service_unit::start_update();
    }
    // After the SSH removal: its first look pushes the questions still open,
    // and a device registered over SSH must not get them.
    server.engine().start_push_dispatcher();
    // One browser profile for every project, from the one each had
    server.engine().start_browser_profile_adoption();
    // The first spawn should not wait on the login shell or agent probes.
    server.engine().start_probe_warmup();
    server.engine().start_terminal_naming();

    // Delete agent build caches nothing is using any more
    server.engine().start_build_cache_sweeper();

    // Finish deleting worktrees a previous daemon moved to the trash
    server.engine().start_trash_sweeper();

    // Remove worktrees a stopped daemon added but never published
    server.engine().start_orphan_worktree_sweep();

    // In managed mode, exit when the parent process (macOS app) dies.
    // Without this, the daemon outlives app restarts and stale binaries persist.
    // process::exit(0) skips Drop, so explicitly kill agent process groups first
    // — otherwise vitest/node workers and other grandchildren orphan to launchd.
    // Windows waits on the parent's process handle, so the daemon exits
    // within 2 s of the parent's death.
    #[cfg(windows)]
    if let Some(parent_pid) = parent_pid {
        let engine_for_cleanup = server.engine().clone();
        let pid_path_for_exit = pid_path.clone();
        let socket_for_exit = socket.clone();
        tokio::spawn(async move {
            let _ = tokio::task::spawn_blocking(move || {
                daemon_lifecycle::wait_for_process_exit(parent_pid)
            })
            .await;
            tracing::info!(parent_pid, "parent process died, shutting down daemon");
            engine_for_cleanup
                .shutdown(
                    std::time::Duration::from_millis(1500),
                    std::time::Duration::from_millis(500),
                )
                .await;
            daemon_lifecycle::cleanup_files(&pid_path_for_exit, &socket_for_exit);
            std::process::exit(0);
        });
    } else if managed {
        tracing::warn!("--managed without --parent-pid: the parent is not watched on Windows");
    }
    #[cfg(unix)]
    if managed || parent_pid.is_some() {
        let parent_pid_at_start = std::os::unix::process::parent_id();
        let engine_for_cleanup = server.engine().clone();
        let pid_path_for_exit = pid_path.clone();
        let socket_for_exit = socket.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                // On macOS, orphaned processes get reparented to PID 1 (launchd)
                let parent_gone = match parent_pid {
                    Some(pid) => !daemon_lifecycle::is_process_alive(pid),
                    None => std::os::unix::process::parent_id() != parent_pid_at_start,
                };
                if parent_gone {
                    tracing::info!("parent process died, shutting down managed daemon");
                    engine_for_cleanup
                        .shutdown(
                            std::time::Duration::from_secs(4),
                            std::time::Duration::from_secs(1),
                        )
                        .await;
                    daemon_lifecycle::cleanup_files(&pid_path_for_exit, &socket_for_exit);
                    std::process::exit(0);
                }
            }
        });
    }

    let engine = server.engine().clone();
    if let Err(e) = server.run().await {
        tracing::error!("server error: {e}");
    }

    // Stop agents gracefully (SIGTERM, then SIGKILL) while the runtime is still
    // up. They stay resumable: kill_all_sessions keeps the exits it causes from
    // being recorded as Broken.
    engine
        .shutdown(
            std::time::Duration::from_secs(5),
            std::time::Duration::from_secs(2),
        )
        .await;

    daemon_lifecycle::cleanup_files(&pid_path, &socket);
    // Explicitly, in this order: a restart keeps this process, and a child
    // between fork and exec would still hold both for a daemon that exits.
    if let Some(state) = engine.engine_state() {
        state.release();
    }
    drop(daemon_lock);

    tracing::info!("pu-engine stopped");

    if engine.restart_requested() {
        restart(exe_at_start.as_deref(), &args);
    }

    // Exit now rather than returning: dropping the runtime waits on every
    // blocking PTY reader, and one whose terminal a surviving grandchild still
    // holds open never returns, leaving a socketless daemon lingering.
    std::process::exit(0);
}

/// Start this daemon again with the arguments it was started with (C51).
/// Unix: exec, which keeps the PID, so launchd, systemd and the app still
/// see the same daemon. Windows: under `pu daemon supervise` exit with
/// [`pu_core::paths::RESTART_EXIT_CODE`] for it to start one at once; else
/// start a replacement that waits for this process to exit.
fn restart(exe: Option<&std::path::Path>, args: &[String]) -> ! {
    let exe = exe
        .map(std::path::Path::to_path_buf)
        .or_else(|| std::env::current_exe().ok());
    let Some(exe) = exe else {
        eprintln!("pu-engine: can't find itself to restart");
        std::process::exit(1);
    };
    let mut rest = Vec::new();
    let mut skip = false;
    for arg in args.iter().skip(1) {
        if skip {
            skip = false;
            continue;
        }
        if arg == "--after-pid" {
            skip = true;
            continue;
        }
        rest.push(arg.clone());
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        let error = std::process::Command::new(&exe).args(&rest).exec();
        eprintln!("pu-engine: restart failed: {error}");
        std::process::exit(1);
    }
    #[cfg(windows)]
    {
        if std::env::var_os("PU_SUPERVISED").is_some() {
            std::process::exit(pu_core::paths::RESTART_EXIT_CODE);
        }
        use std::os::windows::process::CommandExt as _;
        use windows_sys::Win32::System::Threading::DETACHED_PROCESS;
        // The replacement outlives this process and has no console.
        let started = pu_core::process::command(&exe)
            .args(&rest)
            .arg("--after-pid")
            .arg(std::process::id().to_string())
            .stdin(std::process::Stdio::null())
            .creation_flags(DETACHED_PROCESS | pu_core::process::HELPER_CREATION_FLAGS)
            .spawn();
        if let Err(error) = started {
            eprintln!("pu-engine: restart failed: {error}");
            std::process::exit(1);
        }
        std::process::exit(0);
    }
}
