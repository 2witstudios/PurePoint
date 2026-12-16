use std::path::Path;

use pu_core::protocol::Response;
use tokio::io::BufReader;

use super::{create_bundle, import_bundle, receive_bundle, send_bundle, verified_origin};

fn git(dir: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

#[test]
fn given_an_origin_url_should_take_only_the_project_s_own_network_url() {
    let url = "https://github.com/Owner/Repo.git";
    let id = pu_core::git_identity::project_id(&pu_core::git_identity::remote_key(url).unwrap());
    assert_eq!(verified_origin(&id, url).as_deref(), Some(url));
    // Another repository, a folder on the hub, or credentials: never.
    assert_eq!(
        verified_origin(&id, "https://github.com/Owner/Other.git"),
        None
    );
    assert_eq!(verified_origin(&id, "/srv/repo.git"), None);
    assert_eq!(
        verified_origin(&id, "https://user:ghp_secret@github.com/Owner/Repo.git"),
        None
    );
}

#[tokio::test]
async fn given_a_bundle_should_carry_a_commit_whole_and_refuse_a_damaged_one() {
    let tmp = tempfile::tempdir().unwrap();
    let from = tmp.path().join("from");
    std::fs::create_dir(&from).unwrap();
    git(&from, &["init", "-q", "-b", "main"]);
    git(&from, &["commit", "-q", "--allow-empty", "-m", "shared"]);
    let shared = git(&from, &["rev-parse", "HEAD"]);
    let to = tmp.path().join("to.git");
    git(tmp.path(), &["clone", "-q", "--bare", "from", "to.git"]);
    std::fs::write(from.join("f"), vec![b'x'; 3 * 1024 * 1024]).unwrap();
    git(&from, &["add", "f"]);
    git(&from, &["commit", "-q", "-m", "new"]);
    let commit = git(&from, &["rev-parse", "HEAD"]);

    // Only what `to` lacks travels, in several chunks, and arrives whole.
    let bundle = create_bundle(&from, &commit, std::slice::from_ref(&shared))
        .await
        .unwrap();
    let (near, far) = tokio::io::duplex(64 * 1024);
    let (mut far_read, _far_write) = tokio::io::split(far);
    let sending = tokio::spawn(async move {
        let mut near = near;
        send_bundle(&mut near, &bundle).await.unwrap();
    });
    let mut reader = BufReader::new(&mut far_read);
    let received = receive_bundle(&mut reader).await.unwrap();
    sending.await.unwrap();
    import_bundle(&to, &received, &commit, true).await.unwrap();
    assert_eq!(
        git(&to, &["rev-parse", &format!("refs/pu/pushed/{commit}")]),
        commit
    );
    assert!(
        git(&from, &["for-each-ref", "refs/pu/bundle"]).is_empty(),
        "the bundle's ref is gone"
    );

    // A bundle whose digest does not match is refused.
    let lines = format!(
        "{}\n{}\n",
        serde_json::to_string(&Response::MirrorChunk {
            data: "aGVsbG8=".into()
        })
        .unwrap(),
        serde_json::to_string(&Response::MirrorDone {
            bytes: 5,
            sha256: "00".repeat(32)
        })
        .unwrap()
    );
    let mut damaged = BufReader::new(lines.as_bytes());
    let refused = receive_bundle(&mut damaged).await.unwrap_err();
    assert!(
        matches!(&refused, Response::Error { message, .. } if message.contains("damaged")),
        "{refused:?}"
    );
}
