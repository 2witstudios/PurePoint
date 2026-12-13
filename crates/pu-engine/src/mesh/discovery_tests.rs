use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::*;

fn resolved(instance: &str, txt: &[(&str, &str)], addresses: &[&str]) -> Seen {
    Seen::Resolved {
        instance: instance.into(),
        txt: txt
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<HashMap<_, _>>(),
        addresses: addresses.iter().map(|a| a.parse().unwrap()).collect(),
    }
}

#[test]
fn given_a_mesh_id_should_hash_to_eight_base32_characters() {
    let hash = mesh_hash("mesh-one");
    assert_eq!(hash.len(), 8);
    assert!(
        hash.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    );
    assert_eq!(hash, mesh_hash("mesh-one"));
    assert_ne!(hash, mesh_hash("mesh-two"));
}

#[test]
fn given_an_instance_of_this_mesh_should_keep_its_lan_addresses() {
    let found = Found::new(Arc::new(|_: &str| true));
    found.take(
        "aaaaaaaa",
        resolved(
            "m-b",
            &[("v", "1"), ("m", "m-b"), ("x", "aaaaaaaa")],
            &["192.168.1.20:47950", "8.8.8.8:47950", "[fe80::1]:47950"],
        ),
    );
    assert_eq!(
        found.candidates("m-b"),
        vec!["192.168.1.20:47950".parse::<SocketAddr>().unwrap()]
    );
}

#[test]
fn given_another_mesh_or_a_mismatched_name_should_ignore_the_instance() {
    let found = Found::new(Arc::new(|_: &str| true));
    let address = ["192.168.1.20:47950"];
    found.take(
        "aaaaaaaa",
        resolved(
            "m-b",
            &[("v", "1"), ("m", "m-b"), ("x", "bbbbbbbb")],
            &address,
        ),
    );
    found.take(
        "aaaaaaaa",
        resolved(
            "m-c",
            &[("v", "1"), ("m", "m-x"), ("x", "aaaaaaaa")],
            &address,
        ),
    );
    found.take(
        "aaaaaaaa",
        resolved(
            "m-d",
            &[("v", "2"), ("m", "m-d"), ("x", "aaaaaaaa")],
            &address,
        ),
    );
    for member in ["m-b", "m-c", "m-d", "m-x"] {
        assert!(found.candidates(member).is_empty(), "{member}");
    }
}

#[test]
fn given_a_removed_instance_should_forget_it() {
    let found = Found::new(Arc::new(|_: &str| true));
    found.take(
        "aaaaaaaa",
        resolved(
            "m-b",
            &[("v", "1"), ("m", "m-b"), ("x", "aaaaaaaa")],
            &["10.0.0.5:47950"],
        ),
    );
    found.take(
        "aaaaaaaa",
        Seen::Removed {
            instance: "m-b".into(),
        },
    );
    assert!(found.candidates("m-b").is_empty());
}

fn ours(instance: &str, addresses: &[&str]) -> Seen {
    resolved(
        instance,
        &[("v", "1"), ("m", instance), ("x", "aaaaaaaa")],
        addresses,
    )
}

/// Review #6: an instance outside the roster in force is not kept, and a
/// member dropped from the roster is no longer a candidate.
#[test]
fn given_the_roster_should_keep_only_its_members() {
    let roster = Arc::new(std::sync::Mutex::new(vec!["m-b".to_string()]));
    let found = {
        let roster = roster.clone();
        Found::new(Arc::new(move |member: &str| {
            roster.lock().unwrap().iter().any(|m| m == member)
        }))
    };
    found.take("aaaaaaaa", ours("m-b", &["10.0.0.5:47950"]));
    found.take("aaaaaaaa", ours("m-stranger", &["10.0.0.6:47950"]));

    assert_eq!(found.candidates("m-b").len(), 1);
    assert!(found.candidates("m-stranger").is_empty());
    roster.lock().unwrap().clear();
    assert!(found.candidates("m-b").is_empty());
}

/// Code review #5: a resolution replaces the member's addresses, so an
/// address it no longer has is forgotten while the instance stays up; at
/// most MAX_ADDRESSES are kept.
#[test]
fn given_a_new_resolution_should_replace_the_addresses_and_cap_them() {
    let found = Found::new(Arc::new(|_: &str| true));
    found.take(
        "aaaaaaaa",
        ours("m-b", &["10.0.0.5:47950", "192.168.1.9:47950"]),
    );
    found.take("aaaaaaaa", ours("m-b", &["10.0.0.7:47950"]));
    assert_eq!(
        found.candidates("m-b"),
        vec!["10.0.0.7:47950".parse::<SocketAddr>().unwrap()]
    );

    let many: Vec<String> = (1..=MAX_ADDRESSES + 4)
        .map(|i| format!("10.0.1.{i}:47950"))
        .collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    found.take("aaaaaaaa", ours("m-b", &many));
    assert_eq!(found.candidates("m-b").len(), MAX_ADDRESSES);
}

