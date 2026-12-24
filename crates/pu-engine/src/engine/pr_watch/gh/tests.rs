use super::*;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Mutex;

type Answer = Box<dyn Fn(&str, &[String]) -> io::Result<Output> + Send + Sync>;

/// A fake `gh` and `git`: answers by program and arguments, and records every
/// call.
struct Fake {
    answer: Answer,
    calls: Mutex<Vec<(String, Vec<String>)>>,
}

impl Fake {
    fn new(answer: impl Fn(&str, &[String]) -> io::Result<Output> + Send + Sync + 'static) -> Self {
        Self {
            answer: Box::new(answer),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn gh_calls(&self) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| p == "gh")
            .count()
    }
}

impl Runner for Fake {
    async fn run(&self, program: &str, _cwd: &Path, args: &[String]) -> io::Result<Output> {
        self.calls
            .lock()
            .unwrap()
            .push((program.to_string(), args.to_vec()));
        (self.answer)(program, args)
    }
}

fn ok(stdout: impl ToString) -> io::Result<Output> {
    Ok(Output {
        code: Some(0),
        stdout: stdout.to_string().into_bytes(),
        stderr: Vec::new(),
    })
}

fn fail(code: i32, stdout: &str, stderr: &str) -> io::Result<Output> {
    Ok(Output {
        code: Some(code),
        stdout: stdout.as_bytes().to_vec(),
        stderr: stderr.as_bytes().to_vec(),
    })
}

fn has(args: &[String], needle: &str) -> bool {
    args.iter().any(|a| a.contains(needle))
}

fn found(number: u64) -> Found {
    Found {
        pr: PrRef {
            repo: "o/r".into(),
            number,
        },
        url: format!("https://github.com/o/r/pull/{number}"),
        title: format!("T{number}"),
    }
}

fn cwd() -> PathBuf {
    PathBuf::from(".")
}

/// Same-named branches in the base and in two forks; ours is pushed to
/// `me/r` as `feature`.
fn repository(push: Option<&'static str>) -> Fake {
    Fake::new(move |program, args| match program {
        "git" if has(args, "@{push}") => match push {
            Some(push) => ok(push),
            None => fail(128, "", "fatal: no upstream configured"),
        },
        "git" if args == ["remote"] => ok("origin\nmy/fork\n"),
        "git" if has(args, "get-url") && args.last().unwrap() == "my/fork" => {
            ok("git@github.com:me/r.git\n")
        }
        "git" if has(args, "get-url") => ok("https://github.com/o/r.git\n"),
        "gh" if args[0] == "repo" => ok(json!({"nameWithOwner": "o/r"})),
        "gh" if has(args, "head=feature") => {
            ok(json!({"data": {"repository": {"pullRequests": {"nodes": [
                {"number": 9, "url": "https://github.com/o/r/pull/9", "title": "T9", "headRepository": {"nameWithOwner": "someone/r"}},
                {"number": 8, "url": "https://github.com/o/r/pull/8", "title": "T8", "headRepository": null},
                {"number": 7, "url": "https://github.com/o/r/pull/7", "title": "T7", "headRepository": {"nameWithOwner": "Me/R"}},
                {"number": 6, "url": "https://github.com/o/r/pull/6", "title": "T6", "headRepository": {"nameWithOwner": "o/r"}},
            ]}}}}))
        }
        "gh" if has(args, "head=") => {
            ok(json!({"data": {"repository": {"pullRequests": {"nodes": []}}}}))
        }
        _ => panic!("unexpected {program} {args:?}"),
    })
}

#[tokio::test]
async fn given_a_branch_pushed_to_a_fork_should_find_the_pull_request_from_that_fork() {
    let fake = repository(Some("my/fork/feature"));
    assert_eq!(find(&fake, &cwd(), "local-name").await, Ok(Some(found(7))));
}

