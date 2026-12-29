//! The tools that act on agents, worktrees, pages, simulators and the
//! person's screen: what each asks of the daemon, and what it says of the
//! answer.

use pu_core::conversation::{ActionResult, Conversation, ConversationAction};
use pu_core::protocol::{
    BrowserDriver, BrowserOp, Request, Response, SimOp, SimTarget, TriggerReport, TriggerSwitch,
    WorkspaceCommand,
};
use rmcp::model::ContentBlock;

use super::tests::{daemon, join_mesh, mesh};
use super::*;

type Asked = Arc<Mutex<Vec<Request>>>;

struct Fake {
    dir: tempfile::TempDir,
    tools: PurePoint,
    asked: Asked,
}

/// A daemon that answers with `answer`, else as a mesh of here and studio
/// does, and keeps what it was asked.
fn fake(answer: impl Fn(&Request) -> Option<Value> + Send + Sync + 'static) -> Fake {
    let asked = Asked::default();
    let keep = asked.clone();
    let (dir, tools) = daemon(move |line| {
        let peer = line["type"] == "mesh_peer_call";
        let inner = if peer { &line["request"] } else { line };
        let request: Request = serde_json::from_value(inner.clone()).unwrap();
        let answer = answer(&request).or_else(|| {
            if line["type"] == "resolve_agent" && line["agent_id"] == "ag-me" {
                return Some(json!({"type": "agent_resolved", "agent_id": "ag-me",
                    "project_root": "/work", "worktree_id": null, "mode": "chat"}));
            }
            mesh(line, &["here", "studio"])
        });
        // No answer at all.
        let answer = answer.filter(|answer| *answer != json!("never"));
        let looks_up = matches!(request, Request::ResolveAgent { .. } | Request::MeshStatus);
        if !looks_up {
            lock(&keep).push(request);
        }
        answer
    });
    Fake { dir, tools, asked }
}

impl Fake {
    /// What the agent `ag-me` gets.
    async fn result(&self, name: &str, arguments: Value) -> CallToolResult {
        let call = Call {
            name: name.into(),
            arguments: serde_json::from_value(arguments).unwrap(),
            caller: Caller {
                agent: Some("ag-me".into()),
                permissions: None,
            },
            ..Default::default()
        };
        match self.tools.call(call).await.unwrap() {
            CallToolResponse::Complete(result) => result,
            other => panic!("not finished: {other:?}"),
        }
    }

    async fn call(&self, name: &str, arguments: Value) -> Value {
        self.result(name, arguments)
            .await
            .structured_content
            .unwrap()
    }

    /// The code it was refused with.
    async fn refused(&self, name: &str, arguments: Value) -> String {
        let answer = self.call(name, arguments).await;
        let code = answer["error"]["code"].as_str();
        code.unwrap_or_else(|| panic!("{answer:#}")).to_owned()
    }

    /// What was asked since the last time, without the check of the caller's
    /// sandbox.
    fn asked(&self) -> Vec<Request> {
        let mut asked = std::mem::take(&mut *lock(&self.asked));
        asked.retain(
            |one| !matches!(one, Request::ConversationGet { agent_id, .. } if agent_id == "ag-me"),
        );
        asked
    }

    fn browsed(&self) -> Vec<BrowserOp> {
        let ops = self.asked().into_iter().filter_map(|one| match one {
            Request::Browser { op, .. } => Some(op),
            _ => None,
        });
        ops.collect()
    }

    fn simmed(&self) -> Vec<SimOp> {
        let ops = self.asked().into_iter().filter_map(|one| match one {
            Request::Sim { op, .. } => Some(op),
            _ => None,
        });
        ops.collect()
    }

    fn arranged(&self) -> Vec<WorkspaceCommand> {
        let ops = self.asked().into_iter().filter_map(|one| match one {
            Request::Workspace { command, .. } => Some(command),
            _ => None,
        });
        ops.collect()
    }
}

fn no(code: &str) -> Option<Value> {
    Some(json!({"type": "error", "code": code, "message": format!("it said {code}")}))
}

fn json_of(response: Response) -> Option<Value> {
    Some(json!(response))
}

// Chats

/// A chat with something to ask, choose from and go back to.
fn chat(changes: Value) -> Value {
    let thread = serde_json::from_value(json!({"driver": "claude"})).unwrap();
    let blank = Conversation::new("ag-here", thread, Default::default());
    let mut snapshot = json!(blank.snapshot());
    for (key, value) in changes.as_object().unwrap() {
        match (key.as_str(), value) {
            ("session", Value::Object(session)) => {
                for (key, value) in session {
                    snapshot["session"][key] = value.clone();
                }
            }
            _ => snapshot[key] = value.clone(),
        }
    }
    json!({"type": "conversation", "agent_id": "ag-here", "snapshot": snapshot})
}

fn with_chat(changes: Value) -> Fake {
    let chat = chat(changes);
    fake(move |request| match request {
        Request::ConversationGet { agent_id, .. } if agent_id == "ag-here" => Some(chat.clone()),
        Request::ConversationAction { action, .. } => json_of(Response::ConversationActionResult {
            agent_id: "ag-here".into(),
            result: match action {
                ConversationAction::Fork { .. } => ActionResult::Spawned {
                    agent_id: "ag-copy".into(),
                },
                _ => ActionResult::Ok,
            },
        }),
        Request::ConversationRespond { .. }
        | Request::ConversationSetModel { .. }
        | Request::ConversationSetMode { .. }
        | Request::ConversationSetEffort { .. }
        | Request::ConversationSetSetting { .. } => Some(json!({"type": "ok"})),
        _ => None,
    })
}

/// Both requests take the project, which an agent's ID doesn't say.
#[tokio::test]
async fn given_suspend_and_resume_should_name_the_agents_project() {
    let ended = Arc::new(Mutex::new(false));
    let has_ended = ended.clone();
    let fake = fake(move |request| match request {
        Request::Suspend { .. } => {
            let suspended = if *lock(&has_ended) {
                &[][..]
            } else {
                &["ag-here"]
            };
            Some(json!({"type": "suspend_result", "suspended": suspended}))
        }
        Request::Resume { .. } => Some(json!({"type": "ok"})),
        _ => None,
    });
    let agent = json!({"agent": "ag-here"});
    assert_eq!(
        fake.call("agent_suspend", agent.clone()).await["state"],
        "suspended"
    );
    assert!(
        matches!(&fake.asked()[..], [Request::Suspend { project_root, .. }]
        if project_root == "/work")
    );
    assert_eq!(fake.call("agent_resume", agent).await["state"], "resumed");
    assert!(
        matches!(&fake.asked()[..], [Request::Resume { project_root, op_id: None, .. }]
        if project_root == "/work")
    );
    let me = json!({"agent": "ag-me"});
    assert_eq!(fake.refused("agent_suspend", me).await, "INVALID_ARGUMENT");
    assert!(fake.asked().is_empty());
    *lock(&ended) = true;
    let not_running = fake
        .call("agent_suspend", json!({"agent": "ag-here"}))
        .await;
    assert_eq!(not_running["state"], "was_not_running");
}

#[tokio::test]
async fn given_keys_should_type_in_a_terminal_and_never_in_a_chat() {
    let terminal = fake(|request| match request {
        Request::ConversationGet { .. } => no("NOT_A_CHAT"),
        Request::Input { .. } => Some(json!({"type": "ok"})),
        _ => None,
    });
    let keys = json!({"agent": "ag-here", "text": "yes", "keys": "Enter C-c"});
    let typed = terminal.call("agent_keys", keys.clone()).await;
    assert_eq!(typed["state"], "typed_into_terminal", "{typed:#}");
    let asked = terminal.asked();
    assert!(
        asked.iter().any(
            |one| matches!(one, Request::Input { data, submit: false, .. } if data == b"yes\r\x03")
        ),
        "{asked:?}"
    );
    let unknown = json!({"agent": "ag-here", "keys": "Hyper-q"});
    assert_eq!(
        terminal.refused("agent_keys", unknown).await,
        "INVALID_ARGUMENT"
    );

    let chat = with_chat(json!({}));
    assert_eq!(chat.refused("agent_keys", keys).await, "INVALID_ARGUMENT");
    let asked = chat.asked();
    assert!(!asked.iter().any(|one| matches!(one, Request::Input { .. })));
}

#[tokio::test]
async fn given_an_approval_should_answer_it_with_an_option_it_has() {
    let request = json!({
        "id": "r-1", "kind": "command", "title": "git push", "status": "pending",
        "options": [{"id": "yes", "label": "Allow", "kind": "allow_once"},
                    {"id": "no", "label": "Deny", "kind": "deny"}],
    });
    let fake = with_chat(json!({"requests": [request]}));
    let answer = json!({"agent": "ag-here", "option": "Deny", "reason": "not yet"});
    let answered = fake.call("agent_respond", answer).await;
    assert_eq!(answered["state"], "answered", "{answered:#}");
    let asked = fake.asked();
    let Some(Request::ConversationRespond {
        request_id,
        decision,
        ..
    }) = asked.last()
    else {
        panic!("{asked:?}");
    };
    assert_eq!(
        (request_id.as_str(), decision.option_id.as_deref()),
        ("r-1", Some("no"))
    );
    assert_eq!(decision.text.as_deref(), Some("not yet"));

    for (wrong, code) in [
        (json!({"agent": "ag-here"}), "INVALID_ARGUMENT"),
        (
            json!({"agent": "ag-here", "option": "Maybe"}),
            "INVALID_ARGUMENT",
        ),
        (
            json!({"agent": "ag-here", "request": "r-9", "option": "Allow"}),
            "NO_SUCH_REQUEST",
        ),
        (
            json!({"agent": "ag-me", "option": "Allow"}),
            "INVALID_ARGUMENT",
        ),
    ] {
        assert_eq!(fake.refused("agent_respond", wrong).await, code);
    }
    let asked = fake.asked();
    let answered = |one: &Request| matches!(one, Request::ConversationRespond { .. });
    assert!(!asked.iter().any(answered), "{asked:?}");
}

