use std::path::Path;

use pu_core::protocol::{Request, Response, SOURCE_UNAVAILABLE};
use tempfile::TempDir;

use super::*;

fn git(dir: &Path, args: &[&str]) -> String {
    let output = pu_core::git_env::git()
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// A bare origin, a checkout of it registered with a fresh engine, and a
/// second clone that can make commits the checkout has not seen.
struct Repos {
    engine: Engine,
    root: String,
    other: std::path::PathBuf,
    _tmp: TempDir,
}

async fn repos() -> Repos {
    let tmp = TempDir::new().unwrap();
    let seed = tmp.path().join("seed");
    std::fs::create_dir(&seed).unwrap();
    git(&seed, &["init", "-q", "-b", "main"]);
    git(&seed, &["commit", "-q", "--allow-empty", "-m", "first"]);
    git(tmp.path(), &["clone", "-q", "--bare", "seed", "origin.git"]);
    git(tmp.path(), &["clone", "-q", "origin.git", "here"]);
    git(tmp.path(), &["clone", "-q", "origin.git", "other"]);
    let root = pu_core::canon::canonicalize(tmp.path().join("here"))
        .unwrap()
        .to_string_lossy()
        .to_string();
    let engine = Engine::new();
    engine
        .handle_request(Request::Init {
            project_root: root.clone(),
        })
        .await;
    Repos {
        engine,
        root,
        other: tmp.path().join("other"),
        _tmp: tmp,
    }
}

fn code(response: Result<(), Response>) -> String {
    match response {
        Ok(()) => "ok".into(),
        Err(Response::Error { code, .. }) => code,
        Err(other) => format!("{other:?}"),
    }
}

#[test]
fn given_ids_should_take_only_full_lowercase_commit_ids() {
    assert!(is_full_commit(&"a".repeat(40)));
    assert!(is_full_commit(&"0".repeat(64)));
    for not in [
        "abc1234",
        "main",
        &"A".repeat(40),
        &"g".repeat(40),
        &"a".repeat(41),
    ] {
        assert!(!is_full_commit(not), "{not}");
    }
}

#[tokio::test]
async fn given_a_commit_only_on_the_remote_should_fetch_it_and_one_nowhere_should_refuse() {
    let r = repos().await;
    let here = git(Path::new(&r.root), &["rev-parse", "HEAD"]);
    assert_eq!(
        code(
            r.engine
                .obtain_commit(&r.root, &here, &LaunchedBy::Local)
                .await
        ),
        "ok"
    );

    git(&r.other, &["commit", "-q", "--allow-empty", "-m", "pushed"]);
    git(&r.other, &["push", "-q", "origin", "main"]);
    let pushed = git(&r.other, &["rev-parse", "HEAD"]);
    assert_eq!(
        code(
            r.engine
                .obtain_commit(&r.root, &pushed, &LaunchedBy::Local)
                .await
        ),
        "ok"
    );
    git(
        Path::new(&r.root),
        &["cat-file", "-e", &format!("{pushed}^{{commit}}")],
    );

    git(
        &r.other,
        &["commit", "-q", "--allow-empty", "-m", "never pushed"],
    );
    let unpushed = git(&r.other, &["rev-parse", "HEAD"]);
    match r
        .engine
        .obtain_commit(&r.root, &unpushed, &LaunchedBy::Local)
        .await
    {
        Err(Response::Error { code, message, .. }) => {
            assert_eq!(code, SOURCE_UNAVAILABLE);
            assert!(message.contains("remote origin"), "{message}");
        }
        other => panic!("expected SOURCE_UNAVAILABLE, got {other:?}"),
    }
    assert_eq!(
        code(
            r.engine
                .obtain_commit(&r.root, &here[..12], &LaunchedBy::Local)
                .await
        ),
        "INVALID_ARGUMENT"
    );
}

#[tokio::test]
async fn given_a_base_commit_should_start_the_worktree_exactly_there() {
    let r = repos().await;
    git(&r.other, &["commit", "-q", "--allow-empty", "-m", "pushed"]);
    git(&r.other, &["push", "-q", "origin", "main"]);
    let pushed = git(&r.other, &["rev-parse", "HEAD"]);
    let spawn: Request = serde_json::from_value(serde_json::json!({
        "type": "spawn", "project_root": r.root, "agent": "terminal", "prompt": "",
        "command": waits(30), "name": "exact", "base": "main", "base_commit": pushed,
    }))
    .unwrap();
    let Response::SpawnResult {
        worktree_id: Some(worktree),
        ..
    } = r.engine.handle_request(spawn).await
    else {
        panic!("spawn failed");
    };
    let manifest = pu_core::manifest::read_manifest(Path::new(&r.root)).unwrap();
    let path = &manifest.worktrees[&worktree].path;
    assert_eq!(git(Path::new(path), &["rev-parse", "HEAD"]), pushed);
    // The local main stays where it was: only the worktree moved.
    assert_ne!(git(Path::new(&r.root), &["rev-parse", "main"]), pushed);

    // An exact commit is for a new top-level worktree only.
    let root_spawn: Request = serde_json::from_value(serde_json::json!({
        "type": "spawn", "project_root": r.root, "agent": "terminal", "prompt": "",
        "command": waits(30), "root": true, "base_commit": pushed,
    }))
    .unwrap();
    assert!(matches!(
        r.engine.handle_request(root_spawn).await,
        Response::Error { code, .. } if code == "INVALID_ARGUMENT"
    ));
    r.engine
        .kill_all_sessions(std::time::Duration::from_secs(1))
        .await;
}

/// A command that runs for `secs` seconds, on this platform.
fn waits(secs: u32) -> String {
    if cfg!(windows) {
        format!("powershell.exe -NoProfile -NonInteractive -Command Start-Sleep {secs}")
    } else {
        format!("sleep {secs}")
    }
}
