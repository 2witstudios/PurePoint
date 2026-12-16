use std::path::Path;

use pu_core::protocol::Response;
use tokio::io::BufReader;

use super::{
    KEEP_FOR, MAX_BUNDLE, create_bundle, expire, import_bundle, keep, kept, mirrors_in,
    receive_bundle, send_bundle,
};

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
    let received = receive_bundle(&mut reader, MAX_BUNDLE).await.unwrap();
    sending.await.unwrap();
    import_bundle(&to, &received, &commit, None).await.unwrap();
    assert_eq!(git(&to, &["cat-file", "-t", &commit]), "commit");
    assert!(
        git(&from, &["for-each-ref", "refs/pu"]).is_empty(),
        "making a bundle writes no ref where it is made from"
    );
    assert!(
        git(&to, &["for-each-ref", "refs/pu", "refs/in"]).is_empty(),
        "taking one writes no ref either"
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
    let refused = receive_bundle(&mut damaged, MAX_BUNDLE).await.unwrap_err();
    assert!(
        matches!(&refused, Response::Error { message, .. } if message.contains("damaged")),
        "{refused:?}"
    );
}

/// A repository with one commit, and a bare copy of it.
fn two_repos(tmp: &Path) -> (std::path::PathBuf, std::path::PathBuf, String) {
    let from = tmp.join("from");
    std::fs::create_dir(&from).unwrap();
    git(&from, &["init", "-q", "-b", "main"]);
    git(&from, &["commit", "-q", "--allow-empty", "-m", "shared"]);
    let shared = git(&from, &["rev-parse", "HEAD"]);
    git(tmp, &["clone", "-q", "--bare", "from", "to.git"]);
    (from, tmp.join("to.git"), shared)
}

/// A bundle file of `refs` (name=commit) made with plain git, as a hostile
/// computer could send it.
fn raw_bundle(repo: &Path, refs: &[(&str, &str)], not: &str) -> std::path::PathBuf {
    for (name, commit) in refs {
        git(repo, &["update-ref", name, commit]);
    }
    let path = repo.with_extension("bundle");
    let mut args = vec!["bundle", "create", "-q", path.to_str().unwrap()];
    args.extend(refs.iter().map(|(name, _)| *name));
    args.extend(["--not", not]);
    git(repo, &args);
    path
}

#[tokio::test]
async fn given_a_tree_with_a_dot_git_entry_should_refuse_it() {
    let tmp = tempfile::tempdir().unwrap();
    let (from, to, shared) = two_repos(tmp.path());
    let blob = {
        let mut child = std::process::Command::new("git")
            .args(["hash-object", "-w", "--stdin"])
            .current_dir(&from)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        use std::io::Write as _;
        child.stdin.take().unwrap().write_all(b"[core]\n").unwrap();
        let out = child.wait_with_output().unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let tree = {
        let mut child = std::process::Command::new("git")
            .arg("mktree")
            .current_dir(&from)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        use std::io::Write as _;
        let entry = format!("100644 blob {blob}\t.GIT\n");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(entry.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let bad = git(&from, &["commit-tree", &tree, "-p", &shared, "-m", "bad"]);
    let bundle = raw_bundle(&from, &[("refs/heads/bad", &bad)], &shared);

    let refused = import_bundle(&to, &bundle, &bad, None).await.unwrap_err();
    assert!(refused.contains("hasDotgit"), "{refused}");
    let present = std::process::Command::new("git")
        .args(["cat-file", "-e", &bad])
        .current_dir(&to)
        .status()
        .unwrap();
    assert!(!present.success(), "the hostile commit never lands");
}

#[tokio::test]
async fn given_a_bundle_with_more_than_the_commit_should_take_only_its_closure() {
    let tmp = tempfile::tempdir().unwrap();
    let (from, to, shared) = two_repos(tmp.path());
    git(&from, &["commit", "-q", "--allow-empty", "-m", "good"]);
    let good = git(&from, &["rev-parse", "HEAD"]);
    git(&from, &["commit", "-q", "--allow-empty", "-m", "junk"]);
    let junk = git(&from, &["rev-parse", "HEAD"]);
    let bundle = raw_bundle(
        &from,
        &[("refs/heads/good", &good), ("refs/heads/junk", &junk)],
        &shared,
    );

    import_bundle(&to, &bundle, &good, None).await.unwrap();
    assert_eq!(git(&to, &["cat-file", "-t", &good]), "commit");
    let junk_present = std::process::Command::new("git")
        .args(["cat-file", "-e", &junk])
        .current_dir(&to)
        .status()
        .unwrap();
    assert!(
        !junk_present.success(),
        "what the commit does not reach stays out"
    );
}

#[tokio::test]
async fn given_a_bundle_larger_than_the_room_should_land_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let (from, to, shared) = two_repos(tmp.path());
    std::fs::write(from.join("f"), vec![b'x'; 64 * 1024]).unwrap();
    git(&from, &["add", "f"]);
    git(&from, &["commit", "-q", "-m", "big"]);
    let big = git(&from, &["rev-parse", "HEAD"]);
    let bundle = create_bundle(&from, &big, std::slice::from_ref(&shared))
        .await
        .unwrap();

    let refused = import_bundle(&to, &bundle, &big, Some(16))
        .await
        .unwrap_err();
    assert!(refused.contains("room"), "{refused}");
    let present = std::process::Command::new("git")
        .args(["cat-file", "-e", &big])
        .current_dir(&to)
        .status()
        .unwrap();
    assert!(!present.success());
}

#[tokio::test]
async fn given_kept_commits_should_drop_the_reached_and_the_old() {
    let tmp = tempfile::tempdir().unwrap();
    let (from, to, _) = two_repos(tmp.path());
    let mut commits = Vec::new();
    for message in ["merged", "old", "fresh"] {
        git(&from, &["commit", "-q", "--allow-empty", "-m", message]);
        let commit = git(&from, &["rev-parse", "HEAD"]);
        git(&from, &["reset", "-q", "--hard", "HEAD~1"]);
        git(&to, &["fetch", "-q", "../from", &commit]);
        commits.push(commit);
    }
    let (merged, old, fresh) = (&commits[0], &commits[1], &commits[2]);
    keep(&to, "pushed", merged).await.unwrap();
    keep(&to, "fetched", fresh).await.unwrap();
    git(
        &to,
        &["update-ref", &format!("refs/pu/pushed/1/{old}"), old],
    );
    // Keeping again replaces the ref, not adds one.
    keep(&to, "pushed", merged).await.unwrap();
    assert_eq!(kept(&to).await.len(), 3);
    // A branch now reaches `merged`.
    git(&to, &["update-ref", "refs/heads/main", merged]);

    let now = super::now_secs();
    assert!(now > KEEP_FOR.as_secs());
    assert_eq!(expire(&to, now).await, 2);
    let left: Vec<String> = kept(&to).await.into_iter().map(|k| k.commit).collect();
    assert_eq!(left, vec![fresh.clone()]);
}

#[test]
fn given_a_mirrors_folder_should_list_only_project_mirrors() {
    let tmp = tempfile::tempdir().unwrap();
    let id = pu_core::git_identity::project_id("github.com/owner/repo");
    std::fs::create_dir(tmp.path().join(format!("{id}.git"))).unwrap();
    std::fs::create_dir(tmp.path().join("stray.git")).unwrap();
    std::fs::write(tmp.path().join("p-file.git"), "").unwrap();
    let listed: Vec<String> = mirrors_in(tmp.path())
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(listed, vec![id]);
}
