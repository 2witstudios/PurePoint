use pu_core::protocol::{LOCAL_LOCATION, LocationOption, Request, Response};

use super::*;

#[tokio::test]
async fn given_no_mesh_should_offer_only_this_computer_as_the_default() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let root = tmp.path().to_string_lossy().to_string();
    let answer = engine
        .handle_request(Request::ProjectLocations {
            project_root: root.clone(),
        })
        .await;
    let Response::ProjectLocations(report) = answer else {
        panic!("expected ProjectLocations, got {answer:?}");
    };
    assert_eq!(report.default_location, LOCAL_LOCATION);
    assert_eq!(report.locations.len(), 1);
    assert_eq!(report.locations[0].key, LOCAL_LOCATION);
    assert_eq!(report.locations[0].checkout.as_deref(), Some(root.as_str()));
    assert!(report.locations[0].can_spawn);
}

#[test]
fn given_mesh_codes_should_show_their_c31_states() {
    assert_eq!(state_of("PEER_UNREACHABLE"), "unreachable");
    assert_eq!(state_of("not_granted"), "not_granted");
    assert_eq!(state_of("PARSE_ERROR"), "version");
    assert_eq!(state_of("WHATEVER"), "error");
}

#[test]
fn given_a_stored_last_location_should_default_to_it_only_while_it_is_a_location() {
    let option = |key: &str| LocationOption {
        key: key.into(),
        name: key.into(),
        state: "online".into(),
        checkout: None,
        can_spawn: true,
        tcc_protected: false,
    };
    let locations = [option(LOCAL_LOCATION), option("m-studio")];
    let pick = |stored: Option<&str>| {
        default_location(stored.map(str::to_owned), Some("m-me"), &locations)
    };
    assert_eq!(pick(None), LOCAL_LOCATION);
    // This computer's own member ID is Local here.
    assert_eq!(pick(Some("m-me")), LOCAL_LOCATION);
    assert_eq!(pick(Some("m-studio")), "m-studio");
    assert_eq!(pick(Some("M-STUDIO")), "m-studio");
    // A computer gone from the roster, or an SSH machine only another
    // client knows, is no default.
    assert_eq!(pick(Some("m-gone")), LOCAL_LOCATION);
    assert_eq!(pick(Some("ssh-box")), LOCAL_LOCATION);
}