#[tokio::test]
async fn given_a_branch_pushed_to_the_base_should_skip_same_named_fork_branches() {
    let fake = repository(Some("origin/feature"));
    assert_eq!(find(&fake, &cwd(), "feature").await, Ok(Some(found(6))));
}

#[tokio::test]
async fn given_no_push_destination_should_look_for_the_branch_in_the_base_repository() {
    let fake = repository(None);
    assert_eq!(find(&fake, &cwd(), "feature").await, Ok(Some(found(6))));
    assert_eq!(find(&fake, &cwd(), "other").await, Ok(None));
}

#[test]
fn given_remote_urls_should_name_owner_and_repository() {
    for url in [
        "git@github.com:o/r.git",
        "https://github.com/o/r",
        "https://github.com/o/r.git/",
        "ssh://git@github.com/o/r.git",
    ] {
        assert_eq!(repo_from_url(url).as_deref(), Some("o/r"), "{url}");
    }
    assert_eq!(repo_from_url("git@github.com:r.git"), None);
}

fn pull_json() -> Value {
    json!({"data": {
        "viewer": {"login": "me"},
        "repository": {
            "collaborators": {"pageInfo": {"hasNextPage": false}, "edges": [
                {"permission": "WRITE", "node": {"login": "Alice"}},
                {"permission": "READ", "node": {"login": "reader"}},
                {"permission": "ADMIN", "node": {"login": "me"}},
            ]},
            "pullRequest": {
                "number": 702, "url": "https://github.com/o/r/pull/702", "title": "Fix tabs",
                "state": "OPEN", "mergeable": "CONFLICTING", "headRefOid": "abc123",
                "commits": {"nodes": [{"commit": {"statusCheckRollup": {"contexts": {"pageInfo": {"hasNextPage": false}, "nodes": [
                    {"__typename": "CheckRun", "name": "lint", "status": "COMPLETED", "conclusion": "FAILURE",
                     "detailsUrl": "https://github.com/o/r/runs/1", "startedAt": "2026-12-24T10:00:00Z",
                     "checkSuite": {"workflowRun": {"workflow": {"name": "CI"}}}, "isRequired": true},
                    {"__typename": "CheckRun", "name": "test", "status": "IN_PROGRESS", "conclusion": null,
                     "detailsUrl": null, "startedAt": "2026-12-24T10:00:00Z", "checkSuite": null, "isRequired": false},
                    {"__typename": "CheckRun", "name": "docs", "status": "COMPLETED", "conclusion": "SKIPPED",
                     "detailsUrl": null, "startedAt": null, "checkSuite": {"workflowRun": null}, "isRequired": false},
                    {"__typename": "StatusContext", "context": "ci/legacy", "state": "SUCCESS",
                     "targetUrl": "https://ci.example/1", "createdAt": "2026-12-24T10:00:00Z", "isRequired": false},
                    {"__typename": "SomethingNew"},
                ]}}}}]},
                "reviews": {"nodes": [
                    {"id": "R1", "state": "CHANGES_REQUESTED", "body": "Rename", "url": "https://r/1",
                     "createdAt": "2026-12-24T09:00:00Z", "submittedAt": "2026-12-24T11:00:00Z", "author": {"login": "alice"}},
                    {"id": "R2", "state": "PENDING", "body": "draft", "url": "https://r/2",
                     "createdAt": "2026-12-24T09:00:00Z", "submittedAt": null, "author": {"login": "me"}},
                    {"id": "R3", "state": "COMMENTED", "body": "", "url": "https://r/3",
                     "createdAt": "2026-12-24T09:30:00Z", "submittedAt": null, "author": {"__typename": "Bot", "login": "coderabbitai"}},
                ]},
                "reviewThreads": {"nodes": [
                    {"path": "src/a.rs", "comments": {"nodes": [
                        {"id": "T1", "body": "typo", "url": "https://t/1", "createdAt": "2026-12-24T09:00:00Z", "author": {"login": "alice"}, "pullRequestReview": {"id": "R1"}},
                        {"id": "T2", "body": "old", "url": "https://t/2", "createdAt": "2026-12-23T09:00:00Z", "author": {"login": "reader"}, "pullRequestReview": {"id": "OLD"}},
                    ]}},
                ]},
                "comments": {"nodes": [
                    {"id": "C1", "body": "hi", "url": "https://c/1", "createdAt": "2026-12-24T12:00:00Z", "author": null},
                ]},
            },
        },
    }})
}

