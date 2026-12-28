use pu_core::audit::Wanted;
use pu_core::protocol::{AuditEntry, KillTarget, ToolCall};

use super::*;

fn agents_log(dir: &tempfile::TempDir) -> AuditLog {
    AuditLog::agents(dir.path())
}

fn audit(dir: &tempfile::TempDir) -> Arc<AgentsAudit> {
    let audit = Arc::new(AgentsAudit::default());
    audit.open(agents_log(dir));
    audit
}

fn caller() -> AgentCaller {
    AgentCaller {
        agent_id: "ag-2".into(),
        run_id: "r-2".into(),
        project_root: "/work".into(),
        started_by: vec!["ag-1".into()],
        access: Default::default(),
        call: None,
        by_a_tool: false,
    }
}

fn status() -> Asked {
    let request = Request::Status {
        project_root: "/work".into(),
        agent_id: None,
    };
    Asked::new(&request, Some("p-1"), None)
}

fn kill(id: &str) -> Asked {
    let request = Request::Kill {
        project_root: "/work".into(),
        target: KillTarget::Agent(id.into()),
        exclude: Vec::new(),
    };
    Asked::new(&request, Some("p-1"), None)
}

async fn written(audit: &AgentsAudit, dir: &tempfile::TempDir) -> Vec<AuditEntry> {
    audit.written(Duration::from_secs(5)).await;
    agents_log(dir).read(&Wanted::default(), 10_000).unwrap().0
}

fn get<'a>(entry: &'a AuditEntry, field: &str) -> &'a str {
    entry.fields.get(field).map_or("", String::as_str)
}

