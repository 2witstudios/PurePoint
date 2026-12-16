use super::*;

fn target(mac: &str, network: &str) -> WakeTarget {
    WakeTarget {
        mac: mac.into(),
        network: network.into(),
    }
}

#[test]
fn given_published_targets_should_keep_the_last_usable_ones_across_a_reopen() {
    let dir = tempfile::TempDir::new().unwrap();
    let book = WakeBook::default();
    book.open(dir.path().to_path_buf());

    assert!(book.record("m-a", &[target("aa:bb:cc:dd:ee:01", "192.168.1.20/24")], 10));
    assert!(!book.record("m-a", &[target("aa:bb:cc:dd:ee:01", "192.168.1.20/24")], 11));
    // Interfaces down (asleep), or nothing usable: the last list stays.
    assert!(!book.record("m-a", &[], 12));
    assert!(!book.record("m-a", &[target("aa:bb:cc:dd:ee:01", "127.0.0.1/8")], 13));
    assert!(book.record("m-b", &[target("aa:bb:cc:dd:ee:02", "10.0.0.2/24")], 14));

    let reopened = WakeBook::default();
    reopened.open(dir.path().to_path_buf());
    let a = reopened.get("m-a").unwrap();
    assert_eq!(a.at, 10);
    assert_eq!(a.targets, [target("aa:bb:cc:dd:ee:01", "192.168.1.20/24")]);

    reopened.retain(&HashSet::from(["m-b"]));
    assert!(reopened.get("m-a").is_none());
    let again = WakeBook::default();
    again.open(dir.path().to_path_buf());
    assert!(again.get("m-a").is_none());
    assert!(again.get("m-b").is_some());
}

#[test]
fn given_this_computer_should_publish_only_well_formed_targets() {
    for target in own_targets() {
        assert!(valid_target(&target), "{target:?}");
    }
}

#[test]
fn given_targets_on_no_network_of_this_computer_should_refuse_to_send() {
    let error = send(&[target("aa:bb:cc:dd:ee:01", "203.0.113.9/24")]).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
}