#[tokio::test]
async fn given_questions_should_take_an_answer_to_each() {
    let option = |label: &str| json!({"label": label});
    let request = json!({
        "id": "r-2", "kind": "question", "title": "Which?", "status": "pending",
        "questions": [
            {"id": "q1", "question": "Database?", "options": [option("sqlite"), option("pg")]},
            {"id": "q2", "question": "Which parts?", "options": [option("a"), option("b")],
             "multi_select": true, "allow_custom": true},
        ],
    });
    let fake = with_chat(json!({"requests": [request]}));
    for wrong in [
        json!([["sqlite"]]),
        json!([["mysql"], ["a"]]),
        json!([["sqlite", "pg"], ["a"]]),
        json!([["sqlite"], []]),
    ] {
        let answer = json!({"agent": "ag-here", "answers": wrong});
        let refused = fake.call("agent_respond", answer).await;
        assert_eq!(refused["error"]["code"], "INVALID_ARGUMENT", "{refused:#}");
        assert_eq!(refused["error"]["waiting_on"].as_array().unwrap().len(), 1);
    }
    let answer = json!({"agent": "ag-here", "answers": [["pg"], ["a", "my own"]]});
    assert_eq!(
        fake.call("agent_respond", answer).await["state"],
        "answered"
    );
    let asked = fake.asked();
    let Some(Request::ConversationRespond { decision, .. }) = asked.last() else {
        panic!("{asked:?}");
    };
    assert_eq!(decision.answers["q2"], ["a", "my own"]);
}

/// What it is asked approval for is not its own to say.
#[tokio::test]
async fn given_ones_own_mode_should_leave_it_to_the_person() {
    let chat = chat(session());
    let fake = fake(move |request| match request {
        Request::ConversationGet { .. } => Some(chat.clone()),
        _ => Some(json!({"type": "ok"})),
    });
    for mine in [
        json!({"agent": "ag-me", "mode": "auto"}),
        json!({"agent": "ag-me", "effort": "high", "setting": {"id": "fast", "value": "true"}}),
    ] {
        let refused = fake.refused("agent_configure", mine).await;
        assert_eq!(refused, "INVALID_ARGUMENT");
    }
    let looked = |one: &Request| matches!(one, Request::ConversationGet { .. });
    assert!(fake.asked().iter().all(looked));
    let effort = json!({"agent": "ag-me", "effort": "high"});
    assert!(fake.call("agent_configure", effort).await["error"].is_null());
}

fn session() -> Value {
    json!({"session": {
        "models": [{"id": "opus-5", "label": "Opus 5"}], "current_model": "opus-5",
        "modes": [{"id": "plan", "label": "Plan"}, {"id": "auto", "label": "Auto"}],
        "efforts": [{"id": "high", "label": "High"}],
        "settings": [{"id": "fast", "label": "Fast mode", "kind": "toggle", "current": "false"}],
        "rewind_options": [
            {"id": "chat", "label": "Chat", "description": "", "restores_files": false,
             "rewinds_conversation": true},
            {"id": "both", "label": "Both", "description": "", "restores_files": true,
             "rewinds_conversation": true}],
    }, "items": [
        {"id": "i-1", "status": "completed", "type": "user_message", "text": "first",
         "rewind": ["chat", "both"]},
        {"id": "i-2", "status": "completed", "type": "user_message", "text": "second"},
    ]})
}

#[tokio::test]
async fn given_a_setup_should_show_the_choices_and_change_all_or_nothing() {
    let fake = with_chat(session());
    let shown = fake
        .call("agent_configure", json!({"agent": "ag-here"}))
        .await;
    assert_eq!(shown["model"], "opus-5", "{shown:#}");
    assert_eq!(shown["offered"]["modes"][1]["id"], "auto");
    assert_eq!(
        shown["offered"]["settings"][0]["values"],
        json!(["true", "false"])
    );
    fake.asked();

    // The mode is wrong, so the model stays too.
    let wrong = json!({"agent": "ag-here", "model": "opus-5", "mode": "yolo"});
    let refused = fake.call("agent_configure", wrong).await;
    assert_eq!(
        refused["error"]["offered"],
        json!(["plan", "auto"]),
        "{refused:#}"
    );
    let only_looked = |one: &Request| matches!(one, Request::ConversationGet { .. });
    assert!(fake.asked().iter().all(only_looked));

    let change = json!({"agent": "ag-here", "mode": "Plan", "effort": "high",
                        "setting": {"id": "fast", "value": "true"}});
    let changed = fake.call("agent_configure", change).await;
    // This one goes on with what it had until it is sent something.
    assert_eq!(
        changed["from_the_next_message"],
        json!({"mode": "plan", "effort": "high", "fast": "true"}),
        "{changed:#}"
    );
    let asked = fake.asked();
    let changes: Vec<_> = asked.iter().filter(|one| !only_looked(one)).collect();
    assert!(
        matches!(changes[..], [
            Request::ConversationSetMode { mode, .. },
            Request::ConversationSetEffort { effort, .. },
            Request::ConversationSetSetting { setting_id, value, .. },
        ] if mode == "plan" && effort == "high" && setting_id == "fast" && value == "true"),
        "{changes:?}"
    );
}

#[tokio::test]
async fn given_a_rewind_should_leave_files_alone_unless_asked() {
    let fake = with_chat(session());
    let actions = |fake: &Fake| -> Vec<ConversationAction> {
        let actions = fake.asked().into_iter().filter_map(|one| match one {
            Request::ConversationAction { action, .. } => Some(action),
            _ => None,
        });
        actions.collect()
    };
    let list = fake.call("agent_rewind", json!({"agent": "ag-here"})).await;
    assert_eq!(list["messages"].as_array().unwrap().len(), 2, "{list:#}");
    assert!(list["messages"][1].get("ways").is_none());
    assert_eq!(list["default_way"], "chat");
    assert!(actions(&fake).is_empty());

    for (way, expected) in [(json!(null), "chat"), (json!("both"), "both")] {
        let back = json!({"agent": "ag-here", "to": "i-1", "way": way});
        assert_eq!(fake.call("agent_rewind", back).await["state"], "rewound");
        assert!(
            matches!(&actions(&fake)[..], [ConversationAction::Rewind { item_id, option_id }]
            if item_id == "i-1" && option_id == expected)
        );
    }
    for to in ["i-2", "i-9"] {
        let back = json!({"agent": "ag-here", "to": to});
        assert_eq!(fake.refused("agent_rewind", back).await, "INVALID_ARGUMENT");
    }
    let redo = json!({"agent": "ag-here", "redo": true});
    assert_eq!(fake.call("agent_rewind", redo).await["state"], "redone");
    assert!(matches!(&actions(&fake)[..], [ConversationAction::Redo]));

    let copy = fake
        .call("agent_fork", json!({"agent": "ag-here", "at": "i-1"}))
        .await;
    assert_eq!(copy["id"], "ag-copy", "{copy:#}");
    assert!(
        matches!(&actions(&fake)[..], [ConversationAction::Fork { at_item_id: Some(at) }]
        if at == "i-1")
    );
}

// Worktrees

fn with_worktree(commits_only_here: Arc<Mutex<u32>>, inside: &'static str) -> Fake {
    // Someone pushes to its branch after the first look at the git host.
    let looks = std::sync::atomic::AtomicU32::new(0);
    fake(move |request| match request {
        Request::HostBranch { .. } => {
            let look = looks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let tip = if look == 0 { "tip-1" } else { "tip-2" };
            Some(json!({"type": "host_branch",
                "branch": {"tip": tip, "commits_only_there": 3}}))
        }
        Request::Inventory { .. } => {
            let mut answer = mesh(&json!({"type": "inventory"}), &["here"]).unwrap();
            answer["agents"] = json!([]);
            answer["worktrees"] = json!([{
                "project_root": "/work", "id": "wt-one", "name": "one", "branch": "pu/one",
                "base_branch": "main", "path": "/work/one", "status": "active",
                "created_at": "2026-12-25T00:00:00Z", "agent_ids": [inside],
                "counts": answer["summary"],
            }]);
            Some(answer)
        }
        Request::WorktreeChanges { file, .. } => Some(json!({
            "type": "worktree_changes", "changes": {
                "worktree_id": "wt-one", "branch": "pu/one", "base_branch": "main",
                "commits_only_here": *lock(&commits_only_here),
                "state": format!("s-{}", lock(&commits_only_here)),
                "ignored": [".env.local"],
                "patch": file.as_ref().map(|_| "@@ -1 +1 @@\n-a\n+b\n"),
                "files": [
                    {"path": "a.rs", "added": 1, "removed": 1, "uncommitted": true,
                     "untracked": false},
                    {"path": "new.rs", "added": null, "removed": null, "uncommitted": true,
                     "untracked": true},
                    {"path": "logo.png", "added": null, "removed": null, "uncommitted": false,
                     "untracked": false},
                ],
            },
        })),
        Request::DeleteWorktreeLocal { .. } => json_of(Response::DeleteWorktreeResult {
            worktree_id: "wt-one".into(),
            killed_agents: vec![inside.into()],
            branch_deleted: true,
            remote_deleted: false,
            directory_removed: true,
            error: None,
        }),
        Request::DeleteWorktree { agreed, .. } => {
            let tip = agreed.as_ref().unwrap().host_branch.as_deref();
            assert_eq!(tip, Some("tip-2"));
            json_of(Response::DeleteWorktreeResult {
                worktree_id: "wt-one".into(),
                killed_agents: Vec::new(),
                branch_deleted: true,
                remote_deleted: true,
                directory_removed: true,
                error: None,
            })
        }
        _ => None,
    })
}

#[tokio::test]
async fn given_a_diff_should_list_the_files_and_give_one_files_patch() {
    let fake = with_worktree(Default::default(), "ag-in");
    let diff = fake
        .call("worktree_diff", json!({"worktree": "wt-one"}))
        .await;
    assert_eq!(diff["changed_files"], 3, "{diff:#}");
    assert_eq!((&diff["added"], &diff["base"]), (&json!(1), &json!("main")));
    let files = diff["files"].as_array().unwrap();
    assert!(
        files
            .iter()
            .any(|file| file["path"] == "new.rs" && file["new"] == true)
    );
    assert!(
        files
            .iter()
            .any(|file| file["path"] == "logo.png" && file["binary"] == true)
    );
    let one = json!({"worktree": "wt-one", "file": "a.rs"});
    let patch = fake.call("worktree_diff", one).await;
    assert_eq!(patch["patch"], "@@ -1 +1 @@\n-a\n+b\n", "{patch:#}");
}