fn reader(answer: io::Result<Output>) -> Fake {
    let answer = Mutex::new(Some(answer));
    Fake::new(move |_, args| {
        assert!(
            has(args, "number=702") && has(args, "owner=o") && has(args, "name=r"),
            "{args:?}"
        );
        answer.lock().unwrap().take().expect("one read")
    })
}

fn pr() -> PrRef {
    PrRef {
        repo: "o/r".into(),
        number: 702,
    }
}

#[tokio::test]
async fn given_a_pull_request_should_read_it_in_one_call() {
    let fake = reader(ok(pull_json()));
    let reading = read(&fake, &cwd(), &pr(), &["coderabbitai[bot]".into()])
        .await
        .unwrap();
    assert_eq!(fake.gh_calls(), 1);
    assert_eq!(
        (
            reading.number,
            reading.title.as_str(),
            reading.viewer.as_str()
        ),
        (702, "Fix tabs", "me")
    );
    assert_eq!(
        (reading.state, reading.mergeable, reading.head_sha.as_str()),
        (PrState::Open, Mergeable::Conflicting, "abc123")
    );
    assert_eq!(
        reading.checks,
        vec![
            Check {
                name: "CI / lint".into(),
                outcome: CheckOutcome::Failed,
                required: true,
                url: Some("https://github.com/o/r/runs/1".into())
            },
            Check {
                name: "test".into(),
                outcome: CheckOutcome::Pending,
                required: false,
                url: None
            },
            Check {
                name: "docs".into(),
                outcome: CheckOutcome::Neutral,
                required: false,
                url: None
            },
            Check {
                name: "ci/legacy".into(),
                outcome: CheckOutcome::Passed,
                required: false,
                url: Some("https://ci.example/1".into())
            },
        ]
    );
    let reviews: Vec<_> = reading
        .reviews
        .iter()
        .map(|r| (r.id.as_str(), r.verdict, r.author.trusted))
        .collect();
    assert_eq!(
        reviews,
        [
            ("R1", ReviewVerdict::ChangesRequested, true),
            ("R3", ReviewVerdict::Commented, true)
        ]
    );
    assert!(reading.checks_complete);
    let at = |s: &str| s.parse::<DateTime<Utc>>().unwrap();
    // Submitted, not started; a review never submitted keeps its start.
    assert_eq!(reading.reviews[0].at, at("2026-12-24T11:00:00Z"));
    assert_eq!(reading.reviews[1].at, at("2026-12-24T09:30:00Z"));
    assert_eq!(reading.comments[1].at, at("2026-12-24T12:00:00Z"));
    assert_eq!(
        reading.reviews[0]
            .comments
            .iter()
            .map(|c| c.id.as_str())
            .collect::<Vec<_>>(),
        ["T1"]
    );
    assert_eq!(
        reading.reviews[0].comments[0].path.as_deref(),
        Some("src/a.rs")
    );
    let loose: Vec<_> = reading
        .comments
        .iter()
        .map(|c| (c.id.as_str(), c.author.login.as_str(), c.author.trusted))
        .collect();
    assert_eq!(loose, [("T2", "reader", false), ("C1", "ghost", false)]);
}

