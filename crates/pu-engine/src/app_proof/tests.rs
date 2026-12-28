use pu_core::protocol::Request;
use pu_core::roles::Trust;

use super::*;
use crate::audit::{AgentsAudit, Asked};

fn choice(trust: Trust) -> (Request, String) {
    let request = Request::ComputerTrustSet { trust };
    let line = serde_json::to_string(&request).unwrap();
    (request, line)
}

/// One connection, and what it has to prove.
type Asking = Option<Proving>;

/// Asked over the connection `it`: how to prove it, or why that failed.
async fn ask(
    proofs: &Arc<AppProofs>,
    it: &mut Asking,
    trust: Trust,
) -> Result<(), Result<ProveApp, String>> {
    let (request, line) = choice(trust);
    let audit = Arc::new(AgentsAudit::default());
    let entry = audit.asked(None, Asked::new(&request, None, None));
    match proofs.take(it, &line, &request, entry).await {
        Ok(()) => Ok(()),
        Err(refusal) => match *refusal {
            Response::Error { code, detail, .. } => {
                assert_eq!(code, APP_ONLY);
                let ErrorDetail {
                    prove, unproven, ..
                } = *detail.unwrap();
                Err(prove.ok_or_else(|| unproven.unwrap()))
            }
            other => panic!("{other:?}"),
        },
    }
}

/// The same, where it is asked how it is proven.
async fn wanted(proofs: &Arc<AppProofs>, it: &mut Asking, trust: Trust) -> ProveApp {
    ask(proofs, it, trust).await.unwrap_err().unwrap()
}

#[tokio::test(start_paused = true)]
async fn given_a_proof_should_take_that_request_once() {
    let proofs = AppProofs::here();
    let (mut app, mut other) = (None, None);
    let line = choice(Trust::Full).1;
    let prove = wanted(&proofs, &mut app, Trust::Full).await;
    proofs.proven_by_the_app(&prove, &line);
    // Nobody else has a part in it, not with the same words either.
    let others = wanted(&proofs, &mut other, Trust::Full).await;
    assert_ne!(others.once, prove.once);
    assert!(ask(&proofs, &mut other, Trust::Full).await.is_err());
    assert_eq!(ask(&proofs, &mut app, Trust::Full).await, Ok(()));
    // Sent again, neither the request nor its proof counts.
    let again = wanted(&proofs, &mut app, Trust::Full).await;
    assert_ne!(again.once, prove.once);
    proofs.proven_by_the_app(&prove, &line);
    let late = ask(&proofs, &mut app, Trust::Full).await;
    assert_eq!(late, Err(Err("its proof didn't arrive".into())));
}

#[tokio::test(start_paused = true)]
async fn given_a_proof_for_something_else_should_refuse_it() {
    let (here, there) = (AppProofs::here(), AppProofs::named("there".into()));
    let (mut app, mut over_there) = (None, None);
    let (full, off) = (choice(Trust::Full).1, choice(Trust::Off).1);
    let prove = wanted(&here, &mut app, Trust::Full).await;
    // For another daemon, another request, another time.
    let of_there = wanted(&there, &mut over_there, Trust::Full).await;
    here.proven_by_the_app(&of_there, &full);
    here.proven_by_the_app(&prove, &off);
    let never = ProveApp {
        once: String::new(),
        ..prove.clone()
    };
    here.proven_by_the_app(&never, &full);
    assert!(ask(&here, &mut app, Trust::Full).await.is_err());
    // Another request on the same connection.
    let prove = wanted(&here, &mut app, Trust::Full).await;
    here.proven_by_the_app(&prove, &full);
    wanted(&here, &mut app, Trust::Ask).await;
    // Too late.
    let prove = wanted(&here, &mut app, Trust::Full).await;
    tokio::time::advance(GOOD_FOR).await;
    here.proven_by_the_app(&prove, &full);
    let late = ask(&here, &mut app, Trust::Full).await;
    assert_eq!(late, Err(Err("its proof came too late".into())));
}

