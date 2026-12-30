//! Joining thirdhand's pipe on Windows. The pipes here have names of their
//! own, and this test's process stands in for whoever serves them.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::net::windows::named_pipe::NamedPipeServer;

use super::*;

const WELCOME: &[u8] = b"{\"ok\":true,\"text\":\"\"}\n";

fn a_name() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    let me = std::process::id();
    format!(r"\\.\pipe\pu-test-thirdhand-{me}-{next}").into()
}

fn serve(name: &Path) -> NamedPipeServer {
    pu_transport::serve_pipe(&name.to_string_lossy(), true).unwrap()
}

fn this_program() -> PathBuf {
    std::env::current_exe().unwrap()
}

/// thirdhand, if it is installed as `program`, which nobody has to start.
fn installed_as(program: PathBuf, name: &Path) -> Thirdhand {
    let starts = || Err("it was started".to_owned());
    Thirdhand::at(name, starts, starts, move |pipe| win::is_it(pipe, &program))
}

/// What the first line to come is, and the answer to it.
async fn welcomes(mut server: NamedPipeServer) -> String {
    server.connect().await.unwrap();
    let mut line = Vec::new();
    while let Ok(byte) = server.read_u8().await {
        if byte == b'\n' {
            server.write_all(WELCOME).await.unwrap();
            break;
        }
        line.push(byte);
    }
    // Until the other end has read it.
    let _ = server.read_u8().await;
    String::from_utf8(line).unwrap()
}

#[tokio::test]
async fn given_the_installed_program_behind_the_pipe_should_join_it() {
    let name = a_name();
    let server = tokio::spawn(welcomes(serve(&name)));
    let hand = installed_as(this_program(), &name);
    let joined = hand.join().await;
    assert!(matches!(joined, Ok(Some(_))), "{:?}", joined.err());
    drop(joined);
    let hello: Value = serde_json::from_str(&server.await.unwrap()).unwrap();
    assert_eq!(hello, json!({"thirdhand": 1, "want": "mcp"}));
}

/// A program of an agent's that took the name first.
#[tokio::test]
async fn given_another_program_behind_the_pipe_should_tell_it_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let installed = dir.path().join("thirdhand.exe");
    // The same file somewhere else isn't it either.
    std::fs::copy(this_program(), &installed).unwrap();
    for program in [installed, dir.path().join("gone.exe")] {
        let name = a_name();
        let server = tokio::spawn(welcomes(serve(&name)));
        let hand = installed_as(program, &name);
        let Err(why) = hand.join().await else {
            panic!("it was joined")
        };
        assert!(why.contains("nothing was said"), "{why}");
        assert!(
            why.contains(&*this_program().file_name().unwrap().to_string_lossy()),
            "{why}"
        );
        assert_eq!(server.await.unwrap(), "");
    }
}

#[tokio::test]
async fn given_no_pipe_should_start_it_and_join_what_comes() {
    let name = a_name();
    let program = this_program();
    let runtime = tokio::runtime::Handle::current();
    let starts = {
        let name = name.clone();
        move || {
            let _entered = runtime.enter();
            tokio::spawn(welcomes(serve(&name)));
            Ok(())
        }
    };
    let hand = Thirdhand::at(&name, starts, || Ok(()), move |it| win::is_it(it, &program));
    assert!(matches!(hand.join().await, Ok(Some(_))));

    let missing = installed_as(this_program(), &a_name()).missing();
    let why = missing.join().await.err().unwrap();
    assert!(why.contains("isn't installed"), "{why}");
}

/// 0.3.2 serves a pipe by another name only, so whoever has this one isn't it.
#[tokio::test]
async fn given_one_from_before_it_could_be_joined_should_leave_it_to_be_started() {
    let name = a_name();
    let _taken = serve(&name);
    let hand = Thirdhand::at(&name, || Ok(()), || Ok(()), |_| panic!("nobody was joined"));
    assert!(matches!(
        hand.whose_file(|| Ok(false)).join().await,
        Ok(None)
    ));
}

/// Windows' own programs say their version, and this test doesn't.
#[test]
fn given_a_program_should_read_whether_it_says_a_version() {
    let cmd = PathBuf::from(std::env::var_os("ComSpec").unwrap());
    assert_eq!(win::says_a_version(&cmd), Ok(true));
    assert_eq!(win::says_a_version(&this_program()), Ok(false));
    assert!(win::says_a_version(Path::new(r"C:\nowhere\thirdhand.exe")).is_err());

    // While somebody else holds it, that isn't known.
    use std::os::windows::fs::OpenOptionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    for (from, says) in [(cmd, true), (this_program(), false)] {
        let program = dir.path().join("thirdhand.exe");
        std::fs::copy(from, &program).unwrap();
        // Alone, or as whoever writes it and lets others look.
        for (alone, share) in [(true, 0), (false, 7)] {
            let held = std::fs::OpenOptions::new()
                .read(alone)
                .write(!alone)
                .share_mode(share)
                .open(&program)
                .unwrap();
            let read = win::says_a_version(&program);
            assert!(read.is_err(), "{alone}: {read:?}");
            drop(held);
        }
        assert_eq!(win::says_a_version(&program), Ok(says));
    }
}

/// thirdhand's installer moves the old one aside and the new one there.
#[test]
fn given_a_file_whose_version_is_being_read_should_let_an_update_replace_it() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    std::fs::copy(this_program(), at("thirdhand.exe")).unwrap();
    std::fs::copy(this_program(), at("new.exe")).unwrap();
    let held = win::held(&at("thirdhand.exe")).unwrap();
    std::fs::rename(at("thirdhand.exe"), at("thirdhand.exe.1.old")).unwrap();
    std::fs::rename(at("new.exe"), at("thirdhand.exe")).unwrap();
    drop(held);
    assert_eq!(win::says_a_version(&at("thirdhand.exe")), Ok(false));
}

