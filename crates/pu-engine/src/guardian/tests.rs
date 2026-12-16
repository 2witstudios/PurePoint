use std::collections::HashSet;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::sweep::{self, Member, RunTree};
use super::table::{self, Entry};
use super::*;

const UID: u32 = 501;

fn entry(pid: u32, ppid: u32, pgid: u32, sid: u32, start_time: u64) -> Entry {
    Entry {
        pid,
        ppid,
        pgid,
        sid,
        start_time,
        uid: UID,
        zombie: false,
        responsible: 0,
    }
}

#[test]
fn given_table_should_find_root_group_session_descendants_known_and_marked() {
    let table = vec![
        entry(100, 1, 100, 100, 10),   // root
        entry(101, 100, 100, 100, 11), // child
        entry(102, 101, 102, 102, 12), // grandchild that left group and session
        entry(103, 1, 100, 100, 13),   // reparented, still in the session
        entry(104, 1, 104, 104, 14),   // double-forked orphan seen before
        entry(105, 1, 105, 105, 15),   // unrelated, but carries the run's marker
        entry(106, 1, 106, 106, 16),   // unrelated
        entry(107, 100, 107, 107, 5),  // "child" older than the root: a reused pid
        Entry {
            uid: 0,
            ..entry(108, 100, 100, 100, 18)
        }, // another user's
        Entry {
            zombie: true,
            ..entry(109, 100, 100, 100, 19)
        }, // already dead
    ];
    let mut run = RunTree::new("r-x");
    run.root = Some((100, 10));
    run.pgid = Some(100);
    run.sid = Some(100);
    run.known.insert((104, 14));
    let env = |pid: u32| (pid == 105).then(|| "r-x".to_string());

    let without_env = sweep::members(&run, &table, UID, &[], None);
    let expected: HashSet<Member> = [(100, 10), (101, 11), (102, 12), (103, 13), (104, 14)].into();
    assert_eq!(without_env, expected);

    let with_env = sweep::members(&run, &table, UID, &[], Some(&env));
    let mut expected = expected;
    expected.insert((105, 15));
    assert_eq!(with_env, expected);
}

#[test]
fn given_a_root_responsible_for_itself_should_find_its_detached_descendants_while_it_lives() {
    let escaped = |pid, start_time, responsible| Entry {
        responsible,
        ..entry(pid, 1, pid, pid, start_time)
    };
    let mut run = RunTree::new("r-x");
    run.root = Some((100, 10));
    // A double-forked, setsid, environment-cleared descendant: reparented,
    // in a session of its own, found only by naming the root responsible.
    let table = vec![
        Entry {
            responsible: 100,
            ..entry(100, 1, 100, 100, 10)
        },
        escaped(300, 30, 100),
        escaped(301, 5, 100),  // older than the root: not the root's
        escaped(302, 31, 999), // another process's
    ];
    let found = sweep::members(&run, &table, UID, &[], None);
    assert_eq!(found, HashSet::from([(100, 10), (300, 30)]));

    // The root is gone, or its pid now names another process: never match.
    let gone = vec![escaped(300, 30, 100)];
    assert!(sweep::members(&run, &gone, UID, &[], None).is_empty());
    let reused = vec![escaped(100, 50, 100), escaped(300, 60, 100)];
    assert!(sweep::members(&run, &reused, UID, &[], None).is_empty());
}

#[test]
fn given_a_known_pid_reused_by_another_process_should_not_match_it() {
    let table = vec![entry(104, 1, 104, 104, 99)];
    let mut run = RunTree::new("r-x");
    run.known.insert((104, 14));
    assert!(sweep::members(&run, &table, UID, &[], None).is_empty());
}

#[test]
fn given_own_group_or_session_should_never_sweep_it() {
    // The root (50, already gone) led group and session 50.
    let table = vec![entry(200, 1, 50, 50, 1), entry(201, 1, 50, 50, 2)];
    let mut run = RunTree::new("r-x");
    run.root = Some((50, 0));
    run.pgid = Some(50);
    run.sid = Some(50);
    assert!(sweep::members(&run, &table, UID, &[50], None).is_empty());
    assert_eq!(sweep::members(&run, &table, UID, &[], None).len(), 2);
}

#[test]
fn given_group_and_session_recorded_before_setsid_should_never_sweep_them() {
    // The root (200) was identified before it called setsid, so it recorded
    // the daemon's group and session (50): a terminal and everything in it.
    let table = vec![
        entry(50, 1, 50, 50, 1),     // the shell that started the daemon
        entry(51, 50, 50, 50, 2),    // the daemon's sibling in that session
        entry(200, 60, 200, 200, 9), // the root, a leader by now
    ];
    let run = RunTree {
        root: Some((200, 9)),
        pgid: Some(50),
        sid: Some(50),
        ..RunTree::new("r-1")
    };
    let found = sweep::members(&run, &table, UID, &[], None);
    assert_eq!(found, HashSet::from([(200, 9)]));
}