/// Review #6: an address not seen again within the TTL is forgotten (a
/// member gone without a goodbye); seeing it again keeps it.
#[test]
fn given_an_address_not_seen_within_the_ttl_should_forget_it() {
    let found = Found::new(Arc::new(|_: &str| true));
    let start = Instant::now();
    found.take_at("aaaaaaaa", ours("m-b", &["10.0.0.5:47950"]), start);
    found.take_at("aaaaaaaa", ours("m-c", &["10.0.0.6:47950"]), start);
    let later = start + LAST_SEEN_TTL - Duration::from_secs(1);
    found.take_at("aaaaaaaa", ours("m-c", &["10.0.0.6:47950"]), later);

    let after = start + LAST_SEEN_TTL + Duration::from_secs(1);
    assert!(found.candidates_at("m-b", after).is_empty());
    assert_eq!(found.candidates_at("m-c", after).len(), 1);
}

/// Review #6: at most MAX_MEMBERS members, expired ones making room.
#[test]
fn given_more_members_than_the_cap_should_refuse_new_ones_until_some_expire() {
    let found = Found::new(Arc::new(|_: &str| true));
    let start = Instant::now();
    for i in 0..MAX_MEMBERS {
        found.take_at(
            "aaaaaaaa",
            ours(&format!("m-{i}"), &["10.0.0.5:47950"]),
            start,
        );
    }
    found.take_at("aaaaaaaa", ours("m-late", &["10.0.0.7:47950"]), start);
    assert!(found.candidates_at("m-late", start).is_empty());

    let after = start + LAST_SEEN_TTL + Duration::from_secs(1);
    found.take_at("aaaaaaaa", ours("m-late", &["10.0.0.7:47950"]), after);
    assert_eq!(found.candidates_at("m-late", after).len(), 1);
}

/// Wait until `check` holds, up to `limit`.
fn eventually(limit: Duration, mut check: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        if check() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    check()
}

/// C23 over the real responder: one computer advertises, another browsing
/// for the same mesh finds it at the advertised port, and one browsing for
/// another mesh does not. It needs a private-network interface with
/// multicast and fails without one, so CI cannot pass it by skipping; a
/// machine without one sets `PU_TEST_NO_MULTICAST=1` (§11 manual list).
#[test]
fn given_an_advertising_member_should_be_found_by_its_mesh_only() {
    let addresses = crate::mesh::edge::interface_addresses()
        .into_iter()
        .filter(|ip| {
            ip.is_ipv4()
                && !matches!(
                    pu_core::mesh::address::ip_class(*ip),
                    Some(pu_core::mesh::address::HostClass::Tailnet)
                )
        })
        .collect::<Vec<_>>();
    if addresses.is_empty() {
        assert!(
            std::env::var_os("PU_TEST_NO_MULTICAST").is_some(),
            "no private IPv4 interface for DNS-SD; set PU_TEST_NO_MULTICAST=1 to skip"
        );
        return;
    }
    let member = format!("m-test-{}", std::process::id());
    let port = 47_000 + (std::process::id() % 900) as u16;
    let ours = mesh_hash(&format!("mesh-ours-{member}"));
    let theirs = mesh_hash(&format!("mesh-theirs-{member}"));

    let anyone: Admit = Arc::new(|_: &str| true);
    let advertiser = Discovery::start(ours.clone(), anyone.clone()).expect("the responder starts");
    advertiser.advertise(Some(Advert {
        member_id: member.clone(),
        mesh_hash: ours.clone(),
        addresses: addresses
            .iter()
            .map(|ip| std::net::SocketAddr::new(*ip, port))
            .collect(),
    }));
    let same_mesh = Discovery::start(ours, anyone.clone()).expect("the responder starts");
    let other_mesh = Discovery::start(theirs, anyone).expect("the responder starts");

    assert!(
        eventually(Duration::from_secs(15), || !same_mesh
            .candidates(&member)
            .is_empty()),
        "the same mesh finds the member"
    );
    let found = same_mesh.candidates(&member);
    assert!(found.iter().all(|a| a.port() == port), "{found:?}");
    assert!(
        found.iter().any(|a| addresses.contains(&a.ip())),
        "{found:?} names an advertised address of {addresses:?}"
    );
    assert!(other_mesh.candidates(&member).is_empty());
    // The same mesh, but a roster without the member: never kept.
    let stranger = member.clone();
    let without = Discovery::start(
        mesh_hash(&format!("mesh-ours-{member}")),
        Arc::new(move |m: &str| m != stranger),
    )
    .expect("the responder starts");
    std::thread::sleep(Duration::from_secs(3));
    assert!(without.candidates(&member).is_empty());

    advertiser.advertise(None);
    assert!(
        eventually(Duration::from_secs(15), || same_mesh
            .candidates(&member)
            .is_empty()),
        "a withdrawn advertisement is forgotten"
    );
}