#[tokio::test]
async fn given_a_removal_should_say_first_what_would_be_lost() {
    let commits = Arc::new(Mutex::new(2));
    let fake = with_worktree(commits.clone(), "ag-in");
    let deletions = |fake: &Fake| {
        let asked = fake.asked();
        let deletes = |one: &&Request| matches!(one, Request::DeleteWorktreeLocal { .. });
        asked.iter().filter(deletes).count()
    };
    let remove = async |confirm: Option<&Value>| {
        let mut remove = json!({"worktree": "wt-one"});
        if let Some(confirm) = confirm {
            remove["confirm"] = confirm.clone();
        }
        fake.call("worktree_remove", remove).await
    };
    let first = remove(None).await;
    assert_eq!(first["state"], "not_removed_yet", "{first:#}");
    let loss = &first["would_be_lost"];
    assert_eq!(loss["commits_on_no_other_branch"], 2);
    assert_eq!(loss["uncommitted_files"]["count"], 2);
    assert_eq!(loss["ignored_files"]["some"], json!([".env.local"]));
    assert_eq!(loss["agents"], json!(["ag-in"]));
    assert_eq!(deletions(&fake), 0);

    // Another commit since: what was confirmed is not what would go now.
    *lock(&commits) = 3;
    let changed = remove(Some(&first["confirm"])).await;
    assert_eq!(changed["state"], "changed_since", "{changed:#}");
    assert_eq!(deletions(&fake), 0);

    let removed = remove(Some(&changed["confirm"])).await;
    assert_eq!(removed["state"], "removed", "{removed:#}");
    assert_eq!(removed["ended_agents"], json!(["ag-in"]));
    let agreed = fake.asked().into_iter().find_map(|request| match request {
        Request::DeleteWorktreeLocal { agreed, .. } => agreed,
        _ => None,
    });
    assert_eq!(agreed.unwrap().state.as_deref(), Some("s-3"));

    // What was agreed to for this machine isn't agreed to for the git host.
    let everywhere = json!({"worktree": "wt-one", "remote_branch": true,
        "confirm": changed["confirm"]});
    let more = fake.call("worktree_remove", everywhere).await;
    assert_eq!(more["state"], "changed_since", "{more:#}");
    let there = &more["would_be_lost"]["branch_on_git_host"];
    assert_eq!(
        *there,
        json!({"at": "tip-1", "commits_on_no_other_branch": 3})
    );
    let everywhere = json!({"worktree": "wt-one", "remote_branch": true,
        "confirm": more["confirm"]});
    let more = fake.call("worktree_remove", everywhere).await;
    assert_eq!(more["state"], "changed_since", "{more:#}");
    let everywhere = json!({"worktree": "wt-one", "remote_branch": true,
        "confirm": more["confirm"]});
    let removed = fake.call("worktree_remove", everywhere).await;
    assert_eq!(removed["branch_on_git_host_deleted"], true, "{removed:#}");

    let own = with_worktree(commits, "ag-me");
    let mine = json!({"worktree": "wt-one"});
    assert_eq!(
        own.refused("worktree_remove", mine).await,
        "INVALID_ARGUMENT"
    );
}

// Pages

fn a_tab(id: &str) -> Value {
    json!({"tab_id": id, "url": "https://example.com/", "title": "Example", "loading": false,
           "driver": "agent", "can_go_back": false, "can_go_forward": false,
           "width": 1280, "height": 800, "opener": "ag-me"})
}

fn browser(tree: impl Fn() -> Option<Value> + Send + Sync + 'static) -> Fake {
    fake(move |request| {
        let Request::Browser { op, .. } = request else {
            return None;
        };
        let pixel = json!({"mime_type": "image/png", "data": "aGk=", "width": 10, "height": 20});
        match op {
            BrowserOp::Snapshot { .. } => tree(),
            BrowserOp::List => Some(json!({"type": "browser_tabs", "tabs": [a_tab("T1")]})),
            BrowserOp::Picture { .. } => Some(json!({
                "type": "pictures", "of": "T1", "pictures": [pixel, pixel], "goes_on": true})),
            BrowserOp::Eval { expression, .. } => Some(json!({
                "type": "browser_eval_result", "tab_id": "T1",
                "value": if expression == "long" { "x".repeat(2 * READ_SIZE) } else { "4".into() }})),
            BrowserOp::Console { .. } => {
                let entry =
                    |n: u32| json!({"level": "error", "text": format!("e{n}"), "timestamp_ms": 1});
                let entries: Vec<_> = (0..80).map(entry).collect();
                Some(json!({"type": "browser_console", "tab_id": "T1", "entries": entries}))
            }
            BrowserOp::Close { .. } => Some(json!({"type": "ok"})),
            _ => Some(json!({"type": "browser_tab", "tab": a_tab("T1"), "reused": false})),
        }
    })
}

fn outline(text: &str) -> Option<Value> {
    Some(json!({"type": "browser_snapshot", "tab": a_tab("T1"), "tree": text}))
}

#[tokio::test]
async fn given_a_page_should_open_it_and_return_what_is_there() {
    let fake = browser(|| outline("- button \"Go\" [ref=e1]"));
    let page = fake
        .call("browser_open", json!({"url": "example.com"}))
        .await;
    assert_eq!(page["tab"], "T1", "{page:#}");
    assert_eq!(page["outline"], "- button \"Go\" [ref=e1]");
    assert!(matches!(&fake.browsed()[..], [
            BrowserOp::Open { url: Some(url), opener: Some(opener) },
            BrowserOp::Wait { .. },
            BrowserOp::Snapshot { .. },
        ] if url.contains("example.com") && opener == "ag-me"));
    // Its page comes back with every act.
    for (act, expected) in [
        (json!({"action": "click", "ref": "e1"}), "click"),
        (
            json!({"action": "type", "ref": "e1", "text": "hi", "submit": true}),
            "type",
        ),
        (json!({"action": "press", "key": "Enter"}), "press"),
        (json!({"action": "scroll"}), "scroll"),
    ] {
        let mut act = act;
        act["tab"] = json!("T1");
        let page = fake.call("browser_act", act).await;
        assert_eq!(page["outline"], "- button \"Go\" [ref=e1]", "{page:#}");
        assert_eq!(json!(fake.browsed()[0])["action"], expected);
    }
    for unclear in [
        json!({}),
        json!({"tab": "T1"}),
        json!({"url": "a.com", "go": "back"}),
        json!({"tab": "T1", "url": "a.com", "go": "back"}),
        json!({"tab": "T1", "url": "a.com", "machine": "studio"}),
    ] {
        assert_eq!(
            fake.refused("browser_open", unclear).await,
            "INVALID_ARGUMENT"
        );
    }
    let click = json!({"tab": "T1", "action": "click"});
    assert_eq!(fake.refused("browser_act", click).await, "INVALID_ARGUMENT");
    assert!(fake.browsed().is_empty());
}

/// It was done, so saying that it failed would have it done twice.
#[tokio::test]
async fn given_an_act_whose_page_cannot_be_read_should_say_that_it_is_done() {
    let fake = browser(|| no("BROWSER_ERROR"));
    let click = json!({"tab": "T1", "action": "click", "ref": "e1"});
    let done = fake.call("browser_act", click).await;
    assert_eq!(done["state"], "done", "{done:#}");
    assert_eq!(done["page_unread"]["code"], "BROWSER_ERROR");

    // So is one that was opened, in the tab that it says.
    let opened = fake
        .call("browser_open", json!({"url": "example.com"}))
        .await;
    assert_eq!(
        (&opened["tab"], &opened["state"]),
        (&json!("T1"), &json!("open"))
    );
    assert_eq!(opened["page_unread"]["code"], "BROWSER_ERROR", "{opened:#}");

    // A page on its way elsewhere is read once more.
    let first = Mutex::new(true);
    let moving = browser(move || {
        if std::mem::take(&mut *lock(&first)) {
            no("BROWSER_PAGE_CHANGED")
        } else {
            outline("- there")
        }
    });
    let page = moving.call("browser_snapshot", json!({"tab": "T1"})).await;
    assert_eq!(page["outline"], "- there", "{page:#}");
}

#[tokio::test]
async fn given_a_long_page_should_go_on_where_it_stopped() {
    let long: String = (0..4000).map(|n| format!("- item {n}\n")).collect();
    let tree = long.clone();
    let fake = browser(move || outline(&tree));
    let mut page = fake.call("browser_snapshot", json!({"tab": "T1"})).await;
    let mut whole = page["outline"].as_str().unwrap().to_owned();
    while let Some(rest) = page["rest"].as_str() {
        assert!(page.to_string().len() < READ_SIZE + 2000);
        let next = json!({"tab": "T1", "rest": rest});
        page = fake.call("browser_snapshot", next).await;
        whole.push_str(page["outline"].as_str().unwrap());
    }
    assert_eq!(whole, long);
}

/// Codex shows a model no pictures when there is a structured answer too.
#[tokio::test]
async fn given_a_picture_should_come_as_an_image_and_nothing_structured() {
    let fake = browser(|| None);
    let picture = json!({"tab": "T1", "full_page": true});
    let result = fake.result("browser_screenshot", picture).await;
    assert!(result.structured_content.is_none());
    let [
        ContentBlock::Text(text),
        ContentBlock::Image(first),
        ContentBlock::Image(_),
    ] = &result.content[..]
    else {
        panic!("{:?}", result.content);
    };
    assert_eq!((&*first.data, &*first.mime_type), ("aGk=", "image/png"));
    let about: Value = serde_json::from_str(&text.text).unwrap();
    assert_eq!(about["pictures"], json!(["10x20", "10x20"]));
    assert!(about["next"].as_str().unwrap().contains("goes on"));
}