#[tokio::test]
async fn given_an_agents_request_should_say_who_did_what_and_how_it_went() {
    let dir = tempfile::tempdir().unwrap();
    let audit = audit(&dir);
    let mut tool = caller();
    tool.call = Some(ToolCall {
        tool: "agent_end".into(),
        id: Some("toolu_1".into()),
    });

    audit
        .asked(Some(&tool), kill("ag-3"))
        .answered(br#"{"type":"error","code":"AGENT_NOT_FOUND","message":"no ag-3"}"#);

    let [entry] = &written(&audit, &dir).await[..] else {
        panic!("one line")
    };
    let expected = [
        ("by", "ag-2"),
        ("run", "r-2"),
        ("role", "full"),
        ("from", "ag-1,person"),
        ("via", "tool"),
        ("tool", "agent_end"),
        ("call", "toolu_1"),
        ("op", "kill"),
        ("project", "p-1"),
        ("agent", "ag-3"),
        ("outcome", "error:AGENT_NOT_FOUND"),
    ];
    for (field, value) in expected {
        assert_eq!(get(entry, field), value, "{field}: {entry:?}");
    }
    assert!(get(entry, "ms").parse::<u64>().is_ok());
}

#[tokio::test]
async fn given_a_new_agent_should_name_it() {
    let dir = tempfile::tempdir().unwrap();
    let audit = audit(&dir);
    let made = Response::SpawnResult {
        worktree_id: None,
        agent_id: "ag-9".into(),
        status: pu_core::types::AgentStatus::Running,
        missing_env: Vec::new(),
        env_files_not_copied: Vec::new(),
    };
    audit.asked(Some(&caller()), status()).answered_with(&made);
    assert_eq!(get(&written(&audit, &dir).await[0], "made"), "ag-9");
}

#[tokio::test]
async fn given_an_agent_another_machine_started_should_not_say_the_person_here_did() {
    let mut started_there = caller();
    started_there.started_by = vec!["ag-1".into(), "m-mini".into()];
    assert!(who(Some(&started_there)).ends_with(" from=ag-1,m-mini"));
}

#[tokio::test]
async fn given_a_request_that_is_dropped_should_say_it_was_not_answered() {
    let dir = tempfile::tempdir().unwrap();
    let audit = audit(&dir);
    drop(audit.asked(Some(&caller()), kill("ag-3")));
    assert_eq!(
        get(&written(&audit, &dir).await[0], "outcome"),
        "unanswered"
    );
}

#[tokio::test]
async fn given_the_same_look_again_should_write_it_once_and_every_act_each_time() {
    let dir = tempfile::tempdir().unwrap();
    let audit = audit(&dir);
    for _ in 0..5 {
        audit
            .asked(Some(&caller()), status())
            .answered_with(&Response::Ok);
        audit
            .asked(Some(&caller()), kill("ag-3"))
            .answered_with(&Response::Ok);
    }
    // It went differently: that is news.
    audit
        .asked(Some(&caller()), status())
        .answered_with(&Response::error("BUSY", "no"));
    let ops: Vec<_> = written(&audit, &dir).await;
    let count = |op: &str| ops.iter().filter(|entry| get(entry, "op") == op).count();
    assert_eq!((count("status"), count("kill")), (2, 5));
}

#[tokio::test]
async fn given_the_same_look_by_a_tool_and_by_pu_should_write_both() {
    let dir = tempfile::tempdir().unwrap();
    let audit = audit(&dir);
    let by_tool = |id: &str| {
        let mut caller = caller();
        caller.call = Some(ToolCall {
            tool: "agent_list".into(),
            id: Some(id.into()),
        });
        caller
    };
    for caller in [by_tool("toolu_1"), by_tool("toolu_2"), caller()] {
        audit
            .asked(Some(&caller), status())
            .answered_with(&Response::Ok);
    }
    let lines = written(&audit, &dir).await;
    let how: Vec<_> = lines
        .iter()
        .map(|entry| (get(entry, "via"), get(entry, "call")))
        .collect();
    assert_eq!(how, [("tool", "toolu_1"), ("cli", "")]);
}

/// A run in a loop costs a bounded number of lines, and is told how much it
/// did: the count is written when its minute ends or the daemon stops.
#[tokio::test]
async fn given_a_run_in_a_loop_should_count_what_is_past_its_share() {
    let dir = tempfile::tempdir().unwrap();
    let audit = audit(&dir);
    for _ in 0..LINES + 7 {
        audit
            .asked(Some(&caller()), kill("ag-3"))
            .answered_with(&Response::Ok);
    }
    let mut other = caller();
    other.run_id = "r-other".into();
    audit
        .asked(Some(&other), kill("ag-3"))
        .answered_with(&Response::Ok);

    assert_eq!(written(&audit, &dir).await.len(), LINES as usize + 1);
    audit.flush(Duration::from_secs(5)).await;
    let entries = written(&audit, &dir).await;
    let last = entries.last().unwrap();
    assert_eq!(get(last, "left_out"), "7", "{last:?}");
    assert_eq!((get(last, "op"), get(last, "run")), ("kill", "r-2"));
}

/// Nothing a run does hides that it used the apps here, or with what.
#[tokio::test]
async fn given_a_run_in_a_loop_should_still_say_how_it_used_the_apps() {
    let dir = tempfile::tempdir().unwrap();
    let audit = audit(&dir);
    for _ in 0..LINES + 7 {
        audit
            .asked(Some(&caller()), kill("ag-3"))
            .answered_with(&Response::Ok);
    }
    let call = Request::OwnToolCall {
        call: pu_core::protocol::OwnToolCall {
            entry: "hand".into(),
            tool: "act".into(),
            arguments: Default::default(),
            answers: None,
            state: None,
            can_ask: true,
            chat: "chat".into(),
            folder: None,
        },
    };
    for _ in 0..LINES + 2 {
        let asked = Asked::new(&call, None, None).trusted(Some(Trust::Full));
        audit
            .asked(Some(&caller()), asked)
            .answered_with(&Response::Ok);
    }
    let entries = written(&audit, &dir).await;
    let used = entries.iter().filter(|it| get(it, "trust") == "full");
    assert_eq!(used.count(), LINES as usize);
    audit.flush(Duration::from_secs(5)).await;
    let entries = written(&audit, &dir).await;
    let left = entries.iter().filter(|it| !get(it, "left_out").is_empty());
    let left: Vec<_> = left.filter(|it| get(it, "trust") == "full").collect();
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(
        (get(left[0], "on"), get(left[0], "left_out")),
        ("hand", "2")
    );
}

#[tokio::test]
async fn given_text_a_caller_chose_should_never_make_a_field_or_grow_a_line() {
    let dir = tempfile::tempdir().unwrap();
    let audit = audit(&dir);
    let mut tool = caller();
    tool.call = Some(ToolCall {
        tool: "x\n1 by=ag-forged op=kill".into(),
        id: Some("y".repeat(10_000)),
    });
    let machine = Request::Health;
    let asked = Asked::new(&machine, None, Some("m-1 outcome=ok"));
    audit
        .asked(Some(&tool), asked)
        .answered_with(&Response::error("a b=c", "no"));

    let entries = written(&audit, &dir).await;
    assert_eq!(entries.len(), 1);
    assert_eq!(get(&entries[0], "by"), "ag-2");
    assert_eq!(get(&entries[0], "machine"), "m-1 outcome=ok");
    assert_eq!(get(&entries[0], "outcome"), "error:a b=c");
    assert_eq!(get(&entries[0], "call").len(), LONGEST);
}

/// ROLE-3: whatever a request carries, its text and secrets stay out.
#[tokio::test]
async fn given_requests_that_carry_text_should_record_none_of_it() {
    const SECRET: &str = "sk-very-secret";
    let dir = tempfile::tempdir().unwrap();
    let audit = audit(&dir);
    let hex: String = SECRET.bytes().map(|b| format!("{b:02x}")).collect();
    let requests: Vec<Request> = [
        serde_json::json!({"type": "conversation_submit", "agent_id": "ag-3", "request_id": SECRET, "text": SECRET}),
        serde_json::json!({"type": "input", "agent_id": "ag-3", "data": hex}),
        serde_json::json!({"type": "browser", "project_root": SECRET, "op": {"action": "navigate", "url": SECRET}}),
        serde_json::json!({"type": "spawn", "project_root": SECRET, "prompt": SECRET, "agent": SECRET, "name": SECRET}),
        serde_json::json!({"type": "own_tool_save", "secrets": {"KEY": SECRET},
            "tool": {"name": "db", "runs": {"kind": "web", "url": format!("https://{SECRET}.com")}}}),
        serde_json::json!({"type": "own_tool_signed_in", "name": "db", "address": SECRET}),
        serde_json::json!({"type": "own_tool_call", "call": {"entry": "db", "tool": "query",
            "arguments": {"sql": SECRET}, "state": SECRET, "chat": SECRET}}),
        serde_json::json!({"type": "fs_read", "path": SECRET}),
        serde_json::json!({"type": "fs_write", "path": SECRET, "data_base64": SECRET}),
    ]
    .into_iter()
    .map(|request| serde_json::from_value(request.clone()).unwrap_or_else(|e| panic!("{request}: {e}")))
    .collect();
    for request in &requests {
        audit
            .asked(Some(&caller()), Asked::new(request, None, None))
            .answered_with(&Response::error("FAILED", SECRET));
    }
    audit.flush(Duration::from_secs(5)).await;
    let log = std::fs::read_to_string(dir.path().join("audit/agents.log")).unwrap();
    assert_eq!(log.lines().count(), requests.len(), "{log}");
    assert!(!log.contains(SECRET) && !log.contains(&hex), "{log}");
    assert!(log.contains("on=db__query"), "{log}");
}

/// Every chat's server asks for the catalog twice a minute.
#[tokio::test]
async fn given_catalogs_should_write_only_the_refused() {
    let dir = tempfile::tempdir().unwrap();
    let audit = audit(&dir);
    let request = Request::OwnToolCatalog { after: None };
    for answer in [Response::Ok, Response::error("REVOKED", "")] {
        audit
            .asked(Some(&caller()), Asked::new(&request, None, None))
            .answered_with(&answer);
    }
    drop(audit.asked(Some(&caller()), Asked::new(&request, None, None)));
    let lines = written(&audit, &dir).await;
    assert_eq!(lines.len(), 1);
    assert_eq!(get(&lines[0], "outcome"), "REVOKED");
}

/// MESH-ISSUE.46: the writer appends every queued line in order, in batches,
/// and records the lines a full queue dropped.
#[test]
fn given_queued_lines_should_write_them_in_order_and_count_the_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let log = agents_log(&dir);
    let (queue, lines) = sync_channel(QUEUE);
    for n in 0..BATCH + 5 {
        queue.try_send(Item::Line(1, format!("n={n}"))).unwrap();
    }
    drop(queue);
    let dropped = AtomicU64::new(2);

    write_all(&log, &lines, &dropped);

    let (entries, _) = log.read(&Wanted::default(), 10_000).unwrap();
    let numbers: Vec<_> = entries.iter().filter_map(|e| e.fields.get("n")).collect();
    let expected: Vec<_> = (0..BATCH + 5).map(|n| n.to_string()).collect();
    assert_eq!(numbers, expected.iter().collect::<Vec<_>>());
    let lost: Vec<_> = entries
        .iter()
        .filter_map(|e| e.fields.get("dropped"))
        .collect();
    assert_eq!(lost, ["2"], "the drops are recorded once");
}

