//! Which program speaks for the person, asked of the real daemon in the two
//! places where it is installed (HAND-5.19). Whoever starts it chooses its
//! environment, and must not choose with it who that is.
//!
//! These are the account's own folders, so this runs on GitHub's machines
//! alone, which have no PurePoint.
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use pu_core::protocol::{Request, Response};
use pu_core::roles::Trust;
use pu_engine::test_isolation;
use pu_transport::Endpoint;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const APP: &str = "purepoint-windows.exe";
/// Has a copy of this test ask the daemon at that socket.
const SPEAKS: &str = "PU_TEST_SPEAKS_TO";

async fn send(socket: &Path, request: &Request) -> std::io::Result<String> {
    let stream = pu_transport::connect(&Endpoint::for_socket(socket)?).await?;
    let (reader, mut writer) = stream.into_split();
    let line = serde_json::to_string(request)? + "\n";
    writer.write_all(line.as_bytes()).await?;
    let mut reply = String::new();
    BufReader::new(reader).read_line(&mut reply).await?;
    Ok(reply)
}

/// What a copy of this test does, wherever it lies.
#[tokio::test]
async fn speaks_as_what_it_is_copied_to() {
    let Some(socket) = std::env::var_os(SPEAKS) else {
        return;
    };
    let asked = Request::ComputerTrustSet { trust: Trust::Off };
    println!(
        "\nANSWER {}",
        send(Path::new(&socket), &asked).await.unwrap()
    );
}

/// A copy of this test at `place`, asking for the level: the daemon's answer.
async fn answer_to(place: &Path, socket: &Path) -> Response {
    let asks = test_isolation::program(place, test_isolation::home());
    let done = tokio::process::Command::from(asks)
        .args(["--exact", "speaks_as_what_it_is_copied_to", "--nocapture"])
        .env(SPEAKS, socket)
        .output()
        .await
        .unwrap();
    let said = String::from_utf8_lossy(&done.stdout);
    let answer = said.lines().find_map(|line| line.strip_prefix("ANSWER "));
    let answer =
        answer.unwrap_or_else(|| panic!("{said}{}", String::from_utf8_lossy(&done.stderr)));
    serde_json::from_str(answer).unwrap()
}

/// What was put into the account's folders, gone again with this.
struct Put(PathBuf);

impl Put {
    fn copy(from: &Path, to: PathBuf) -> Self {
        assert!(!to.exists(), "{} is somebody's", to.display());
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(from, &to).unwrap();
        Self(to)
    }
}

impl Drop for Put {
    fn drop(&mut self) {
        // One that just ran can't be removed for a moment.
        for _ in 0..50 {
            if std::fs::remove_file(&self.0).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn given_an_environment_of_an_agents_making_should_know_the_installed_app_alone() {
    if std::env::var_os("GITHUB_ACTIONS").is_none() {
        eprintln!("only on GitHub's machines");
        return;
    }
    let profile = PathBuf::from(std::env::var_os("USERPROFILE").unwrap());
    let app = Path::new("AppData").join("Local").join("PurePoint");
    let me = std::env::current_exe().unwrap();
    let engine = Path::new(env!("CARGO_BIN_EXE_pu-engine"));

    for folder in [Path::new(".pu").join("bin"), app.clone()] {
        let installed = Put::copy(engine, profile.join(&folder).join("pu-engine.exe"));
        // A home that an agent made, with an app of its own.
        let home = tempfile::tempdir().unwrap();
        let theirs = Put::copy(&me, home.path().join(&app).join(APP));
        let socket = home.path().join("daemon.sock");
        let mut daemon =
            tokio::process::Command::from(test_isolation::program(&installed.0, home.path()))
                .env("LOCALAPPDATA", home.path().join("AppData").join("Local"))
                .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
                .arg("--socket")
                .arg(&socket)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
        tokio::time::timeout(Duration::from_secs(20), async {
            while send(&socket, &Request::Health).await.is_err() {
                assert!(daemon.try_wait().unwrap().is_none(), "the daemon exited");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the daemon never answered");

        let refused = |answer: Response, who: &str| match answer {
            Response::Error { code, .. } if code == "APP_ONLY" => {}
            other => panic!("{who} spoke for the person, in {folder:?}: {other:?}"),
        };
        refused(answer_to(&theirs.0, &socket).await, "an agent's app");
        refused(answer_to(&me, &socket).await, "any program");
        // With the same words the installed one does, so they were no reason.
        let real = Put::copy(&me, profile.join(&app).join(APP));
        let answer = answer_to(&real.0, &socket).await;
        assert!(
            matches!(answer, Response::ComputerTrust { .. }),
            "{folder:?}: {answer:?}"
        );

        daemon.kill().await.unwrap();
        daemon.wait().await.unwrap();
    }
}
