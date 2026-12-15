use pu_core::protocol::{LOCAL_LOCATION, Request, Response};

use super::*;

#[tokio::test]
async fn given_no_mesh_should_offer_only_this_computer_as_the_default() {
    let tmp = tempfile::TempDir::new().unwrap();
    let engine = Engine::new();
    let root = tmp.path().to_string_lossy().to_string();
    let answer = engine
        .handle_request(Request::ProjectLocations {
            project_root: root.clone(),
            set_default: None,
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