#[tokio::test]
async fn given_no_push_access_should_read_the_rest_and_trust_only_allowed_bots() {
    let mut value = pull_json();
    value["data"]["repository"]["collaborators"] = Value::Null;
    value["errors"] = json!([{"type": "FORBIDDEN", "message": "Must have push access to view repository collaborators."}]);
    let fake = reader(fail(1, &value.to_string(), "gh: Must have push access"));
    let reading = read(&fake, &cwd(), &pr(), &["coderabbitai".into()])
        .await
        .unwrap();
    let trusted: Vec<_> = reading
        .reviews
        .iter()
        .map(|r| (r.author.login.as_str(), r.author.trusted))
        .collect();
    assert_eq!(trusted, [("alice", false), ("coderabbitai", true)]);
}

#[tokio::test]
async fn given_an_author_should_wake_only_for_write_access_or_a_bot() {
    let with = |list: Value, association: &str| {
        let mut value = pull_json();
        value["data"]["repository"]["collaborators"] = list;
        let comment = &mut value["data"]["repository"]["pullRequest"]["comments"]["nodes"][0];
        comment["author"] = json!({"__typename": "User", "login": "eve"});
        comment["authorAssociation"] = json!(association);
        value
    };
    let listed = |permission: &str, more: bool| {
        json!({"pageInfo": {"hasNextPage": more},
               "edges": [{"permission": permission, "node": {"login": "Eve"}}]})
    };
    let nobody = |more: bool| json!({"pageInfo": {"hasNextPage": more}, "edges": []});
    for (list, association, wakes) in [
        (listed("WRITE", false), "COLLABORATOR", true),
        (listed("READ", false), "COLLABORATOR", false),
        (nobody(false), "CONTRIBUTOR", false),
        // Who can write isn't known: GitHub's word that they belong.
        (Value::Null, "MEMBER", true),
        (Value::Null, "CONTRIBUTOR", false),
        (Value::Null, "NONE", false),
        (nobody(true), "OWNER", true),
        (nobody(true), "NONE", false),
    ] {
        let case = format!("{list} {association}");
        let fake = reader(ok(with(list, association)));
        let reading = read(&fake, &cwd(), &pr(), &[]).await.unwrap();
        let eve = reading.comments.iter().find(|c| c.author.login == "eve");
        assert_eq!(eve.unwrap().author.wakes, wakes, "{case}");
        // A review bot nobody allowed still wakes, unquoted.
        let mut reviews = reading.reviews.iter();
        let bot = reviews.find(|r| r.author.login == "coderabbitai").unwrap();
        assert!(bot.author.wakes && !bot.author.trusted, "{case}");
    }
}

#[tokio::test]
async fn given_a_user_account_named_like_an_allowed_bot_should_not_trust_it() {
    let mut value = pull_json();
    value["data"]["repository"]["collaborators"] = Value::Null;
    let reviews = &mut value["data"]["repository"]["pullRequest"]["reviews"]["nodes"];
    for review in reviews.as_array_mut().unwrap() {
        if review["author"]["login"] == "coderabbitai" {
            review["author"]["__typename"] = json!("User");
        }
    }
    let reading = read(&reader(ok(value)), &cwd(), &pr(), &["coderabbitai".into()])
        .await
        .unwrap();
    let impostor = reading
        .reviews
        .iter()
        .find(|r| r.author.login == "coderabbitai");
    assert!(!impostor.unwrap().author.trusted);
}

#[tokio::test]
async fn given_merged_and_closed_states_should_read_them() {
    for (state, expected) in [("MERGED", PrState::Merged), ("CLOSED", PrState::Closed)] {
        let mut value = pull_json();
        value["data"]["repository"]["pullRequest"]["state"] = json!(state);
        value["data"]["repository"]["pullRequest"]["commits"] = json!({"nodes": []});
        let reading = read(&reader(ok(value)), &cwd(), &pr(), &[]).await.unwrap();
        assert_eq!(reading.state, expected);
        assert!(reading.checks.is_empty());
    }
}