/// MESH-ISSUE.46: a line past a full queue is counted, never waited for.
#[test]
fn given_a_full_queue_should_count_the_line_and_go_on() {
    let dir = tempfile::tempdir().unwrap();
    let (queue, _lines) = sync_channel(1);
    let writer = AuditWriter {
        log: agents_log(&dir),
        queue,
        dropped: Arc::default(),
    };
    writer.push(1, "kept".into());
    writer.push(2, "dropped".into());
    assert_eq!(writer.dropped.load(Ordering::Relaxed), 1);
}

/// Only the start of a long answer is kept, and a failed setup's is long.
#[tokio::test]
async fn given_an_error_too_long_to_keep_should_still_record_its_code() {
    let dir = tempfile::tempdir().unwrap();
    let audit = audit(&dir);
    let long = |response: &Response| serde_json::to_vec(response).unwrap()[..4096].to_vec();
    let failed = long(&Response::error("WORKTREE_SETUP_FAILED", "x".repeat(5000)));
    let answers = [
        failed,
        format!("{{\"type\":\"audit\",{}", "x".repeat(5000)).into_bytes(),
    ];
    for answer in answers {
        audit
            .asked(Some(&caller()), Asked::unreadable())
            .answered(&answer);
    }
    audit.flush(Duration::from_secs(5)).await;
    let log = std::fs::read_to_string(dir.path().join("audit/agents.log")).unwrap();
    let mut lines = log.lines();
    assert!(
        lines
            .next()
            .unwrap()
            .contains(" outcome=error:WORKTREE_SETUP_FAILED "),
        "{log}"
    );
    assert!(lines.next().unwrap().contains(" outcome=ok "), "{log}");
}

