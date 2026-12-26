use super::*;

#[test]
fn given_a_command_without_address_support_should_say_so() {
    assert_eq!(
        not_addressable("spawn"),
        "`pu spawn` does not take a machine address"
    );
}

// Labels (C30).

const MINI: Option<(&str, &str)> = Some(("m-mini", "mini"));

#[test]
fn given_a_remote_call_should_label_ids_as_addresses_and_leave_local_ones() {
    assert_eq!(label_for(MINI, "ag-x"), "mini:ag-x");
    assert_eq!(label_for(None, "ag-x"), "ag-x");
    // A label parses back to the same computer and ID.
    let labelled = label_for(MINI, "ag-x");
    let back = parse(&labelled).unwrap();
    assert_eq!((back.machine, back.id), ("mini", "ag-x"));
}

#[test]
fn given_remote_json_should_add_the_routes_machine_over_any_the_target_sent() {
    let mut value =
        serde_json::json!({"type": "logs_result", "machine": {"member_id": "m-forged"}});
    add_machine_for(MINI, &mut value);
    assert_eq!(
        value["machine"],
        serde_json::json!({"member_id": "m-mini", "name": "mini", "local": false})
    );
    let mut local = serde_json::json!({"type": "logs_result"});
    add_machine_for(None, &mut local);
    assert!(local.get("machine").is_none());
}

#[test]
fn given_a_remote_kill_or_logs_should_label_their_ids_for_text() {
    use pu_core::protocol::Response;
    let kill = Response::KillResult {
        killed: vec!["ag-a".into()],
        exit_codes: Default::default(),
        skipped: vec!["ag-b".into()],
    };
    let Some(Response::KillResult {
        killed, skipped, ..
    }) = label_text_for(MINI, &kill)
    else {
        panic!()
    };
    assert_eq!(
        (killed, skipped),
        (vec!["mini:ag-a".to_string()], vec!["mini:ag-b".to_string()])
    );
    let logs = Response::LogsResult {
        agent_id: "ag-a".into(),
        data: String::new(),
    };
    assert!(matches!(
        label_text_for(MINI, &logs),
        Some(Response::LogsResult { agent_id, .. }) if agent_id == "mini:ag-a"
    ));
    assert!(label_text_for(None, &logs).is_none());
}
