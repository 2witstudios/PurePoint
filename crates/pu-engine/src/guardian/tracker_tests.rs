use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, Stdio};
use std::time::Instant;

use super::*;

/// The leader of a session of its own, killed with everything in it.
struct Session(Child);

impl Session {
    fn sh(script: &str) -> Self {
        let mut command = Command::new("sh");
        command.args(["-c", script]).stdin(Stdio::piped());
        // SAFETY: `setsid` may be called between fork and exec.
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        Self(command.spawn().unwrap())
    }

    fn member(&self) -> Member {
        let pid = self.0.id();
        let table = table::snapshot();
        let entry = table.iter().find(|entry| entry.pid == pid).unwrap();
        (pid, entry.start_time)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: only this test's own session has this ID.
        unsafe { libc::killpg(self.0.id().cast_signed(), libc::SIGKILL) };
        let _ = self.0.wait();
    }
}

fn wait_for(what: &str, mut check: impl FnMut() -> bool) {
    let started = Instant::now();
    while !check() {
        assert!(started.elapsed() < Duration::from_secs(20), "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn leaders_of(run_id: &str) -> HashSet<Member> {
    runs().as_ref().unwrap()[run_id].leaders.clone()
}

/// A run that goes on for hours has started thousands of processes. Their IDs
/// come back, as the person's own terminal's too.
#[test]
fn given_the_id_of_a_member_that_is_gone_should_not_take_its_next_owner_for_one() {
    let run = Session::sh("sleep 2; sleep 30 & wait");
    track("r-reused", run.member());
    let child = || {
        let table = table::snapshot();
        let mut child = table.iter().filter(|entry| entry.ppid == run.0.id());
        child.next().map(|entry| (entry.pid, entry.start_time))
    };
    wait_for("its first child", || child().is_some());
    let gone = child().unwrap();
    wait_for("the scan", || seen("r-reused").contains(&gone));
    wait_for("its end", || child().is_some_and(|next| next != gone));
    scan();

    assert!(seen("r-reused").contains(&gone), "the sweep needs no less");
    assert!(!leaders_of("r-reused").contains(&gone));
    let later = (999_999, gone.1 + 1_000_000);
    assert_eq!(runs_of(later, [gone.0; 2], |_| None), [""; 0]);
    // The leader of the run itself, and another process with its ID.
    let (root, at) = run.member();
    assert_eq!(runs_of(later, [root; 2], |_| Some(at)), ["r-reused"]);
    assert_eq!(runs_of(later, [root; 2], |_| Some(at + 1)), [""; 0]);
    finish("r-reused");
}

#[test]
fn given_a_root_that_is_gone_should_tell_once_the_rest_is_too() {
    // It reads until its input is closed. The process table leaves out one
    // that has ended, so it may not end before it was looked up.
    let mut run = Session::sh("sleep 30 & read -r _; exit");
    let root = run.member();
    track("r-left", root);
    wait_for("the child", || seen("r-left").iter().any(|m| *m != root));
    // This closes its input.
    let _ = run.0.wait();
    let (told, gone) = std::sync::mpsc::channel();
    until_gone("r-left", move || told.send(()).unwrap());
    assert!(gone.recv_timeout(Duration::from_millis(300)).is_err());
    drop(run);
    gone.recv_timeout(Duration::from_secs(20)).unwrap();
    assert!(seen("r-left").is_empty());

    let (told, gone) = std::sync::mpsc::channel();
    until_gone("r-never", move || told.send(()).unwrap());
    gone.try_recv().unwrap();
}

/// A run's process can end before its identity is recorded.
#[test]
fn given_a_root_that_is_gone_should_find_what_it_left_and_name_each_by_itself() {
    let mut run = Session::sh("sleep 30 >/dev/null 2>&1 &");
    let root = run.0.id();
    run.0.wait().unwrap();
    track_left_by("r-unseen-root", root);
    let tree = finish("r-unseen-root").expect("what it left");
    assert_eq!(tree.known.len(), 1, "{tree:?}");
    assert_eq!((tree.root, tree.pgid, tree.sid), (None, None, None));
    let own = sweep::own_ids();
    let survived = sweep::kill(&[tree], sweep::current_uid(), &own, Duration::from_secs(5));
    assert!(survived.is_empty(), "{survived:?}");

    // Whoever has the ID now is not the run's, nor is what it started.
    let other = Session::sh("sleep 30 & wait");
    wait_for("its child", || {
        let table = table::snapshot();
        table.iter().any(|entry| entry.ppid == other.0.id())
    });
    track_left_by("r-reused-root", other.0.id());
    assert!(finish("r-reused-root").is_none());
}

/// While there is nothing but left-overs it looks seldom. What starts then is
/// followed as closely as ever. Without that it is sure to fail only when it
/// runs alone: the runs of other tests keep the scan quick, too.
#[test]
fn given_only_left_overs_should_look_often_again_as_soon_as_a_run_starts() {
    let mut old = Session::sh("sleep 30 & read -r _; exit");
    let root = old.member();
    track("r-old", root);
    wait_for("the child", || seen("r-old").iter().any(|m| *m != root));
    // This closes its input.
    let _ = old.0.wait();
    until_gone("r-old", || {});
    // It is in its long pause now.
    std::thread::sleep(Duration::from_millis(300));
    let mut run = Session::sh("read -r _; sleep 30 & wait");
    let root = run.member();
    track("r-new", root);
    let started = Instant::now();
    drop(run.0.stdin.take());
    wait_for("its child", || seen("r-new").iter().any(|m| *m != root));
    let took = started.elapsed();
    finish("r-new");
    assert!(took < LEFT_SCAN * 3 / 4, "{took:?}");
}