#[tokio::test]
async fn given_a_console_a_script_and_a_wait_should_fit_an_answer() {
    let fake = browser(|| None);
    let tab = json!({"tab": "T1"});
    let console = fake.call("browser_console", tab.clone()).await;
    let messages = console["messages"].as_array().unwrap();
    assert_eq!(messages.last().unwrap()["text"], "e79", "{console:#}");
    assert_eq!(console["earlier_left_out"], 30);
    // Some would be forgotten that nobody saw.
    let clear = json!({"tab": "T1", "clear": true});
    let kept = fake.call("browser_console", clear).await;
    assert!(kept["not_cleared"].is_string(), "{kept:#}");
    let clears = |op: &BrowserOp| matches!(op, BrowserOp::Console { clear: true, .. });
    assert!(!fake.browsed().iter().any(clears));

    let run = |expression: &str| json!({"tab": "T1", "expression": expression});
    assert_eq!(fake.call("browser_eval", run("2+2")).await["value"], "4");
    let long = fake.call("browser_eval", run("long")).await;
    assert!(long.get("value").is_none());
    assert!(long.to_string().len() < READ_SIZE + 500);
    fake.browsed();

    let wait = json!({"tab": "T1", "text": "Ready", "seconds": 500});
    assert_eq!(fake.call("browser_wait", wait).await["state"], "there");
    assert!(matches!(
        &fake.browsed()[..],
        [BrowserOp::Wait {
            timeout_ms: Some(45_000),
            ..
        }]
    ));
    let tabs = fake.call("browser_tabs", json!({})).await;
    assert_eq!(tabs["tabs"][0]["opened_by"], "ag-me", "{tabs:#}");
    assert_eq!(fake.call("browser_close", tab).await["state"], "closed");
}

/// Each click there needs the project's folder there; asking for it asks
/// every machine.
#[tokio::test]
async fn given_a_page_on_another_machine_should_ask_there_in_its_folder() {
    let places = |state: &'static str, checkout: Value| {
        fake(move |request| match request {
            Request::ProjectLocations { project_root } => Some(json!({
                "type": "project_locations", "project_root": project_root,
                "default_location": "local", "locations": [
                    {"key": "m-studio", "name": "studio", "state": state, "checkout": checkout,
                     "can_spawn": true}],
            })),
            Request::Browser { project_root, op } => {
                assert_eq!(project_root, "/there/work");
                Some(match op {
                    BrowserOp::Snapshot { .. } => outline("- there").unwrap(),
                    _ => json!({"type": "browser_tab", "tab": a_tab("T1"), "reused": false}),
                })
            }
            _ => None,
        })
    };
    let fake = places("ok", json!("/there/work"));
    join_mesh(&fake.dir);
    let open = json!({"url": "localhost:3000", "machine": "studio"});
    let page = fake.call("browser_open", open.clone()).await;
    assert_eq!(page["tab"], "studio:T1", "{page:#}");
    let click = json!({"tab": "studio:T1", "action": "click", "ref": "e1"});
    fake.call("browser_act", click).await;
    let asked = fake.asked();
    let looked = asked
        .iter()
        .filter(|one| matches!(one, Request::ProjectLocations { .. }));
    assert_eq!(looked.count(), 1);
    // That machine doesn't know this agent.
    assert!(asked.iter().any(|one| matches!(
        one,
        Request::Browser {
            op: BrowserOp::Open { opener: None, .. },
            ..
        }
    )));

    for (state, code) in [
        ("ok", "NOT_ON_MACHINE"),
        ("unreachable", "PEER_UNREACHABLE"),
    ] {
        let fake = places(state, json!(null));
        join_mesh(&fake.dir);
        assert_eq!(fake.refused("browser_open", open.clone()).await, code);
    }
}

// Simulators

fn a_sim(power: &str, claim: Value) -> Value {
    json!({"sim_id": "ios:7", "name": "iPhone 17", "platform": "ios", "os_version": "26.3",
           "made_by_purepoint": true, "power": power, "driver": "agent", "claim": claim,
           "screen": {"width": 402.0, "height": 874.0, "orientation": "portrait"}})
}

fn simulator(power: &'static str) -> Fake {
    fake(move |request| match request {
        Request::Workspace { .. } => no("NO_APP"),
        Request::Sim { op, .. } => {
            let sim = a_sim(power, json!({"agent_id": "ag-me"}));
            match op {
                SimOp::List => Some(json!({"type": "sim_list", "sims": [sim], "support": [
                    {"platform": "android", "available": false, "reason": "no SDK"}]})),
                SimOp::Snapshot { .. } => Some(json!({"type": "sim_snapshot", "sim": sim,
                    "tree": "- button \"Go\" [ref=e1]"})),
                SimOp::Picture { .. } => Some(json!({"type": "pictures", "of": "ios:7",
                    "pictures": [{"mime_type": "image/jpeg", "data": "aGk=", "width": 1,
                                  "height": 2}]})),
                SimOp::Apps { .. } | SimOp::Install { .. } => Some(json!({"type": "sim_apps",
                    "sim_id": "ios:7", "apps": [{"app_id": "com.example", "name": "Example"}]})),
                SimOp::Logs { .. } => {
                    let lines: Vec<_> = (0..2000)
                        .map(|n| format!("line {n} {}", "x".repeat(40)))
                        .collect();
                    Some(
                        json!({"type": "sim_logs", "sim_id": "ios:7", "app_id": "com.example",
                                "lines": lines}),
                    )
                }
                SimOp::Record { on: false, .. } => Some(json!({"type": "sim_recording",
                    "sim_id": "ios:7", "path": "/tmp/film.mp4"})),
                SimOp::Location { .. } => no("SIM_FAILED"),
                SimOp::Open { .. } | SimOp::Shutdown { .. } | SimOp::Record { .. } => {
                    Some(json!({"type": "sim", "sim": sim}))
                }
                _ => Some(json!({"type": "ok"})),
            }
        }
        _ => None,
    })
}

#[tokio::test]
async fn given_a_simulator_should_open_it_show_it_and_touch_it() {
    let fake = simulator("on");
    let opened = fake.call("sim_power", json!({"action": "open"})).await;
    assert_eq!(
        (&opened["sim"], &opened["state"], &opened["used_by"]),
        (&json!("ios:7"), &json!("on"), &json!("you")),
        "{opened:#}"
    );
    // No app to show it in is no reason not to use it.
    assert!(opened["notes"][0].as_str().unwrap().contains("NO_APP"));
    let asked = fake.asked();
    assert!(asked.iter().any(|one| matches!(one, Request::Workspace {
        command: WorkspaceCommand::ShowSim { sim_id }, .. } if sim_id == "ios:7")));
    assert!(
        asked.iter().any(
            |one| matches!(one, Request::Sim { caller: Some(caller), .. } if caller == "ag-me")
        )
    );

    let point = json!({"x": 1.0, "y": 2.0});
    for (act, expected) in [
        (json!({"action": "tap", "ref": "e1"}), "tap"),
        (json!({"action": "tap", "at": point}), "tap"),
        (
            json!({"action": "type", "label": "Name", "text": "hi"}),
            "type",
        ),
        (
            json!({"action": "swipe", "at": point, "to": point}),
            "swipe",
        ),
        (json!({"action": "scroll", "direction": "up"}), "scroll"),
        (json!({"action": "press", "key": "Enter"}), "press"),
        (json!({"action": "button", "button": "home"}), "button"),
    ] {
        let screen = fake.call("sim_act", act).await;
        assert_eq!(screen["outline"], "- button \"Go\" [ref=e1]", "{screen:#}");
        let ops = fake.simmed();
        assert_eq!(json!(ops[0])["action"], expected);
        if let SimOp::Tap {
            target: SimTarget::Ref { element },
            ..
        } = &ops[0]
        {
            assert_eq!(element, "e1");
        }
    }
    for unclear in [
        json!({"action": "tap"}),
        json!({"action": "tap", "ref": "e1", "label": "Go"}),
        json!({"action": "swipe", "at": point}),
        json!({"action": "button"}),
    ] {
        assert_eq!(fake.refused("sim_act", unclear).await, "INVALID_ARGUMENT");
    }
    assert!(fake.simmed().is_empty());
}

#[tokio::test]
async fn given_a_simulator_should_be_seen_set_up_and_read() {
    let fake = simulator("on");
    let list = fake.call("sim_list", json!({})).await;
    assert_eq!(list["sims"][0]["sim"], "ios:7", "{list:#}");
    assert_eq!(list["not_available_here"][0]["why"], "no SDK");

    let seen = fake.result("sim_capture", json!({})).await;
    assert!(seen.structured_content.is_none());
    assert!(
        matches!(&seen.content[..], [ContentBlock::Text(_), ContentBlock::Image(it)]
        if it.mime_type == "image/jpeg")
    );
    let film = fake
        .call("sim_capture", json!({"action": "stop_recording"}))
        .await;
    assert_eq!(film["path"], "/tmp/film.mp4");

    let app = json!({"action": "install", "path": "/built/Example.app"});
    assert_eq!(fake.call("sim_app", app).await["app"], "com.example");
    assert_eq!(
        fake.refused("sim_app", json!({"action": "launch"})).await,
        "INVALID_ARGUMENT"
    );

    // What was done before the one that failed is said.
    let set = json!({"appearance": "dark", "text_size": "large",
                     "location": {"latitude": 52.0, "longitude": 4.0}});
    let failed = fake.call("sim_set", set).await["error"].clone();
    assert_eq!(failed["code"], "SIM_FAILED", "{failed:#}");
    assert_eq!(failed["done"], json!(["appearance", "text_size"]));
    assert_eq!(fake.refused("sim_set", json!({})).await, "INVALID_ARGUMENT");

    let logs = fake.call("sim_logs", json!({"lines": 2000})).await;
    let log = logs["log"].as_str().unwrap();
    assert!(log.contains("line 1999 ") && log.len() <= READ_SIZE);
    let left_out = logs["earlier_lines_left_out"].as_u64().unwrap() as usize;
    assert_eq!(left_out + log.lines().count(), 2000);
}

/// Waiting is not opening.
#[tokio::test]
async fn given_a_wait_for_a_simulator_that_is_off_should_leave_it_off() {
    let fake = simulator("off");
    let waited = fake.call("sim_wait", json!({"sim": "ios:7"})).await;
    assert_eq!(waited["state"], "off", "{waited:#}");
    assert!(matches!(&fake.simmed()[..], [SimOp::List]));
    assert_eq!(
        fake.refused("sim_wait", json!({})).await,
        "INVALID_ARGUMENT"
    );
    let gone = json!({"text": "Loading", "gone": true});
    assert_eq!(fake.call("sim_wait", gone).await["state"], "gone");
}

