//! Joining thirdhand's pipe on Windows. The pipes here have names of their
//! own, and this test's process stands in for whoever serves them.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

use super::*;

const WELCOME: &[u8] = b"{\"ok\":true,\"text\":\"\"}\n";

fn a_name() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    let me = std::process::id();
    format!(r"\\.\pipe\pu-test-thirdhand-{me}-{next}").into()
}

fn serve(name: &Path) -> NamedPipeServer {
    let mut options = ServerOptions::new();
    options.first_pipe_instance(true).create(name).unwrap()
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
    let joined = hand.join().await.map_err(|why| panic!("{why}")).unwrap();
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
    assert!(hand.join().await.is_ok());

    let missing = installed_as(this_program(), &a_name()).missing();
    let why = missing.join().await.err().unwrap();
    assert!(why.contains("isn't installed"), "{why}");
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
            welcomes(ServerOptions::new().create(&name).unwrap()).await
        })
    };
    let joined = installed_as(this_program(), &name).join().await;
    assert!(joined.is_ok(), "{:?}", joined.err());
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
