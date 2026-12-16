use super::*;

fn target(mac: &str, network: &str) -> WakeTarget {
    WakeTarget {
        mac: mac.into(),
        network: network.into(),
    }
}

#[test]
fn given_a_mac_should_build_the_magic_packet() {
    let mac = parse_mac("AA:bb:cc:dd:ee:01").unwrap();
    let packet = magic_packet(mac);
    assert_eq!(&packet[..6], &[0xff; 6]);
    for chunk in packet[6..].chunks(6) {
        assert_eq!(chunk, &mac);
    }
    assert_eq!(format_mac(mac), "aa:bb:cc:dd:ee:01");
}

#[test]
fn given_malformed_or_reserved_macs_should_refuse_them() {
    for bad in [
        "",
        "aa:bb:cc:dd:ee",
        "aa:bb:cc:dd:ee:ff:00",
        "aa:bb:cc:dd:ee:gg",
        "a:bb:cc:dd:ee:ff",
        "00:00:00:00:00:00",
        "ff:ff:ff:ff:ff:ff",
    ] {
        assert!(parse_mac(bad).is_none(), "{bad}");
    }
    assert!(parse_mac("aa-bb-cc-dd-ee-ff").is_some());
}

#[test]
fn given_a_network_should_compute_membership_and_broadcast() {
    let network = Network::parse("192.168.1.20/24").unwrap();
    assert!(network.contains("192.168.1.200".parse().unwrap()));
    assert!(!network.contains("192.168.2.1".parse().unwrap()));
    assert_eq!(
        network.broadcast(),
        "192.168.1.255".parse::<Ipv4Addr>().unwrap()
    );
    let wide = Network::parse("10.1.2.3/8").unwrap();
    assert_eq!(
        wide.broadcast(),
        "10.255.255.255".parse::<Ipv4Addr>().unwrap()
    );
    assert!(Network::parse("10.0.0.1/33").is_none());
    assert!(Network::parse("10.0.0.1").is_none());
}

#[test]
fn given_a_relay_on_the_same_lan_should_plan_one_send_per_target() {
    let targets = [
        target("aa:bb:cc:dd:ee:01", "192.168.1.20/24"),
        target("aa:bb:cc:dd:ee:02", "10.0.0.5/24"),
    ];
    let own = [Network::parse("192.168.1.7/24").unwrap()];
    let sends = plan(&targets, &own);
    assert_eq!(sends.len(), 1);
    let (from, to, packet) = sends[0];
    assert_eq!(from, "192.168.1.7".parse::<Ipv4Addr>().unwrap());
    assert_eq!(to, "192.168.1.255".parse::<Ipv4Addr>().unwrap());
    assert_eq!(&packet[6..12], &[0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0x01]);
    assert!(reaches(&targets, &own));
}

#[test]
fn given_a_relay_on_another_network_should_plan_nothing() {
    let targets = [target("aa:bb:cc:dd:ee:01", "192.168.1.20/24")];
    let own = [
        Network::parse("192.168.2.7/24").unwrap(),
        // Same addresses, another prefix: not the same network.
        Network::parse("192.168.1.7/16").unwrap(),
    ];
    assert!(plan(&targets, &own).is_empty());
    assert!(!reaches(&targets, &own));
}

#[test]
fn given_unusable_targets_should_skip_them() {
    let own = [
        Network::parse("127.0.0.1/8").unwrap(),
        Network::parse("169.254.3.4/16").unwrap(),
    ];
    for bad in [
        target("aa:bb:cc:dd:ee:01", "127.0.0.5/8"),
        target("aa:bb:cc:dd:ee:01", "169.254.9.9/16"),
        target("00:00:00:00:00:00", "192.168.1.2/24"),
        target("aa:bb:cc:dd:ee:01", "192.168.1.2/31"),
        target("aa:bb:cc:dd:ee:01", "8.8.8.8/24"),
        target("aa:bb:cc:dd:ee:01", "100.64.1.2/10"),
    ] {
        assert!(!valid_target(&bad), "{bad:?}");
        assert!(plan(std::slice::from_ref(&bad), &own).is_empty());
    }
}

#[test]
fn given_a_published_list_should_keep_valid_targets_in_one_form() {
    let kept = clean(&[
        target("AA-BB-CC-DD-EE-01", "192.168.1.2/24"),
        target("aa:bb:cc:dd:ee:01", "192.168.1.2/24"),
        target("aa:bb:cc:dd:ee:02", "8.8.8.8/24"),
    ]);
    assert_eq!(kept, [target("aa:bb:cc:dd:ee:01", "192.168.1.2/24")]);
    let many: Vec<WakeTarget> = (0..20)
        .map(|n| target(&format!("aa:bb:cc:dd:ee:{n:02x}"), "10.0.0.2/8"))
        .collect();
    assert_eq!(clean(&many).len(), MAX_TARGETS);
}