#[test]
fn given_a_later_incarnation_of_the_same_pid_should_be_superseded() {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("engine.db");
    let conn = rusqlite::Connection::open(&database).unwrap();
    conn.execute_batch(
        "CREATE TABLE incarnations (incarnation_id TEXT PRIMARY KEY, started_at INTEGER NOT NULL,
             pid INTEGER NOT NULL, guardian_pid INTEGER, lifetime_mechanism TEXT NOT NULL);
         INSERT INTO incarnations VALUES ('i-old', 100, 42, NULL, 'tree-sweep');
         INSERT INTO incarnations VALUES ('i-other', 200, 7, NULL, 'tree-sweep');",
    )
    .unwrap();
    assert!(!superseded(&database, "i-old", 42), "another pid's daemon");
    conn.execute(
        "INSERT INTO incarnations VALUES ('i-new', 100, 42, NULL, 'tree-sweep')",
        [],
    )
    .unwrap();
    assert!(superseded(&database, "i-old", 42), "the same pid, exec'd");
    assert!(
        !superseded(&database, "i-new", 42),
        "the newest is never superseded"
    );
    assert!(!superseded(&dir.path().join("missing.db"), "i-old", 42));
}

#[test]
fn given_guardian_command_line_should_parse_back() {
    let args = Args {
        daemon_pid: 42,
        database: "/tmp/state/engine.db".into(),
        incarnation_id: "i-aaaaaaaaaaaaaaaa".into(),
    };
    let line = args.to_command_line();
    assert_eq!(line[0], "guardian");
    assert_eq!(Args::parse(&line), Some(args));
    assert_eq!(Args::parse(&["guardian".into()]), None);
}

/// Starts a command in a session (and group) of its own, as every run is.
trait OwnSession {
    fn own_session(&mut self) -> &mut Self;
}

impl OwnSession for Command {
    fn own_session(&mut self) -> &mut Self {
        use std::os::unix::process::CommandExt as _;
        // SAFETY: setsid(2) is async-signal-safe.
        unsafe {
            self.pre_exec(|| {
                if libc::setsid() < 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(())
                }
            })
        }
    }
}

/// Reap a child in the background, as init would for an orphan.
fn reap(mut child: std::process::Child) {
    std::thread::spawn(move || child.wait());
}

fn pids_of(run_id: &str) -> Vec<u32> {
    table::snapshot()
        .into_iter()
        .filter(|entry| !entry.zombie && table::run_id_of(entry.pid).as_deref() == Some(run_id))
        .map(|entry| entry.pid)
        .collect()
}

fn wait_for(mut condition: impl FnMut() -> bool, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The run's processes: on every Unix a root in its own group with a direct
/// child; on Linux also a double-forked descendant in a new session that
/// ignores SIGHUP and SIGTERM, and a stranger found only by its marker. (macOS
/// does not expose other processes' environments; see the C14 gap.)
#[test]
fn given_run_with_children_should_kill_every_process_the_platform_can_find() {
    let run_id = format!("r-test{}", std::process::id());
    let script = if cfg!(target_os = "linux") {
        "sleep 60 & perl -MPOSIX -e 'fork and exit; POSIX::setsid(); \
         $SIG{HUP}=$SIG{TERM}=q(IGNORE); sleep 60' ; sleep 60"
    } else {
        "sleep 60 & sleep 60"
    };
    let root = Command::new("sh")
        .args(["-c", script])
        .env(crate::engine_state::RUN_ID_ENV, &run_id)
        .stdin(Stdio::null())
        .own_session()
        .spawn()
        .unwrap();
    let root_pid = root.id();
    reap(root);
    let expected = if cfg!(target_os = "linux") {
        let stranger = Command::new("sleep")
            .arg("60")
            .env(crate::engine_state::RUN_ID_ENV, &run_id)
            .own_session()
            .spawn()
            .unwrap();
        reap(stranger);
        5
    } else {
        3
    };
    let identity = ProcessIdentity::capture(root_pid).unwrap();
    let ProcessIdentity::Unix {
        start_time,
        pgid,
        sid,
        ..
    } = identity
    else {
        unreachable!()
    };
    let mut run = RunTree::new(run_id.clone());
    run.root = Some((root_pid, start_time));
    run.pgid = Some(pgid);
    run.sid = Some(sid);
    let uid = sweep::current_uid();
    let own = sweep::own_ids();
    let env = |pid| table::run_id_of(pid);
    let members = || sweep::members(&run, &table::snapshot(), uid, &own, Some(&env));
    wait_for(
        || members().len() >= expected,
        "the run's processes started",
    );

    let started = Instant::now();
    let left = sweep::kill(&[run.clone()], uid, &own, SWEEP_DEADLINE);
    assert!(left.is_empty(), "survivors: {left:?}");
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(members().is_empty());
    assert!(pids_of(&run_id).is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn given_marked_child_should_read_its_run_id() {
    let mut child = Command::new("sleep")
        .arg("30")
        .env(crate::engine_state::RUN_ID_ENV, "r-probe")
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let found = table::run_id_of(child.id());
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(found.as_deref(), Some("r-probe"));
}

#[test]
fn given_own_child_should_be_in_the_table_with_its_identity() {
    let mut child = Command::new("sleep").arg("30").spawn().unwrap();
    let identity = ProcessIdentity::capture(child.id()).unwrap();
    let entry = table::snapshot()
        .into_iter()
        .find(|entry| entry.pid == child.id())
        .expect("the child is listed");
    child.kill().unwrap();
    child.wait().unwrap();
    let ProcessIdentity::Unix {
        start_time,
        pgid,
        sid,
        ..
    } = identity
    else {
        unreachable!()
    };
    assert_eq!(
        (entry.ppid, entry.start_time, entry.pgid, entry.sid),
        (std::process::id(), start_time, pgid, sid)
    );
}