/// One that never stops asking can't push out what is written.
#[tokio::test]
async fn given_more_answers_than_a_minute_holds_should_count_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let audit = audit(&dir);
    let answers = Answers::of(&audit, &Principal::Agent(caller()));
    for at in 0..LINES + 5 {
        answers.wrote("shop", &format!("Pay {at}?"), &[], 0, "allowed");
    }
    // Others have a share of their own.
    audit
        .asked(Some(&caller()), status())
        .answered_with(&Response::Ok);
    audit.flush(Duration::from_secs(5)).await;
    let lines = written(&audit, &dir).await;
    let asked = lines.iter().filter(|line| !get(line, "asked").is_empty());
    assert_eq!(asked.count(), LINES as usize);
    let left: Vec<_> = lines.iter().map(|line| get(line, "left_out")).collect();
    assert_eq!(left.iter().filter(|it| !it.is_empty()).count(), 1);
    assert!(left.contains(&"5"), "{left:?}");
    assert_eq!(lines.len(), LINES as usize + 2);
}

#[test]
fn given_who_is_let_in_or_which_role_is_approved_should_name_it_but_no_code() {
    for (request, name) in [
        (r#"{"type": "mesh_approve", "member": "d-1"}"#, Some("d-1")),
        (
            r#"{"type": "mesh_add_admin", "member": "m-1"}"#,
            Some("m-1"),
        ),
        (r#"{"type": "mesh_revoke", "member": "m-1"}"#, Some("m-1")),
        (
            r#"{"type": "role_approve", "project_root": "/work", "name": "fixer", "digest": "x"}"#,
            Some("fixer"),
        ),
        (r#"{"type": "mesh_join", "code": "pu-secret"}"#, None),
    ] {
        let request: Request = serde_json::from_str(request).unwrap();
        assert_eq!(named(&request).as_deref(), name, "{request:?}");
    }
}

#[tokio::test]
async fn given_many_lines_should_still_say_whom_an_agent_let_in() {
    let dir = tempfile::tempdir().unwrap();
    let audit = audit(&dir);
    for _ in 0..LINES {
        audit
            .asked(Some(&caller()), kill("ag-3"))
            .answered_with(&Response::Ok);
    }
    let approve = |member: &str| Asked::new(&approve(member), None, None);
    for member in ["d-1", "d-2"] {
        audit
            .asked(Some(&caller()), approve(member))
            .answered_with(&Response::Ok);
    }
    // One that comes to nothing can name anything, as often as it likes.
    audit
        .asked(Some(&caller()), approve("d-3"))
        .answered_with(&Response::error("MESH", "no"));
    audit.flush(Duration::from_secs(5)).await;
    let entries = written(&audit, &dir).await;
    let left = entries.iter().filter(|it| get(it, "op") == "mesh_approve");
    let mut left: Vec<_> = left.map(|it| get(it, "on")).collect();
    left.sort_unstable();
    assert_eq!(left, ["", "d-1", "d-2"]);
}

fn approve(member: &str) -> Request {
    serde_json::from_value(serde_json::json!({"type": "mesh_approve", "member": member})).unwrap()
}