#[tokio::test(start_paused = true)]
async fn given_a_signature_that_takes_a_while_should_wait_and_say_why_it_doesnt_count() {
    let proofs = AppProofs::here();
    let mut app = None;
    let line = choice(Trust::Full).1;
    for (takes, whose, told) in [
        (15, Ok(()), Ok(())),
        (15, Err("changed"), Err(Err("changed".to_owned()))),
        (
            25,
            Ok(()),
            Err(Err("looking at its signature took too long".to_owned())),
        ),
    ] {
        let proof = proof_of(&wanted(&proofs, &mut app, Trust::Full).await, &line);
        let later = Arc::clone(&proofs);
        tokio::spawn(async move {
            // After the request that it is for.
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(later.arrived(&proof));
            // It counts once.
            assert!(!later.arrived(&proof));
            tokio::time::sleep(Duration::from_secs(takes)).await;
            later.looked_at(&proof, whose.map_err(str::to_owned));
        });
        assert_eq!(ask(&proofs, &mut app, Trust::Full).await, told);
    }
}

#[tokio::test(start_paused = true)]
async fn given_a_flood_of_the_same_request_should_still_take_the_apps() {
    let proofs = AppProofs::here();
    let mut flood: Vec<Asking> = Vec::new();
    for _ in 0..1000 {
        let mut one = None;
        wanted(&proofs, &mut one, Trust::Off).await;
        flood.push(one);
    }
    let mut app = None;
    let prove = wanted(&proofs, &mut app, Trust::Off).await;
    proofs.proven_by_the_app(&prove, &choice(Trust::Off).1);
    assert_eq!(ask(&proofs, &mut app, Trust::Off).await, Ok(()));
    // What a connection has to prove goes with it, or with its time.
    flood.truncate(1);
    assert_eq!(proofs.wanted().len(), 1);
    tokio::time::sleep(GOOD_FOR + 2 * CHECKED_WITHIN).await;
    assert_eq!(proofs.wanted().len(), 0);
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
            is_the_app.then_some(()).ok_or_else(|| "another".into())
        })
        .unwrap();
        let mut app = None;
        let prove = wanted(&proofs, &mut app, Trust::Full).await;
        let proof = proof_of(&prove, &choice(Trust::Full).1);
        // One that nobody waits for isn't even looked at.
        mach::send(&prove.service, &[7; 32]).unwrap();
        mach::send(&prove.service, &proof).unwrap();
        let taken = ask(&proofs, &mut app, Trust::Full).await;
        assert_eq!(taken.is_ok(), is_the_app);
        assert_eq!(
            tokens.try_iter().collect::<Vec<_>>(),
            [mach::token_of(std::process::id()).unwrap()]
        );
        // Nobody else can take the name.
        assert!(mach::serve_from(&proofs, |_| Ok(())).is_err());
    }
}

/// One that comes while another is looked at has arrived.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn given_a_slow_look_at_one_proof_should_still_note_the_next() {
    let proofs = AppProofs::named(AppProofs::new_name());
    let (go_on, goes_on) = std::sync::mpsc::channel();
    mach::serve_from(&proofs, move |_| {
        goes_on.recv().map_err(|error| error.to_string())
    })
    .unwrap();
    let (mut one, mut two) = (None, None);
    let line = choice(Trust::Full).1;
    for asking in [&mut one, &mut two] {
        let prove = wanted(&proofs, asking, Trust::Full).await;
        mach::send(&prove.service, &proof_of(&prove, &line)).unwrap();
    }
    let both = || proofs.wanted().iter().all(|it| it.state == State::Arrived);
    let arrived = async {
        while !both() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let arrived = tokio::time::timeout(Duration::from_secs(5), arrived).await;
    assert!(arrived.is_ok());
    for asking in [&mut one, &mut two] {
        go_on.send(()).unwrap();
        assert_eq!(ask(&proofs, asking, Trust::Full).await, Ok(()));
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
    mach::serve_from(&proofs, move |token| {
        seen.send(*token).map_err(|error| error.to_string())
    })
    .unwrap();
    let mut app = None;
    let prove = wanted(&proofs, &mut app, Trust::Full).await;
    let sent = tokio::process::Command::new(&program)
        .args([&prove.service, &prove.once, &choice(Trust::Full).1])
        .spawn()
        .unwrap();
    let pid = sent.id().unwrap();
    let sent = sent.wait_with_output().await.unwrap();
    assert!(sent.status.success());
    assert_eq!(ask(&proofs, &mut app, Trust::Full).await, Ok(()));
    // The sixth of a token's numbers is the process ID.
    let token = tokens.recv().unwrap();
    assert_eq!(token[20..24], pid.to_ne_bytes());
}
