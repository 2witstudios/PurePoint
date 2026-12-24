//! How the end-to-end tests put a real daemon into another's mesh: with a
//! code, as a person does (V8). Shared by this crate's tests and `pu-cli`'s.

use std::path::Path;
use std::time::{Duration, Instant};

use pu_transport::Endpoint;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// One IPC request to the daemon on `socket`.
pub async fn ask(socket: &Path, request: Value) -> Value {
    let stream = pu_transport::connect(&Endpoint::for_socket(socket).unwrap())
        .await
        .unwrap();
    let (reader, mut writer) = stream.into_split();
    writer
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    let mut reply = String::new();
    let read = BufReader::new(reader).read_line(&mut reply).await;
    serde_json::from_str(&reply).unwrap_or_else(|error| {
        panic!(
            "{request} to {} was answered {reply:?} ({read:?}): {error}",
            socket.display()
        )
    })
}

/// `ask` until `ready` takes the answer, which is returned.
pub async fn ask_until(socket: &Path, request: Value, ready: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let reply = ask(socket, request.clone()).await;
        if ready(&reply) {
            return reply;
        }
        assert!(Instant::now() < deadline, "{request} still says {reply}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A new code for a machine from the daemon on `socket`, once it listens.
pub async fn code(socket: &Path) -> String {
    ask_until(
        socket,
        json!({"type": "mesh_invite", "for": "computer"}),
        |reply| reply["type"] == "mesh_invite_result",
    )
    .await["payload"]
        .as_str()
        .unwrap()
        .to_string()
}

/// The daemon on `joiner` joins the mesh of the admin on `admin` with a
/// code, and is in it: its member ID.
pub async fn join(admin: &Path, joiner: &Path) -> String {
    let code = code(admin).await;
    let held = ask(joiner, json!({"type": "mesh_join", "code": code})).await;
    assert_eq!(held["type"], "mesh_join_result", "{held}");
    let member = held["joining"]["member_id"].as_str().unwrap().to_string();
    let approved = ask(admin, json!({"type": "mesh_approve", "member": member})).await;
    assert_eq!(approved["type"], "mesh_policy_result", "{approved}");
    let joined = ask_until(joiner, json!({"type": "mesh_status"}), |status| {
        !status["mesh"].is_null()
    })
    .await;
    assert_eq!(joined["mesh"]["member_id"], *member, "{joined}");
    member
}