#[tokio::test]
async fn given_gh_failures_should_tell_missing_signed_out_rate_limited_and_failed_apart() {
    let limited =
        json!({"errors": [{"type": "RATE_LIMITED", "message": "API rate limit exceeded"}]})
            .to_string();
    let cases: Vec<(io::Result<Output>, GhError)> = vec![
        (Err(io::Error::new(io::ErrorKind::NotFound, "no gh")), GhError::Missing),
        (fail(4, "", "To get started with GitHub CLI, please run:  gh auth login"), GhError::SignedOut),
        (fail(1, "", "HTTP 401: Bad credentials\nTry authenticating with:  gh auth login"), GhError::SignedOut),
        (fail(1, &limited, ""), GhError::RateLimited),
        (fail(1, "", "HTTP 403: You have exceeded a secondary rate limit"), GhError::RateLimited),
        (fail(1, "", "HTTP 502: Bad Gateway\nmore"), GhError::Failed("HTTP 502: Bad Gateway".into())),
        (
            fail(1, &json!({"data": {"viewer": {"login": "me"}, "repository": null}, "errors": [{"type": "NOT_FOUND", "message": "Could not resolve to a Repository"}]}).to_string(), ""),
            GhError::Failed("repository o/r not found".into()),
        ),
        (fail(1, &json!({"errors": [{"message": "Something went wrong"}]}).to_string(), "gh: Something"), GhError::Failed("Something went wrong".into())),
    ];
    for (answer, expected) in cases {
        let fake = reader(answer);
        assert_eq!(read(&fake, &cwd(), &pr(), &[]).await, Err(expected));
    }
}

#[tokio::test]
async fn given_find_failing_in_gh_should_say_why() {
    let fake = Fake::new(|_, _| fail(4, "", ""));
    assert_eq!(
        find(&fake, &cwd(), "feature").await,
        Err(GhError::SignedOut)
    );
}

#[tokio::test]
async fn given_no_gh_program_should_report_it_missing() {
    let error = Programs::default()
        .run("pu-no-such-program-for-pr-watch", &cwd(), &[])
        .await
        .unwrap_err();
    assert_eq!(spawn_error(error), GhError::Missing);
}

#[cfg(unix)]
#[tokio::test]
async fn given_a_real_program_should_capture_its_exit_code_output_and_prompt_guards() {
    let output = Programs::default()
        .run(
            "sh",
            &cwd(),
            &strings(&[
                "-c",
                "printf \"$GH_PROMPT_DISABLED\"; echo oops >&2; exit 3",
            ]),
        )
        .await
        .unwrap();
    assert_eq!(
        (
            output.code,
            output.stdout.as_slice(),
            output.stderr.as_slice()
        ),
        (Some(3), &b"1"[..], &b"oops\n"[..])
    );
}

fn runs(nodes: Value, has_next_page: bool) -> Value {
    let mut value = pull_json();
    value["data"]["repository"]["pullRequest"]["commits"]["nodes"][0]["commit"]["statusCheckRollup"]
        ["contexts"] = json!({"pageInfo": {"hasNextPage": has_next_page}, "nodes": nodes});
    value
}

fn run(name: &str, conclusion: Option<&str>, started: Option<&str>) -> Value {
    json!({"__typename": "CheckRun", "name": name,
           "status": if conclusion.is_some() { "COMPLETED" } else { "QUEUED" },
           "conclusion": conclusion, "detailsUrl": null, "startedAt": started,
           "checkSuite": {"workflowRun": {"workflow": {"name": "CI"}}}, "isRequired": false})
}

async fn outcomes(value: Value) -> Vec<(String, CheckOutcome)> {
    let reading = read(&reader(ok(value)), &cwd(), &pr(), &[]).await.unwrap();
    reading
        .checks
        .into_iter()
        .map(|c| (c.name, c.outcome))
        .collect()
}