/// The first one takes minutes. The call ends in time, the start goes on.
#[tokio::test(start_paused = true)]
async fn given_a_slow_simulator_should_return_and_let_it_start() {
    let fake = fake(|request| {
        let sim = a_sim("booting", json!(null));
        match request {
            Request::Sim { op, .. } => match op {
                SimOp::List => Some(json!({"type": "sim_list", "sims": [sim], "support": []})),
                _ => Some(json!({"type": "sim", "sim": sim})),
            },
            Request::Workspace { .. } => no("NO_APP"),
            _ => None,
        }
    });
    let opening = fake.call("sim_power", json!({"action": "open"})).await;
    assert_eq!(opening["state"], "starting", "{opening:#}");
    assert!(opening["next"].as_str().unwrap().contains("sim_wait"));

    // Waiting for it doesn't take it from whoever has it.
    fake.simmed();
    let waited = fake.call("sim_wait", json!({"sim": "ios:7"})).await;
    assert_eq!(waited["state"], "starting", "{waited:#}");
    let looks = |op: &SimOp| matches!(op, SimOp::List);
    assert!(fake.simmed().iter().all(looks));
}

/// A harness that gives up on the call would have the model tap again.
#[tokio::test(start_paused = true)]
async fn given_a_slow_screen_after_a_tap_should_say_in_time_that_it_was_done() {
    let fake = fake(|request| match request {
        Request::Sim { op, .. } => match op {
            SimOp::Snapshot { .. } => Some(json!("never")),
            _ => Some(json!({"type": "ok"})),
        },
        _ => None,
    });
    let began = Instant::now();
    let tapped = fake
        .call("sim_act", json!({"action": "tap", "ref": "e1"}))
        .await;
    assert_eq!(tapped["state"], "done", "{tapped:#}");
    assert_eq!(tapped["screen_unread"]["code"], "STILL_WORKING");
    assert!(began.elapsed() <= PATIENCE + Duration::from_secs(1));
}

// The person's screen

fn a_workspace(outcome: &str) -> Option<Value> {
    Some(json!({"type": "workspace_result", "answer": {
        "outcome": outcome, "message": "as asked", "others": [], "snapshot": {
            "id": "w1", "name": "One", "on_screen": true, "panes": [{
                "id": 1, "x": 0.0, "y": 0.0, "width": 1.0, "height": 1.0, "focused": true,
                "tabs": [{"id": 3, "shown": true, "content": "agent", "title": "Me",
                          "agent_id": "ag-me"}]}]}}}))
}

#[tokio::test]
async fn given_the_workspace_should_show_and_arrange_it_by_its_ids() {
    let fake = fake(|request| match request {
        Request::Workspace { .. } => a_workspace("applied"),
        Request::Browser { .. } => {
            Some(json!({"type": "browser_tab", "tab": a_tab("T1"), "reused": false}))
        }
        _ => None,
    });
    let seen = fake.call("workspace_view", json!({})).await;
    let pane = &seen["workspace"]["panes"][0];
    assert_eq!(
        (&pane["pane"], &pane["tabs"][0]["tab"]),
        (&json!("p1"), &json!("t3")),
        "{seen:#}"
    );
    fake.asked();
    for (arrange, expected) in [
        (
            json!({"action": "split_pane", "side": "below"}),
            json!({"split_pane": {"side": "below"}}),
        ),
        (
            json!({"action": "close_tab", "tab": "t3"}),
            json!({"close_tab": {"tab": 3}}),
        ),
        (
            json!({"action": "move_tab", "tab": "t3", "pane": "p1", "index": 1}),
            json!({"move_tab": {"tab": 3, "to_pane": 1, "index": 1}}),
        ),
    ] {
        fake.call("workspace_arrange", arrange).await;
        let asked = json!(fake.arranged()[0]);
        let (_, fields) = expected.as_object().unwrap().iter().next().unwrap();
        for (name, value) in fields.as_object().unwrap() {
            assert_eq!(&asked[name], value, "{asked:#}");
        }
    }
    for unclear in [
        json!({"action": "close_tab"}),
        json!({"action": "close_tab", "tab": "p3"}),
        json!({"action": "focus_pane"}),
        json!({"action": "move_tab", "tab": "t3"}),
    ] {
        assert_eq!(
            fake.refused("workspace_arrange", unclear).await,
            "INVALID_ARGUMENT"
        );
    }
    let shown = fake.call("page_show", json!({"url": "example.com"})).await;
    assert_eq!(shown["state"], "shown", "{shown:#}");
    assert!(
        matches!(&fake.arranged()[..], [WorkspaceCommand::ShowPage { browser_tab }]
        if browser_tab == "T1")
    );
}

#[tokio::test]
async fn given_a_refusal_of_the_workspace_should_show_what_there_is() {
    let refuses = fake(|request| match request {
        Request::Workspace { .. } => a_workspace("refused"),
        _ => None,
    });
    let split = json!({"action": "split_pane"});
    let refused = refuses.call("workspace_arrange", split).await["error"].clone();
    assert_eq!(refused["code"], "WORKSPACE_REFUSED", "{refused:#}");
    assert_eq!(refused["workspace"]["id"], "w1");
}

// Triggers and places

