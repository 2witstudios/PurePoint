use super::*;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// This machine's daemon, relaying each lookup to machines that have the
/// agent (`has-…`), don't (`none-…`) or never answer (`silent-…`).
async fn mesh(names: &[&str]) -> (tempfile::TempDir, Vec<Machine>) {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    let endpoint = pu_transport::Endpoint::for_socket(&socket).unwrap();
    let mut listener = pu_transport::Listener::bind(&endpoint).unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (reader, mut writer) = stream.into_split();
                let mut line = String::new();
                BufReader::new(reader).read_line(&mut line).await.unwrap();
                let Ok(Request::MeshPeerCall { member, request }) = serde_json::from_str(&line)
                else {
                    panic!("not relayed: {line}");
                };
                let Request::ResolveAgent { agent_id, .. } = *request else {
                    panic!("only a lookup is sent: {request:?}");
                };
                let answer = if member.starts_with("has") {
                    Response::AgentResolved {
                        agent_id,
                        project_root: Some(format!("/work/{member}")),
                        worktree_id: None,
                        mode: None,
                    }
                } else if member.starts_with("none") {
                    Response::Error {
                        code: "AGENT_NOT_FOUND".into(),
                        message: "no such agent".into(),
                        detail: None,
                    }
                } else {
                    return std::future::pending().await;
                };
                let answer = serde_json::to_string(&answer).unwrap() + "\n";
                writer.write_all(answer.as_bytes()).await.unwrap();
            });
        }
    });
    let machines = names
        .iter()
        .map(|name| Machine {
            member_id: Some((*name).into()),
            name: (*name).into(),
            local: false,
            daemon: Daemon::new(&socket, Some((*name).into())),
        })
        .collect();
    (dir, machines)
}

/// Look `ag-1` up, and say where the command would run.
async fn look(names: &[&str], acts: bool) -> Result<Option<String>, String> {
    let (_dir, machines) = mesh(names).await;
    let wanted = Wanted {
        id: "ag-1",
        kind: IdKind::Agent,
        acts,
        any_project: false,
    };
    let (found, unanswered) = search(&machines, &wanted, None).await;
    choose(&wanted, found, &unanswered, &|_| {})
        .map(|place| place.map(|(machine, _)| machine.name))
        .map_err(|error| error.to_string())
}

#[tokio::test]
async fn given_a_read_should_take_the_first_match_without_waiting_for_the_rest() {
    let started = std::time::Instant::now();
    let found = look(&["silent", "none", "has"], false).await;
    assert_eq!(found, Ok(Some("has".into())));
    assert!(started.elapsed() < WAIT / 2, "{:?}", started.elapsed());
}

#[tokio::test]
async fn given_an_id_on_two_machines_should_refuse_to_act_and_list_both() {
    let error = look(&["has-a", "none", "has-b"], true).await.unwrap_err();
    for part in [
        "AMBIGUOUS_MACHINE",
        "nothing was done",
        "has-a:ag-1  in /work/has-a",
        "has-b:ag-1  in /work/has-b",
    ] {
        assert!(error.contains(part), "{part:?} in {error}");
    }
}

/// A silent machine doesn't stop the one match from being acted on, but with
/// no match the ID isn't called missing.
#[tokio::test]
async fn given_a_silent_machine_should_act_on_the_one_match_or_name_it() {
    let (found, missing, nowhere) = tokio::join!(
        look(&["silent", "has"], true),
        look(&["silent", "none"], true),
        look(&["none-a", "none-b"], true),
    );
    assert_eq!(found, Ok(Some("has".into())));
    let error = missing.unwrap_err();
    assert!(error.contains("MACHINES_UNANSWERED"), "{error}");
    assert!(error.contains("silent didn't answer in 3 s"), "{error}");
    assert_eq!(nowhere, Ok(None));
}