/// Started as its entry says, a new one would ask in its window and nobody
/// would know why.
#[tokio::test]
async fn given_a_file_that_can_not_be_read_should_look_again_and_never_take_it_for_an_old_one() {
    let name = a_name();
    let server = tokio::spawn(welcomes(serve(&name)));
    let looks = Arc::new(AtomicUsize::new(0));
    let looked = Arc::clone(&looks);
    let hand = installed_as(this_program(), &name).whose_file(move || {
        match looked.fetch_add(1, Ordering::Relaxed) {
            0 | 1 => Err("it is being written".into()),
            _ => Ok(true),
        }
    });
    let joined = hand.join().await;
    assert!(matches!(joined, Ok(Some(_))), "{:?}", joined.err());
    assert_eq!(looks.load(Ordering::Relaxed), 3);
    drop(joined);
    server.await.unwrap();

    let never = installed_as(this_program(), &a_name());
    let never = never.whose_file(|| Err("it is being written".into()));
    let why = never.join().await.err().unwrap();
    assert_eq!(why, "its version can't be read: it is being written");
}

/// One that doesn't start is no reason to start it in another way.
#[tokio::test]
async fn given_one_that_does_not_start_should_say_so() {
    let hand = installed_as(this_program(), &a_name());
    assert_eq!(hand.join().await.err().unwrap(), "it was started");
}

#[test]
fn given_what_an_update_moved_aside_should_know_it_by_its_place_and_name() {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("thirdhand.exe");
    let aside = |path: &str| win::is_set_aside(&dir.path().join(path), &program);
    assert!(aside("thirdhand.exe.1b2c.old"));
    assert!(aside("ThirdHand.exe.1b2c.OLD"));
    std::fs::create_dir(dir.path().join("other")).unwrap();
    for other in [
        "thirdhand.exe",
        "thirdhand.exe.old.exe",
        "evil.exe.1.old",
        r"other\thirdhand.exe.1.old",
    ] {
        assert!(!aside(other), "{other}");
    }
}

/// What starts it has to come back with its answer, and to be asked rightly.
#[test]
fn given_a_program_should_have_it_start_and_say_how_it_went() {
    // `cmd status` takes no such word, reads nothing and ends well.
    let cmd = PathBuf::from(std::env::var_os("ComSpec").unwrap());
    assert_eq!(win::start(&cmd), Ok(()));
    let missing = win::start(Path::new(r"C:\nowhere\thirdhand.exe"));
    assert!(missing.unwrap_err().contains("can't be trusted"));
    // It finds no such thing to look for.
    let finds = cmd.with_file_name("where.exe");
    assert!(
        win::start(&finds)
            .unwrap_err()
            .contains("doesn't start on this PC")
    );
}

/// Every instance is taken for a moment, which doesn't mean that none runs.
#[tokio::test]
async fn given_a_pipe_that_is_busy_should_wait_for_the_next_instance() {
    let name = a_name();
    let first = serve(&name);
    let taken = pu_transport::open_pipe(&name.to_string_lossy())
        .await
        .unwrap();
    let next = {
        let name = name.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            welcomes(pu_transport::serve_pipe(&name.to_string_lossy(), false).unwrap()).await
        })
    };
    let joined = installed_as(this_program(), &name).join().await;
    assert!(matches!(joined, Ok(Some(_))), "{:?}", joined.err());
    drop((joined, taken, first));
    assert!(next.await.unwrap().contains("mcp"));
}

#[test]
fn given_an_entry_should_join_only_the_one_that_is_installed() {
    let runs = |command: &str, args: &[&str]| {
        is_it(&OwnTool::new(
            "hand",
            Runs::Server {
                command: command.into(),
                args: args.iter().map(|it| (*it).to_owned()).collect(),
                env: Default::default(),
                folder: None,
            },
        ))
    };
    let installed = win::program().unwrap();
    assert!(installed.ends_with(r"AppData\Local\Programs\thirdhand\thirdhand.exe"));
    let installed = installed.to_str().unwrap();
    assert!(runs(installed, &["mcp"]));
    assert!(runs(&installed.to_uppercase(), &["mcp"]));
    assert!(runs(&installed.replace('\\', "/"), &["mcp"]));
    assert!(!runs(installed, &["mcp", "--more"]));
    assert!(!runs(installed, &["serve"]));
    // The first thirdhands for Windows were put there.
    let earlier = installed.replace(r"\Programs", "");
    for other in [
        &*earlier,
        "thirdhand",
        "thirdhand.exe",
        r"C:\src\thirdhand.exe",
    ] {
        assert!(!runs(other, &["mcp"]), "{other}");
    }
    assert!(!runs("ssh", &["laptop", "thirdhand", "mcp"]));
}

/// This trial's alone: the files that are out there, x64 and ARM.
#[test]
fn trial_given_the_published_0_3_2_should_take_it_for_an_old_one() {
    let files = std::env::var("PU_TRIAL_THIRDHANDS").expect("the trial says where they are");
    let files: Vec<_> = files.split(';').collect();
    assert_eq!(files.len(), 2);
    for file in files {
        let file = Path::new(file);
        assert!(file.is_file(), "{}", file.display());
        let says = win::says_a_version(file);
        println!(
            "{}: {says:?}, {}",
            file.display(),
            std::io::Error::last_os_error()
        );
        assert_eq!(says, Ok(false), "{}", file.display());
    }
}