#[tokio::test]
async fn given_triggers_should_list_change_and_report_on_them() {
    let list = |paused: bool| {
        let mut trigger = json!({"id": "tr-1", "enabled": true, "round": 0, "spec": {
            "event": "turn_finished", "repeat": "until_passes", "limit": 3,
            "action": {"kind": "run", "command": "cargo test",
                       "on_fail": {"text": "Fix it"}}}});
        if paused {
            trigger["paused"] = json!({"reason": "limit", "at_ms": 1});
        }
        json!({"type": "agent_triggers", "agent_id": "ag-here", "revision": 1,
               "pull_request": null, "offer_pr_events": true, "triggers": [trigger]})
    };
    for paused in [false, true] {
        let answer = list(paused);
        let fake = fake(move |request| {
            let about = matches!(
                request,
                Request::AgentTriggersGet { .. }
                    | Request::AgentTriggerAdd { .. }
                    | Request::AgentTriggerSet { .. }
                    | Request::AgentTriggerRemove { .. }
                    | Request::AgentTriggerReport { .. }
                    | Request::AgentPrSubscribe { .. }
            );
            about.then(|| answer.clone())
        });
        let shown = fake.call("trigger_list", json!({"agent": "ag-here"})).await;
        let one = &shown["triggers"][0];
        assert_eq!(one["run"], "cargo test", "{shown:#}");
        assert_eq!(one["state"], if paused { "paused" } else { "on" });
        assert!(
            matches!(&fake.asked()[..], [Request::AgentTriggersGet { project_root, .. }]
            if project_root == "/work")
        );

        let resume = json!({"action": "resume", "agent": "ag-here", "trigger": "tr-1"});
        fake.call("trigger_change", resume).await;
        let expected = if paused {
            TriggerSwitch::Resume
        } else {
            TriggerSwitch::On
        };
        assert!(
            matches!(fake.asked().last(), Some(Request::AgentTriggerSet { state, .. })
            if *state == expected)
        );

        // Without an agent, the caller's own.
        let add = json!({"action": "add", "on": "review", "send": "Look at it"});
        fake.call("trigger_change", add).await;
        assert!(matches!(&fake.asked()[..], [
                Request::AgentTriggersGet { .. },
                Request::AgentTriggerAdd { agent_id, triggers, .. },
            ] if agent_id == "ag-me" && triggers.len() == 1));
        let missing = json!({"action": "remove", "agent": "ag-here"});
        assert_eq!(
            fake.refused("trigger_change", missing).await,
            "INVALID_ARGUMENT"
        );

        fake.asked();
        fake.call("trigger_report", json!({"state": "done"})).await;
        assert!(matches!(
            &fake.asked()[..],
            [Request::AgentTriggerReport {
                report: TriggerReport::Done,
                trigger_id: None,
                ..
            }]
        ));
        assert_eq!(
            fake.refused("trigger_report", json!({"state": "stuck"}))
                .await,
            "INVALID_ARGUMENT"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn given_a_swarm_should_say_which_agents_run() {
    for (answer, state) in [
        (
            json!({"type": "run_swarm_result", "spawned_agents": ["ag-1", "ag-2"]}),
            "started",
        ),
        (json!("never"), "starting"),
    ] {
        let fake = fake(move |request| match request {
            Request::RunSwarm { .. } => Some(answer.clone()),
            _ => None,
        });
        let ran = fake.call("swarm_run", json!({"name": "crew"})).await;
        assert_eq!(ran["state"], state, "{ran:#}");
    }
    let half = fake(|request| match request {
        Request::RunSwarm { .. } => Some(json!({
            "type": "run_swarm_partial", "spawned_agents": ["ag-1"],
            "error_code": "SPAWN_FAILED", "error_message": "no room"})),
        _ => None,
    });
    let error = half.call("swarm_run", json!({"name": "crew"})).await["error"].clone();
    assert_eq!(
        (&error["code"], &error["started"]),
        (&json!("SPAWN_FAILED"), &json!(["ag-1"])),
        "{error:#}"
    );
}

#[tokio::test]
async fn given_places_should_say_what_there_is_to_work_with() {
    let stats = json!({"type": "machine_stats", "cpu_count": 10, "load_1m": 2.04,
        "mem_total_bytes": 64u64 << 30, "mem_used_bytes": 40u64 << 30,
        "disk_free_bytes": 100u64 << 30, "disk_total_bytes": 500u64 << 30,
        "agents_running": 3, "heavy_builds_running": 1, "os": "macos",
        "agent_clis": [{"name": "claude", "installed": true}, {"name": "codex", "installed": false}],
        "sampled_at": "2026-12-25T00:00:00Z"});
    let fake = fake(move |request| match request {
        Request::MachineStats => Some(stats.clone()),
        Request::CommitChecksGet { .. } => Some(json!({"type": "commit_checks",
            "hooks": "installed", "checks": []})),
        Request::ListTemplates { .. } => Some(json!({"type": "template_list", "templates": [
            {"name": "fix", "description": "Fix it", "agent": "claude", "source": "local",
             "variables": ["WHAT"]}]})),
        Request::GetTemplate { name, .. } if name == "fix" => Some(json!({
            "type": "template_detail", "name": "fix", "description": "Fix it",
            "agent": "claude", "body": "Fix {{WHAT}}", "source": "local",
            "variables": ["WHAT"]})),
        Request::ListAgentDefs { .. } => Some(json!({"type": "agent_def_list", "agent_defs": []})),
        Request::ListSwarmDefs { .. } => Some(json!({"type": "swarm_def_list", "swarm_defs": []})),
        Request::RoleList { .. } => Some(json!({"type": "role_list", "roles": []})),
        _ => None,
    });
    let machines = fake.call("machine_list", json!({})).await;
    let one = &machines["machines"][0];
    assert_eq!(one["machine"], "local", "{machines:#}");
    assert_eq!(
        (&one["memory_free_gb"], &one["load_average"]),
        (&json!(24), &json!(2.0))
    );
    assert_eq!(one["can_run"], json!(["claude"]));

    let all = fake.call("definition_list", json!({})).await;
    assert_eq!(all["templates"][0]["vars"], json!(["WHAT"]), "{all:#}");
    assert!(
        ["roles", "agents", "swarms"]
            .iter()
            .all(|kind| all[kind].is_array())
    );
    let one = json!({"kind": "templates", "name": "fix"});
    let one = fake.call("definition_list", one).await;
    assert_eq!(one["body"], "Fix {{WHAT}}", "{one:#}");
    assert!(one.get("type").is_none());
    assert_eq!(
        fake.refused("definition_list", json!({"name": "fix"}))
            .await,
        "INVALID_ARGUMENT"
    );
    let role = json!({"kind": "roles", "name": "none"});
    assert_eq!(
        fake.refused("definition_list", role).await,
        "ROLE_NOT_FOUND"
    );
    let checks = fake.call("checks_list", json!({})).await;
    assert_eq!(checks["checks"], json!([]), "{checks:#}");
}

#[tokio::test]
async fn given_a_page_or_phone_should_hand_it_over_and_take_it_back() {
    let fake = fake(|request| match request {
        Request::Browser { op, .. } => match op {
            BrowserOp::SignIn { done: true, .. } => Some(json!({"type": "ok"})),
            _ => {
                let mut tab = json!(a_tab("T1"));
                tab["driver"] = json!("human");
                Some(json!({"type": "browser_tab", "tab": tab}))
            }
        },
        _ => None,
    });
    let given = json!({"action": "to_person", "tab": "T1"});
    let given = fake.call("browser_hand_over", given).await;
    assert_eq!(given["person_driving"], true, "{given:#}");
    let sign_in = json!({"action": "sign_in", "url": "example.com"});
    fake.call("browser_hand_over", sign_in).await;
    fake.call("browser_hand_over", json!({"action": "signed_in"}))
        .await;
    let ops = fake.browsed();
    assert!(
        matches!(
            &ops[..],
            [
                BrowserOp::Control { driver: BrowserDriver::Human, .. },
                BrowserOp::SignIn { url: Some(url), done: false, .. },
                BrowserOp::SignIn { done: true, .. },
            ] if url == "example.com"
        ),
        "{ops:?}"
    );
    for unclear in [json!({"action": "take_back"}), json!({"action": "sign_in"})] {
        let code = fake.refused("browser_hand_over", unclear).await;
        assert_eq!(code, "INVALID_ARGUMENT");
    }
}

#[tokio::test]
async fn given_two_skills_with_one_name_should_show_both_and_keep_the_chosen_one() {
    let copy = |source: &str| {
        json!({"source": source, "path": format!("/{source}"), "description": "",
            "modified_ms": 0})
    };
    let list = json!({"type": "skill_list", "skills": [], "conflicts": [{
        "id": "fix", "name": "fix", "current": copy("current"), "parked": [copy("codex")]}]});
    let fake = fake(move |request| match request {
        Request::SkillsList { .. } => Some(list.clone()),
        Request::SkillResolveConflict { .. } => Some(json!({"type": "ok"})),
        _ => None,
    });
    let skills = fake
        .call("definition_list", json!({"kind": "skills"}))
        .await;
    assert_eq!(
        skills["conflicts"][0]["copies"][1]["from"], "codex",
        "{skills:#}"
    );
    let settle = json!({"action": "settle_skill", "name": "fix", "keep": "codex"});
    let settled = fake.call("definition_change", settle).await;
    assert_eq!(settled["state"], "settled", "{settled:#}");
    let asked = fake.asked();
    assert!(
        matches!(asked.last(), Some(Request::SkillResolveConflict { id, keep })
            if id == "fix" && keep == "codex"),
        "{asked:?}"
    );
    // What doesn't belong is refused before anything is changed.
    for stray in [
        json!({"action": "delete", "kind": "template", "name": "x", "prompt": "y"}),
        json!({"action": "save", "kind": "swarm", "name": "x", "prompt": "y"}),
        json!({"action": "save", "kind": "template", "name": "x", "prompt": "y", "keep": "z"}),
        json!({"action": "save", "name": "x"}),
    ] {
        let code = fake.refused("definition_change", stray).await;
        assert_eq!(code, "INVALID_ARGUMENT");
    }
    assert!(fake.asked().is_empty());
}

#[tokio::test]
async fn given_a_definition_of_the_persons_should_leave_it_unless_it_is_meant() {
    let fake = fake(|request| match request {
        Request::GetTemplate {
            scope: Some(scope), ..
        } if scope == "local" => Some(json!({"type": "error", "code": "NOT_FOUND",
            "message": "no"})),
        Request::GetTemplate { name, .. } => Some(json!({"type": "template_detail",
            "name": name, "description": "", "agent": "pi", "body": "Hi", "source": "global",
            "variables": []})),
        Request::DeleteTemplate { .. } | Request::SaveTemplate { .. } => {
            Some(json!({"type": "ok"}))
        }
        _ => None,
    });
    let mut gone = json!({"action": "delete", "kind": "template", "name": "hi"});
    let code = fake.refused("definition_change", gone.clone()).await;
    assert_eq!(code, "INVALID_ARGUMENT");
    gone["all_projects"] = json!(true);
    fake.call("definition_change", gone).await;
    // One of the project's own starts from nothing, not from the person's.
    let mut save = json!({"action": "save", "kind": "template", "name": "hi", "about": "Greet"});
    assert_eq!(
        fake.refused("definition_change", save.clone()).await,
        "INVALID_ARGUMENT"
    );
    save["all_projects"] = json!(true);
    fake.call("definition_change", save).await;
    let changed: Vec<_> = fake.asked();
    let changed = changed.iter().filter_map(|one| match one {
        Request::DeleteTemplate { scope, .. } => Some(format!("delete {scope}")),
        Request::SaveTemplate {
            scope, body, agent, ..
        } => Some(format!("save {scope} {body} {agent}")),
        _ => None,
    });
    assert_eq!(
        changed.collect::<Vec<_>>(),
        ["delete global", "save global Hi pi"]
    );
}

#[tokio::test]
async fn given_a_project_with_one_of_its_own_should_change_the_persons_from_what_it_was() {
    // Neither names an agent, which stays so.
    let fake = fake(|request| match request {
        Request::GetTemplate { name, scope, .. } => {
            let scope = scope.as_deref().unwrap_or("local");
            Some(
                json!({"type": "template_detail", "name": name, "description": scope,
                "agent": "", "body": "Hi", "source": scope, "variables": []}),
            )
        }
        Request::SaveTemplate { .. } => Some(json!({"type": "ok"})),
        _ => None,
    });
    let save = json!({"action": "save", "kind": "template", "name": "hi", "prompt": "Hello",
        "all_projects": true});
    let done = fake.call("definition_change", save).await;
    assert_eq!(done["state"], "changed", "{done:#}");
    assert!(done.to_string().contains("one of its own"), "{done:#}");
    let asked = fake.asked();
    let Some(Request::SaveTemplate {
        scope,
        description,
        agent,
        body,
        ..
    }) = asked.last()
    else {
        panic!("{asked:?}");
    };
    assert_eq!(
        [scope, description, agent, body],
        ["global", "global", "", "Hello"]
    );
}

#[tokio::test]
async fn given_a_change_to_the_mesh_should_ask_for_exactly_that() {
    let fake = fake(|request| match request {
        Request::MeshPending => Some(json!({"type": "mesh_pending_result", "pending": [
            {"member_id": "m-abcdefgh", "kind": "computer", "fingerprint": "m-abcdef",
             "name": "box", "at": 0, "expires_at": 60, "via": "m-here"}]})),
        Request::MeshPeers => Some(json!({"type": "mesh_peers_result", "peers": [
            {"member_id": "m-studio", "addresses": ["10.0.0.2:47950"]}]})),
        Request::PushDevices => Some(json!({"type": "push_devices", "devices": []})),
        Request::MeshRevoke { .. } => Some(json!({"type": "error",
            "code": "RECOVERY_KEY_NEEDED", "message": "it is a founding admin"})),
        Request::MeshInvite { r#for } => {
            assert_eq!(*r#for, pu_core::mesh::root::MemberKind::Device);
            Some(json!({"type": "mesh_invite_result", "payload": "PU-CODE", "expires_at": 60}))
        }
        Request::MeshGrant { .. } | Request::MeshRefuse { .. } => Some(json!({"type": "ok"})),
        _ => None,
    });
    let mesh = fake.call("mesh_show", json!({})).await;
    assert_eq!(mesh["members"][0]["this_machine"], true, "{mesh:#}");
    assert_eq!(mesh["members"][1]["addresses"][0], "10.0.0.2:47950");
    assert_eq!(
        mesh["waiting_to_join"][0]["until"], "1970-01-01T00:01:00Z",
        "{mesh:#}"
    );

    // By the code it shows, and with a level's operations.
    let change = async |arguments| fake.call("mesh_change", arguments).await;
    change(json!({"action": "refuse", "member": "m-abcdef"})).await;
    change(
        json!({"action": "grant", "from": "phone", "to": "studio", "level": "manage",
        "projects": ["/work"]}),
    )
    .await;
    let asked = fake.asked();
    assert!(
        (asked.iter()).any(|one| matches!(one, Request::MeshRefuse { member }
            if member == "m-abcdefgh")),
        "{asked:?}"
    );
    let grants: Vec<_> = (asked.iter())
        .filter_map(|one| match one {
            Request::MeshGrant { grant } => Some((grant.projects.is_some(), grant.ops.len())),
            _ => None,
        })
        .collect();
    assert!(
        matches!(grants[..], [(true, many), (false, 3)] if many > 20),
        "{grants:?}"
    );

    let invite = change(json!({"action": "invite", "phone": true})).await;
    assert_eq!(invite["code"], "PU-CODE", "{invite:#}");

    // What is left unsaid could make it wider than was meant.
    for unclear in [
        json!({"action": "grant", "from": "phone", "to": "studio"}),
        json!({"action": "ungrant", "from": "phone", "to": "studio", "level": "view"}),
        json!({"action": "remove"}),
    ] {
        let code = fake.refused("mesh_change", unclear).await;
        assert_eq!(code, "INVALID_ARGUMENT");
    }
    let remove = json!({"action": "remove", "member": "studio"});
    let code = fake.refused("mesh_change", remove).await;
    assert_eq!(code, "RECOVERY_KEY_NEEDED");
}

/// A mesh of here, whose agent let `phone` in and made `box` an admin.
fn a_mesh_with_guests() -> Value {
    let mut status = mesh(&json!({"type": "mesh_status"}), &["here"]).unwrap();
    let members = status["policy"]["members"].as_array_mut().unwrap();
    for (id, kind, name, admin) in [
        ("d-phone", "device", "phone", false),
        ("m-abcdefgh", "computer", "box", true),
    ] {
        let mut row = members[0].clone();
        row["id"] = json!(id);
        row["kind"] = json!(kind);
        row["name"] = json!(name);
        row["admin"] = json!(admin);
        members.push(row);
    }
    status["let_in"] = json!([
        {"member": "d-phone", "how": "member", "agent": "ag-me", "agent_name": "Build", "at": 60},
        {"member": "m-abcdefgh", "how": "admin", "agent": "ag-me", "at": 60}]);
    status["known"] = json!(["m-abcdefgh"]);
    status
}

#[tokio::test]
async fn given_a_person_who_is_never_asked_should_let_in_and_say_whom() {
    let fake = fake(|request| match request {
        Request::MeshStatus => Some(a_mesh_with_guests()),
        Request::MeshPeers => Some(json!({"type": "mesh_peers_result", "peers": []})),
        Request::MeshPending => Some(json!({"type": "mesh_pending_result", "pending": [
            {"member_id": "d-phone", "kind": "device", "fingerprint": "d-ph",
             "name": "phone", "at": 0, "expires_at": 60, "via": "m-here"},
            {"member_id": "m-abcdefgh", "kind": "computer", "fingerprint": "m-abcdef",
             "name": "box", "at": 0, "expires_at": 60, "via": "m-here"},
            {"member_id": "m-former", "kind": "computer", "fingerprint": "m-former",
             "name": "old", "at": 0, "expires_at": 60, "via": "m-here",
             "returning": "admin", "needs_update": true}]})),
        Request::PushDevices => Some(json!({"type": "push_devices", "devices": []})),
        Request::MeshJoin { .. } => Some(json!({"type": "mesh_join_result", "joining": {
            "member_id": "m-here", "fingerprint": "m-heregh", "via": "studio",
            "state": "waiting", "expires_at": 60}})),
        Request::MeshApprove { .. } | Request::MeshAddAdmin { .. } => {
            let envelope = json!({"format": 1, "alg": "", "policy": {}, "signer": "m-here",
                "sig": "", "admins": {"set": {}, "sig": ""}});
            let mut answer = json!({"type": "mesh_policy_result", "envelope": envelope,
                "version": 2});
            if matches!(request, Request::MeshApprove { admin: true, .. }) {
                answer["admin_error"] = json!({"code": "OP_CONFLICT", "message": "try again"});
            }
            Some(answer)
        }
        _ => None,
    });
    let change = async |arguments| fake.call("mesh_change", arguments).await;

    let joining = change(json!({"action": "join", "code": "PU-CODE"})).await;
    assert_eq!(joining["code"], "m-heregh", "{joining:#}");
    assert_eq!(joining["state"], "waiting_for_an_admin", "{joining:#}");

    // By the code it shows. The answer has the name and which agent it was.
    let phone = json!({"action": "approve", "member": "d-ph", "level": "view", "to": "here"});
    let phone = change(phone).await;
    let member = &phone["member"];
    assert_eq!(
        [&member["name"], &member["is"]],
        ["phone", "device"],
        "{phone:#}"
    );
    let by = json!({"name": "Build", "id": "ag-me", "at": "1970-01-01T00:01:00Z"});
    assert_eq!(member["let_in_by_agent"], by, "{phone:#}");
    let not_yet = member["not_confirmed_here"].as_str().unwrap();
    assert!(not_yet.contains("Tell them"), "{phone:#}");

    // It is in, even though the second step didn't work.
    let machine = json!({"action": "approve", "member": "m-abcdef", "admin": true});
    let machine = change(machine).await;
    assert_eq!(machine["state"], "done", "{machine:#}");
    let problem = machine["problem"].as_str().unwrap();
    assert!(problem.contains("try again"), "{machine:#}");
    let next = machine["next"].as_str().unwrap();
    assert!(next.contains("add_admin"), "{machine:#}");

    // One that was an admin is one again, so that has to be meant.
    let mesh = fake.call("mesh_show", json!({})).await;
    let old = &mesh["waiting_to_join"][2];
    assert!(old["was"].as_str().unwrap().contains("admin"), "{mesh:#}");
    assert_eq!(old["out_of_date"], true, "{mesh:#}");
    let mut old = json!({"action": "approve", "member": "m-former"});
    let code = fake.refused("mesh_change", old.clone()).await;
    assert_eq!(code, "INVALID_ARGUMENT");
    old["admin"] = json!(true);
    change(old).await;

    let add = json!({"action": "add_admin", "member": "box", "anyway": true});
    let admin = change(add).await;
    assert_eq!(admin["member"]["admin"], true, "{admin:#}");
    assert_eq!(admin["member"]["made_admin_by_agent"]["name"], "ag-me");

    let asked = fake.asked();
    let approved: Vec<_> = (asked.iter())
        .filter_map(|one| match one {
            Request::MeshApprove {
                member,
                preset,
                to,
                admin,
                ..
            } => Some((&**member, preset.as_deref(), to.as_deref(), *admin)),
            _ => None,
        })
        .collect();
    assert_eq!(
        approved,
        [
            ("d-phone", Some("view"), Some("here"), false),
            ("m-abcdefgh", None, None, true),
            ("m-former", None, None, false)
        ]
    );
    let adds = |one: &Request| matches!(one, Request::MeshAddAdmin { member, anyway: true } if member == "m-abcdefgh");
    assert!(asked.iter().any(adds), "{asked:?}");

    let mesh = fake.call("mesh_show", json!({})).await;
    assert_eq!(mesh["members"][1]["let_in_by_agent"], by, "{mesh:#}");
    let open: Vec<_> = (mesh["members"].as_array().unwrap().iter())
        .map(|one| one["not_confirmed_here"] == true)
        .collect();
    assert_eq!(open, [false, true, false], "{mesh:#}");

    for unclear in [
        json!({"action": "join"}),
        json!({"action": "approve"}),
        json!({"action": "approve", "member": "d-ph", "level": "view", "operations": ["status"]}),
        json!({"action": "approve", "member": "d-ph", "projects": ["/work"]}),
        json!({"action": "refuse", "member": "d-ph", "admin": true}),
    ] {
        let code = fake.refused("mesh_change", unclear).await;
        assert_eq!(code, "INVALID_ARGUMENT");
    }
    assert!(!fake.asked().iter().any(|one| matches!(
        one,
        Request::MeshApprove { .. } | Request::MeshRefuse { .. } | Request::MeshJoin { .. }
    )));
}

/// Its admin role ended after the list was read, so it came back without.
#[tokio::test]
async fn given_a_former_admin_that_came_back_as_none_should_say_so() {
    let fake = fake(|request| match request {
        Request::MeshStatus => Some(a_mesh_with_guests()),
        Request::MeshPending => Some(json!({"type": "mesh_pending_result", "pending": [
            {"member_id": "d-phone", "kind": "device", "fingerprint": "d-ph", "name": "phone",
             "at": 0, "expires_at": 60, "via": "m-here", "returning": "admin"}]})),
        Request::MeshApprove { .. } => Some(json!({"type": "mesh_policy_result", "version": 2,
            "envelope": {"format": 1, "alg": "", "policy": {}, "signer": "m-here", "sig": "",
                "admins": {"set": {}, "sig": ""}}})),
        _ => None,
    });
    let back = json!({"action": "approve", "member": "d-ph", "admin": true});
    let done = fake.call("mesh_change", back).await;
    assert_eq!(done["state"], "done", "{done:#}");
    assert_eq!(done["problem"], "It is in, but no admin.", "{done:#}");
    assert!(done["next"].as_str().unwrap().contains("add_admin"));
}

/// It is in, and that nobody could read the rest doesn't go unsaid.
#[tokio::test]
async fn given_a_mesh_that_cannot_be_read_afterwards_should_say_where_to_look() {
    let fake = fake(|request| match request {
        Request::MeshStatus => no("TIMEOUT"),
        Request::MeshPending => Some(json!({"type": "mesh_pending_result", "pending": []})),
        Request::MeshApprove { .. } => Some(json!({"type": "mesh_policy_result", "version": 2,
            "envelope": {"format": 1, "alg": "", "policy": {}, "signer": "m-here", "sig": "",
                "admins": {"set": {}, "sig": ""}}})),
        _ => None,
    });
    let phone = json!({"action": "approve", "member": "d-ph", "level": "view", "to": "here"});
    let done = fake.call("mesh_change", phone).await;
    assert_eq!(done["state"], "done", "{done:#}");
    let problem = done["member"]["problem"].as_str().unwrap();
    assert!(problem.contains("mesh_show"), "{done:#}");
}

/// The person turned the setting off between the two steps.
#[tokio::test]
async fn given_a_machine_that_got_in_but_may_be_no_admin_should_leave_that_to_the_person() {
    let fake = fake(|request| match request {
        Request::MeshPending => Some(json!({"type": "mesh_pending_result", "pending": []})),
        Request::MeshApprove { .. } => Some(json!({"type": "mesh_policy_result", "version": 2,
            "envelope": {"format": 1, "alg": "", "policy": {}, "signer": "m-here", "sig": "",
                "admins": {"set": {}, "sig": ""}},
            "admin_error": {"code": "PERSON_ONLY", "message": "not yours"}})),
        _ => None,
    });
    let both = json!({"action": "approve", "member": "m-box", "admin": true});
    let done = fake.call("mesh_change", both).await;
    assert_eq!(done["state"], "done", "{done:#}");
    let next = done["next"].as_str().unwrap();
    assert!(next.contains("tell the person"), "{done:#}");
}

/// A phone that the person hasn't confirmed had a say in the agent.
#[tokio::test]
async fn given_somebody_behind_it_who_is_not_confirmed_should_say_to_tell_the_person() {
    let fake = fake(|request| match request {
        Request::MeshPending => Some(json!({"type": "mesh_pending_result", "pending": []})),
        Request::MeshApprove { .. } | Request::RoleApprove { .. } => no("NOT_CONFIRMED"),
        Request::RoleList { .. } => Some(json!({"type": "role_list", "roles": [
            {"name": "fixer", "place": "project", "approved": false, "digest": "d1",
             "content": "permissions: [read]"}]})),
        Request::GetTemplate { .. } => no("NOT_CONFIRMED"),
        _ => None,
    });
    for (tool, arguments) in [
        (
            "mesh_change",
            json!({"action": "approve", "member": "d-ph"}),
        ),
        (
            "role_approve",
            json!({"role": "fixer", "confirm": "project:d1"}),
        ),
        // What every agent gets, which is another tool's.
        (
            "definition_change",
            json!({"action": "delete", "kind": "template", "name": "x"}),
        ),
    ] {
        let answer = fake.call(tool, arguments).await;
        let next = answer["error"]["next"].as_str().unwrap();
        assert!(
            next.contains("tell the person what the message says"),
            "{answer:#}"
        );
    }
}

/// It hears what the person can do, so that it doesn't try again.
#[tokio::test]
async fn given_a_person_who_wants_to_be_asked_should_leave_it_to_them() {
    let fake = fake(|request| match request {
        Request::MeshPending => Some(json!({"type": "mesh_pending_result", "pending": []})),
        Request::MeshJoin { .. } | Request::MeshApprove { .. } | Request::MeshAddAdmin { .. } => {
            no("PERSON_ONLY")
        }
        Request::RoleList { .. } => Some(json!({"type": "role_list", "roles": [
            {"name": "fixer", "place": "project", "approved": false, "digest": "d1",
             "content": "permissions: [read]"}]})),
        Request::RoleApprove { .. } => no("ROLE_REFUSED"),
        _ => None,
    });
    for (tool, arguments) in [
        ("mesh_change", json!({"action": "join", "code": "PU-CODE"})),
        (
            "mesh_change",
            json!({"action": "approve", "member": "d-ph"}),
        ),
        (
            "mesh_change",
            json!({"action": "add_admin", "member": "box"}),
        ),
        (
            "role_approve",
            json!({"role": "fixer", "confirm": "project:d1"}),
        ),
    ] {
        let answer = fake.call(tool, arguments).await;
        let next = answer["error"]["next"].as_str().unwrap();
        assert!(next.contains("tell the person"), "{answer:#}");
        assert!(next.contains("in PurePoint"), "{answer:#}");
        let message = answer["error"]["message"].as_str().unwrap();
        assert!(message.starts_with("it said"), "{answer:#}");
    }
}

#[tokio::test]
async fn given_a_role_should_show_what_it_allows_before_it_approves_that() {
    let approved = Arc::new(Mutex::new(None::<String>));
    let keep = approved.clone();
    let fake = fake(move |request| match request {
        Request::RoleList { .. } => {
            let done = lock(&keep).is_some();
            let mut role = json!({"name": "fixer", "place": "project", "approved": done,
                "digest": "d2", "content": "permissions: [read, start]\ndescription: a\u{202e}b"});
            match done {
                true => {
                    role["approved_by"] = json!({"agent": "ag-me", "agent_name": "Build",
                        "at": 60, "raised_from": "ask"});
                }
                false => {
                    role["approved_before"] = json!("permissions: [read]\ndescription: a\u{202e}b");
                    role["left_out"] = json!("/x/fixer.yaml, line 9: no rule allows every file");
                }
            }
            let broken = json!({"name": "broken", "place": "project", "approved": false,
                "digest": "d3", "content": "x", "problem": "it has no permissions"});
            Some(json!({"type": "role_list", "roles": [role, broken]}))
        }
        Request::RoleApprove { name, digest, .. } => {
            assert_eq!((&**name, &**digest), ("fixer", "d2"));
            *lock(&keep) = Some(name.clone());
            Some(json!({"type": "ok"}))
        }
        _ => None,
    });
    let approve = async |arguments| fake.call("role_approve", arguments).await;

    for (confirm, state) in [
        (json!(null), "not_approved_yet"),
        (json!("project:d1"), "changed_since"),
        // The same words, in a file that counts for every project.
        (json!("machine:d2"), "changed_since"),
    ] {
        let mut arguments = json!({"role": "fixer"});
        if !confirm.is_null() {
            arguments["confirm"] = confirm;
        }
        let first = approve(arguments).await;
        assert_eq!(first["state"], state, "{first:#}");
        let left_out = first["left_out"].as_str().unwrap();
        assert!(left_out.contains("line 9"), "{first:#}");
        assert_eq!(
            first["changed_since_approved"],
            json!(["- permissions: [read]", "+ permissions: [read, start]"])
        );
        // Nothing in it is hidden from who approves it.
        let file = first["file"].as_str().unwrap();
        assert!(file.contains("a\\u{202e}b"), "{file}");
        assert!(lock(&approved).is_none());
    }

    let done = approve(json!({"role": "fixer", "confirm": "project:d2"})).await;
    assert_eq!(done["state"], "approved", "{done:#}");
    assert_eq!(done["approved_by_agent"]["name"], "Build", "{done:#}");
    assert_eq!(done["computer_level_the_person_had_set"], "ask");
    let listed = json!({"kind": "roles", "name": "fixer"});
    let listed = fake.call("definition_list", listed).await;
    assert_eq!(listed["approved_by_agent"]["id"], "ag-me", "{listed:#}");

    // Again changes nothing.
    fake.asked();
    let again = approve(json!({"role": "fixer"})).await;
    assert_eq!(again["state"], "approved", "{again:#}");
    let approves = |one: &Request| matches!(one, Request::RoleApprove { .. });
    assert!(!fake.asked().iter().any(approves));

    let broken = fake
        .refused("role_approve", json!({"role": "broken"}))
        .await;
    assert_eq!(broken, "ROLE_INVALID");
    let missing = fake
        .refused("role_approve", json!({"role": "nobody"}))
        .await;
    assert_eq!(missing, "ROLE_NOT_FOUND");
}

#[tokio::test]
async fn given_a_machine_a_phone_or_a_check_should_ask_for_what_it_needs() {
    let fake = fake(|request| match request {
        Request::MeshUpdate { .. } => Some(json!({"type": "update_status", "member": "m-studio",
            "update": {"id": "up-1", "phase": "downloading", "from_version": "0.20.0",
                "to_version": null, "message": null, "started_at": 0, "updated_at": 0}})),
        Request::MeshRestart { .. } => Some(json!({"type": "mesh_admin_result",
            "op": "daemon_restart", "member": "m-studio"})),
        Request::PushUnregister { .. } => Some(json!({"type": "push_devices", "devices": []})),
        Request::PushTest { .. } => Some(json!({"type": "push_test_result", "result": "gone"})),
        Request::CommitCheckSet { enabled, .. } => {
            assert!(!enabled);
            Some(json!({"type": "commit_checks", "hooks": "installed", "checks": []}))
        }
        _ => None,
    });
    let care = async |arguments| fake.call("machine_change", arguments).await["state"].clone();
    assert_eq!(
        care(json!({"action": "update", "machine": "studio"})).await,
        "downloading"
    );
    assert_eq!(
        care(json!({"action": "restart", "machine": "studio"})).await,
        "restarting"
    );
    assert_eq!(
        care(json!({"action": "test_phone", "phone": "p-1"})).await,
        "gone"
    );
    let remove = json!({"action": "remove_phone", "phone": "p-1"});
    assert_eq!(care(remove).await, "done");
    for stray in [
        json!({"action": "restart", "phone": "p-1"}),
        json!({"action": "restart", "machine": "studio", "version": "0.20.0"}),
    ] {
        let code = fake.refused("machine_change", stray).await;
        assert_eq!(code, "INVALID_ARGUMENT");
    }
    let off = json!({"when": "before_push", "command": "cargo test", "on": false});
    let checks = fake.call("checks_change", off).await;
    assert_eq!(checks["hooks"], "installed", "{checks:#}");
}

#[tokio::test]
async fn given_the_audit_should_say_the_newest_first() {
    let fake = fake(|request| match request {
        Request::Audit { about, limit, .. } => {
            assert_eq!((about.as_deref(), *limit), (Some("ag-1"), 50));
            Some(json!({"type": "audit", "more": false, "entries": [
                {"at": 0, "fields": {"by": "ag-1", "op": "kill", "project": "-"}},
                {"at": 60, "fields": {"by": "ag-1", "op": "spawn", "outcome": "ok"}}]}))
        }
        _ => None,
    });
    let done = fake.call("audit_read", json!({"about": "ag-1"})).await;
    let rows = &done["newest_first"];
    assert_eq!(
        (&rows[0]["op"], &rows[0]["at"]),
        (&json!("spawn"), &json!("1970-01-01T00:01:00Z")),
        "{done:#}"
    );
    assert!(rows[1].get("project").is_none());
}

#[tokio::test]
async fn given_a_harness_with_servers_should_list_them_and_bring_in_the_one_named() {
    let fake = fake(|request| match request {
        Request::OwnToolsFind => Some(json!({"type": "own_tools_found", "found": [
            {"tool": {"name": "linear", "runs": {"kind": "web", "url": "https://a.com/mcp"}},
             "from": ["Codex"]}]})),
        Request::OwnToolsBringIn { names } => {
            assert_eq!(names, &["linear"]);
            Some(json!({"type": "own_tools", "revision": "1", "tools": []}))
        }
        _ => None,
    });
    let found = fake.call("tool_change", json!({"action": "find"})).await;
    let one = &found["found"][0];
    assert_eq!(
        (&one["name"], &one["is"], &one["from"][0]),
        (&json!("linear"), &json!("web"), &json!("Codex")),
        "{found:#}"
    );
    let import = json!({"action": "import", "name": "linear"});
    let added = fake.call("tool_change", import).await;
    assert_eq!(added["state"], "added", "{added:#}");
    let nameless = json!({"action": "import"});
    assert_eq!(
        fake.refused("tool_change", nameless).await,
        "INVALID_ARGUMENT"
    );
}
