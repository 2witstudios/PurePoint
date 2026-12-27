use pu_core::protocol::Request;
use pu_core::roles::Trust;

use super::*;
use crate::audit::{AgentsAudit, Asked};

fn choice(trust: Trust) -> (Request, String) {
    let request = Request::ComputerTrustSet { trust };
    let line = serde_json::to_string(&request).unwrap();
    (request, line)
}

async fn ask(proofs: &Arc<AppProofs>, trust: Trust) -> Result<(), Option<ProveApp>> {
    let (request, line) = choice(trust);
    let audit = Arc::new(AgentsAudit::default());
    let entry = audit.asked(None, Asked::new(&request, None, None));
    match proofs.take(&line, &request, entry).await {
        Ok(()) => Ok(()),
        Err(refusal) => match *refusal {
            Response::Error { code, detail, .. } => {
                assert_eq!(code, APP_ONLY);
                Err(detail.and_then(|detail| detail.prove))
            }
            other => panic!("{other:?}"),
        },
    }
}

#[tokio::test(start_paused = true)]
async fn given_a_proof_should_take_that_request_once() {
    let proofs = AppProofs::here();
    let line = choice(Trust::Full).1;
    let prove = ask(&proofs, Trust::Full).await.unwrap_err().unwrap();
    proofs.prove(&proof_of(&prove, &line));
    // Another request has no part in it.
    assert!(ask(&proofs, Trust::Ask).await.is_err());
    assert_eq!(ask(&proofs, Trust::Full).await, Ok(()));
    // Sent again, neither the request nor its proof counts.
    let again = ask(&proofs, Trust::Full).await.unwrap_err().unwrap();
    assert_ne!(again.once, prove.once);
    proofs.prove(&proof_of(&prove, &line));
    assert_eq!(ask(&proofs, Trust::Full).await, Err(None));
}

#[tokio::test(start_paused = true)]
async fn given_a_proof_for_something_else_should_refuse_it() {
    let (here, there) = (AppProofs::here(), AppProofs::named("there".into()));
    let (full, off) = (choice(Trust::Full).1, choice(Trust::Off).1);
    let prove = ask(&here, Trust::Full).await.unwrap_err().unwrap();
    // For another daemon, another request, another time.
    let of_there = ask(&there, Trust::Full).await.unwrap_err().unwrap();
    here.prove(&proof_of(&of_there, &full));
    here.prove(&proof_of(&prove, &off));
    here.prove(&proof_of(
        &ProveApp {
            once: String::new(),
            ..prove.clone()
        },
        &full,
    ));
    assert_eq!(ask(&here, Trust::Full).await, Err(None));
    // Too late.
    tokio::time::advance(GOOD_FOR).await;
    let prove = ask(&here, Trust::Full).await.unwrap_err().unwrap();
    tokio::time::advance(GOOD_FOR).await;
    here.prove(&proof_of(&prove, &full));
    assert!(ask(&here, Trust::Full).await.is_err());
}

#[tokio::test]
async fn given_a_proof_that_comes_after_the_request_should_wait_for_it() {
    let proofs = AppProofs::here();
    let prove = ask(&proofs, Trust::Full).await.unwrap_err().unwrap();
    let (later, line) = (Arc::clone(&proofs), choice(Trust::Full).1);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        later.prove(&proof_of(&prove, &line));
    });
    assert_eq!(ask(&proofs, Trust::Full).await, Ok(()));
}

#[tokio::test(start_paused = true)]
async fn given_a_flood_of_requests_should_keep_only_so_many() {
    let proofs = AppProofs::here();
    for n in 0..2 * MOST {
        let request = Request::ComputerRuleRemove { id: n.to_string() };
        let line = serde_json::to_string(&request).unwrap();
        let entry = Arc::new(AgentsAudit::default()).asked(None, Asked::unreadable());
        assert!(proofs.take(&line, &request, entry).await.is_err());
    }
    assert_eq!(proofs.wanted().len(), MOST);
}

/// The same hash as `AppProofTests.swift` expects.
#[test]
fn given_a_request_should_hash_it_as_the_app_does() {
    let prove = ProveApp {
        service: "com.example.engine".into(),
        once: "00ff".into(),
    };
    let hash = proof_of(&prove, r#"{"type":"computer_trust_set","trust":"off"}"#);
    let hash: String = hash.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        hash,
        "a23d6dc4947c69fb22caf8319b31af036e7e1e90650814a8cc823772b824addd"
    );
}

/// What the kernel says of the sender, over a real port.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn given_a_message_should_know_its_sender_by_the_kernels_word() {
    for is_the_app in [true, false] {
        let proofs = AppProofs::named(AppProofs::new_name());
        let (seen, tokens) = std::sync::mpsc::channel();
        mach::serve_from(&proofs, move |token| {
            seen.send(*token).unwrap();
            is_the_app
        })
        .unwrap();
        let prove = ask(&proofs, Trust::Full).await.unwrap_err().unwrap();
        let proof = proof_of(&prove, &choice(Trust::Full).1);
        // One that nobody waits for isn't even looked at.
        mach::send(&prove.service, &[7; 32]).unwrap();
        mach::send(&prove.service, &proof).unwrap();
        let taken = ask(&proofs, Trust::Full).await;
        assert_eq!(taken.is_ok(), is_the_app);
        assert_eq!(tokens.try_iter().collect::<Vec<_>>(), [mach::own_token()]);
        // Nobody else can take the name.
        assert!(mach::serve_from(&proofs, |_| true).is_err());
    }
}

/// The app's own code (`AppProof.swift`) sends the proof.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn given_the_apps_code_should_understand_its_proof() {
    let services = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../apps/purepoint-macos/purepoint-macos/Services"
    );
    let folder = tempfile::tempdir().unwrap();
    let main = folder.path().join("main.swift");
    std::fs::write(
        &main,
        "import Foundation\n\
         enum MeshErrors { struct ProveApp { let service: String; let once: String } }\n\
         let said = CommandLine.arguments\n\
         let prove = MeshErrors.ProveApp(service: said[1], once: said[2])\n\
         exit(AppProof.send(for: Data(said[3].utf8), as: prove) ? 0 : 1)\n",
    )
    .unwrap();
    let program = folder.path().join("sends");
    let built = tokio::process::Command::new("xcrun")
        .args(["swiftc", "-o"])
        .args([&program, &main])
        .arg(format!("{services}/AppProof.swift"))
        .output()
        .await
        .unwrap();
    assert!(built.status.success(), "{built:?}");

    let proofs = AppProofs::named(AppProofs::new_name());
    let (seen, tokens) = std::sync::mpsc::channel();
    mach::serve_from(&proofs, move |token| seen.send(*token).is_ok()).unwrap();
    let prove = ask(&proofs, Trust::Full).await.unwrap_err().unwrap();
    let sent = tokio::process::Command::new(&program)
        .args([&prove.service, &prove.once, &choice(Trust::Full).1])
        .spawn()
        .unwrap();
    let pid = sent.id().unwrap();
    let sent = sent.wait_with_output().await.unwrap();
    assert!(sent.status.success());
    assert_eq!(ask(&proofs, Trust::Full).await, Ok(()));
    // The sixth of a token's numbers is the process ID.
    let token = tokens.recv().unwrap();
    assert_eq!(token[20..24], pid.to_ne_bytes());
}