#[tokio::test]
async fn given_several_runs_of_one_check_should_keep_only_the_newest() {
    let value = runs(
        json!([
            run("test", Some("SUCCESS"), Some("2026-12-24T10:05:00Z")),
            run("test", Some("FAILURE"), Some("2026-12-24T10:00:00Z")),
            run("lint", Some("FAILURE"), Some("2026-12-24T10:00:00Z")),
            run("lint", None, None),
            {"__typename": "StatusContext", "context": "test", "state": "FAILURE",
             "targetUrl": null, "createdAt": "2026-12-24T09:00:00Z", "isRequired": false},
        ]),
        false,
    );
    assert_eq!(
        outcomes(value).await,
        [
            ("CI / test".to_string(), CheckOutcome::Passed),
            ("CI / lint".to_string(), CheckOutcome::Pending),
            ("test".to_string(), CheckOutcome::Failed),
        ]
    );
}

#[tokio::test]
async fn given_a_cancelled_run_should_read_it_as_cancelled_not_failed() {
    let value = runs(
        json!([run("test", Some("CANCELLED"), Some("2026-12-24T10:00:00Z"))]),
        false,
    );
    assert_eq!(
        outcomes(value).await,
        [("CI / test".to_string(), CheckOutcome::Cancelled)]
    );
}

#[tokio::test]
async fn given_more_checks_than_one_page_should_mark_the_list_incomplete() {
    let value = runs(
        json!([run("test", Some("SUCCESS"), Some("2026-12-24T10:00:00Z"))]),
        true,
    );
    let reading = read(&reader(ok(value)), &cwd(), &pr(), &[]).await.unwrap();
    assert!(!reading.checks_complete);
}

#[tokio::test]
async fn given_a_deleted_folder_should_fail_the_read_without_calling_gh_missing() {
    let gone = tempfile::TempDir::new().unwrap().path().join("gone");
    let error = Programs::default()
        .run("git", &gone, &[])
        .await
        .unwrap_err();
    assert!(matches!(spawn_error(error), GhError::Failed(detail) if detail.ends_with("is gone")));
}

#[test]
fn given_the_login_path_should_run_gh_on_it_without_a_hooks_git_variables() {
    let programs = Programs {
        path: Some("/login/bin:/opt/homebrew/bin".into()),
    };
    let command = programs.command("gh", &cwd(), &strings(&["api", "graphql"]));
    let env: std::collections::HashMap<_, _> = command
        .as_std()
        .get_envs()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value.map(|v| v.to_owned()),
            )
        })
        .collect();
    assert_eq!(
        env["PATH"].as_deref(),
        Some(std::ffi::OsStr::new("/login/bin:/opt/homebrew/bin"))
    );
    for hook in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_CONFIG_COUNT",
    ] {
        assert_eq!(env.get(hook), Some(&None), "{hook} is removed");
    }
    assert_eq!(
        env["GH_PROMPT_DISABLED"].as_deref(),
        Some(std::ffi::OsStr::new("1"))
    );
}

#[cfg(unix)]
#[tokio::test]
async fn given_gh_only_on_the_login_path_should_find_it_as_under_launchd() {
    use std::os::unix::fs::PermissionsExt;
    let bin = tempfile::TempDir::new().unwrap();
    // A name no machine has, standing in for Homebrew's gh.
    let name = "pu-pr-watch-test-gh";
    let gh = bin.path().join(name);
    std::fs::write(&gh, "#!/bin/sh\necho found\n").unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    // The daemon's own PATH under launchd: no gh there.
    let launchd = Programs {
        path: Some("/usr/bin:/bin:/usr/sbin:/sbin".into()),
    };
    let error = launchd.run(name, &cwd(), &[]).await.unwrap_err();
    assert_eq!(spawn_error(error), GhError::Missing);
    let login = Programs {
        path: Some(format!("{}:/usr/bin:/bin", bin.path().display())),
    };
    let output = login.run(name, &cwd(), &[]).await.unwrap();
    assert_eq!(output.stdout, b"found\n");
}
