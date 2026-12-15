//! The device invite against the shared fixture (C46, ruling 8).

use serde_json::Value;

use super::*;

const FIXTURE: &str = include_str!("../../../../docs/reference/fixtures/mesh-invite/invites.json");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).unwrap()
}

fn cases<'a>(fixture: &'a Value, list: &str) -> &'a Vec<Value> {
    fixture[list].as_array().unwrap()
}

#[test]
fn given_the_fixture_valid_invites_should_parse_and_encode_to_the_same_payload() {
    let fixture = fixture();
    let now = fixture["now"].as_i64().unwrap();
    let valid = cases(&fixture, "valid");
    assert!(valid.len() >= 5);
    for case in valid {
        let payload = case["payload"].as_str().unwrap();
        let invite = Invite::parse(payload, now)
            .unwrap_or_else(|refusal| panic!("{}: {refusal}", case["name"]));
        assert_eq!(invite.encode(), payload, "{}", case["name"]);
    }
}

#[test]
fn given_the_fixture_refused_invites_should_name_each_refusal() {
    let fixture = fixture();
    let now = fixture["now"].as_i64().unwrap();
    let refused = cases(&fixture, "refused");
    for code in [
        "expired",
        "version",
        "root_sha256",
        "endpoint",
        "type",
        "token",
        "malformed",
    ] {
        assert!(
            refused.iter().any(|case| case["code"] == code),
            "the fixture covers {code}"
        );
    }
    for case in refused {
        let payload = case["payload"].as_str().unwrap();
        let refusal = Invite::parse(payload, now).expect_err(case["name"].as_str().unwrap());
        assert_eq!(
            refusal.as_str(),
            case["code"].as_str().unwrap(),
            "{}: {refusal}",
            case["name"]
        );
    }
}

#[test]
fn given_a_new_invite_should_carry_a_43_character_token_and_pass_its_own_check() {
    let token = new_token();
    assert_eq!(token.len(), 43);
    assert_ne!(token, new_token(), "random");
    let invite = Invite {
        kind: TYPE.into(),
        version: VERSION,
        mesh_id: "x-abcdefghijklmnop".into(),
        root_sha256: root_sha256(b"root"),
        computer: "m-abcdefghijklmnop".into(),
        name: "desk".into(),
        endpoints: vec!["10.0.0.2:47950".into()],
        hub: Vec::new(),
        token,
        expires_at: 1_000 + TTL_SECONDS,
    };
    invite.check(1_000).unwrap();
    let encoded = invite.encode();
    assert!(!encoded.contains("\"hub\""), "an empty hub is left out");
    let order = [
        "type",
        "version",
        "mesh_id",
        "root_sha256",
        "computer",
        "name",
        "endpoints",
        "token",
        "expires_at",
    ]
    .map(|key| encoded.find(&format!("\"{key}\":")).unwrap());
    assert!(order.is_sorted(), "C46's order: {encoded}");
    assert_eq!(Invite::parse(&encoded, 1_000).unwrap(), invite);
}

const REDIAL: &str = include_str!("../../../../docs/reference/fixtures/mesh-invite/redial.json");

/// Rev 2.8.6 ruling 32: the redial hint against the shared vectors.
#[test]
fn given_the_fixture_tokens_should_give_each_its_redial_hint() {
    let fixture: Value = serde_json::from_str(REDIAL).unwrap();
    let hinted = cases(&fixture, "cases");
    assert!(!hinted.is_empty());
    for case in hinted {
        let token = case["token"].as_str().unwrap();
        let hint = redial_hint(token);
        assert_eq!(hint.as_deref(), case["hint"].as_str(), "{}", case["name"]);
        let alpn = case["alpn"].as_str().unwrap();
        assert_eq!(
            redial_hint_of_alpn(alpn.as_bytes()),
            hint.as_deref(),
            "{}",
            case["name"]
        );
    }
    for case in cases(&fixture, "refused") {
        assert_eq!(
            redial_hint(case["token"].as_str().unwrap()),
            None,
            "{}",
            case["name"]
        );
    }
    assert_eq!(redial_hint_of_alpn(b"pu-redial/short"), None);
    assert_eq!(redial_hint_of_alpn(b"pu-enroll/1"), None);
}
