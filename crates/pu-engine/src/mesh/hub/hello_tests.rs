use super::*;

const OPENSSL: &[(&str, &[u8])] = &[
    (
        "openssl_sni_alpn",
        include_bytes!("fixtures/openssl_sni_alpn.bin"),
    ),
    (
        "openssl_tls13_only",
        include_bytes!("fixtures/openssl_tls13_only.bin"),
    ),
];

/// A real rustls ClientHello for `name`, offering `alpn`.
fn rustls_hello(name: &str, alpn: &[&[u8]]) -> Vec<u8> {
    use rustls::pki_types::ServerName;
    let provider = crate::mesh::edge::provider();
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_no_client_auth();
    config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    let mut conn = rustls::ClientConnection::new(
        std::sync::Arc::new(config),
        ServerName::try_from(name.to_string()).unwrap(),
    )
    .unwrap();
    let mut out = Vec::new();
    while conn.wants_write() {
        conn.write_tls(&mut out).unwrap();
    }
    out
}

fn complete(buf: &[u8]) -> (ClientHello, usize) {
    match parse(buf).unwrap() {
        Progress::Complete { hello, len } => (hello, len),
        Progress::Incomplete => panic!("incomplete"),
    }
}

#[test]
fn given_a_rustls_hello_should_read_its_name_and_alpn() {
    let bytes = rustls_hello("m-abcdefghijklmnop.mesh.pu", &[b"pu-peer/1"]);
    let (hello, len) = complete(&bytes);
    assert_eq!(len, bytes.len());
    assert_eq!(
        hello.server_name.as_deref(),
        Some("m-abcdefghijklmnop.mesh.pu")
    );
    assert_eq!(hello.alpn, vec![b"pu-peer/1".to_vec()]);
}

#[test]
fn given_openssl_hellos_should_read_their_name() {
    for (name, bytes) in OPENSSL {
        let (hello, len) = complete(bytes);
        assert_eq!(len, bytes.len(), "{name}");
        assert_eq!(
            hello.server_name.as_deref(),
            Some("m-abcdefghijklmnop.mesh.pu"),
            "{name}"
        );
    }
    assert_eq!(complete(OPENSSL[0].1).0.alpn, vec![b"pu-peer/1".to_vec()]);
}

#[test]
fn given_any_prefix_should_ask_for_more_and_never_refuse() {
    let bytes = rustls_hello("m-x.mesh.pu", &[]);
    for cut in 0..bytes.len() {
        assert_eq!(
            parse(&bytes[..cut]),
            Ok(Progress::Incomplete),
            "cut at {cut}"
        );
    }
}

#[test]
fn given_bytes_after_the_record_should_report_the_record_length() {
    let mut bytes = rustls_hello("m-x.mesh.pu", &[]);
    let len = bytes.len();
    bytes.extend_from_slice(b"\x17\x03\x03\x00\x01x");
    assert_eq!(complete(&bytes).1, len);
}

#[test]
fn given_a_hello_split_over_two_records_should_refuse_it() {
    let bytes = rustls_hello("m-x.mesh.pu", &[]);
    let body = &bytes[HEADER..];
    let (a, b) = body.split_at(body.len() / 2);
    let record = |part: &[u8]| {
        let mut r = vec![HANDSHAKE, 3, 1];
        r.extend_from_slice(&(part.len() as u16).to_be_bytes());
        r.extend_from_slice(part);
        r
    };
    let mut split = record(a);
    split.extend(record(b));
    assert_eq!(parse(&split), Err(Refused::NotOneClientHello));
}

#[test]
fn given_other_first_bytes_should_refuse_at_once() {
    for start in [
        &b"GET / HTTP/1.1\r\n"[..],
        b"PUMUX 1\n",
        b"\x17\x03\x03",
        b"\x16\x02",
    ] {
        assert!(parse(start).is_err(), "{start:?}");
    }
    let oversize = [HANDSHAKE, 3, 1, 0x40, 0x01];
    assert_eq!(parse(&oversize), Err(Refused::NotHandshake));
}

#[test]
fn given_a_duplicate_server_name_should_refuse_it() {
    let bytes = rustls_hello("m-x.mesh.pu", &[]);
    // Append a second server_name extension and fix the three lengths.
    let ext: &[u8] = &[0, 0, 0, 8, 0, 6, 0, 0, 3, b'a', b'.', b'b'];
    let mut tampered = bytes.clone();
    tampered.extend_from_slice(ext);
    let grow = |at: usize, width: usize, buf: &mut Vec<u8>| {
        let mut n = 0usize;
        for i in 0..width {
            n = n << 8 | usize::from(buf[at + i]);
        }
        n += ext.len();
        for i in 0..width {
            buf[at + i] = (n >> (8 * (width - 1 - i))) as u8;
        }
    };
    grow(3, 2, &mut tampered); // record
    grow(6, 3, &mut tampered); // handshake
    // The extensions length: after version, random, session, suites, compression.
    let mut at = HEADER + 4 + 2 + 32;
    at += 1 + usize::from(tampered[at]);
    at += 2 + usize::from(u16::from_be_bytes([tampered[at], tampered[at + 1]]));
    at += 1 + usize::from(tampered[at]);
    grow(at, 2, &mut tampered);
    assert_eq!(parse(&tampered), Err(Refused::DuplicateExtension));
}

#[tokio::test]
async fn given_segments_should_accumulate_until_the_record_is_complete() {
    let bytes = rustls_hello("m-x.mesh.pu", &[b"pu-peer/1"]);
    let (mut client, mut hub) = tokio::io::duplex(64);
    let sent = bytes.clone();
    tokio::spawn(async move {
        use tokio::io::AsyncWriteExt;
        for chunk in sent.chunks(7) {
            client.write_all(chunk).await.unwrap();
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        // Held open: the reader must not wait for more than the record.
        std::future::pending::<()>().await;
    });
    let (hello, buffered) = read(&mut hub, Duration::from_secs(5)).await.unwrap();
    assert_eq!(hello.server_name.as_deref(), Some("m-x.mesh.pu"));
    assert_eq!(buffered, bytes);
}

#[tokio::test(start_paused = true)]
async fn given_a_slow_or_closed_client_should_refuse_by_the_deadline() {
    let (_client, mut hub) = tokio::io::duplex(64);
    assert_eq!(
        read(&mut hub, Duration::from_secs(5)).await,
        Err(Refused::Timeout)
    );
    let (client, mut hub) = tokio::io::duplex(64);
    drop(client);
    assert_eq!(
        read(&mut hub, Duration::from_secs(5)).await,
        Err(Refused::Closed)
    );
}

fn seeds() -> &'static [Vec<u8>] {
    static SEEDS: std::sync::OnceLock<Vec<Vec<u8>>> = std::sync::OnceLock::new();
    SEEDS.get_or_init(|| {
        let mut seeds: Vec<Vec<u8>> = OPENSSL.iter().map(|(_, b)| b.to_vec()).collect();
        seeds.push(rustls_hello(
            "m-abcdefghijklmnop.mesh.pu",
            &[b"pu-peer/1", b"pu-hub/1"],
        ));
        seeds.push(rustls_hello("a.b", &[]));
        seeds
    })
}

/// One mutation of a seed: a byte set, a bit flipped, a cut, an insert, or
/// a 16-bit length-like field set to an extreme.
#[derive(Debug, Clone)]
enum Mutation {
    Set(usize, u8),
    Flip(usize, u8),
    Cut(usize),
    Insert(usize, u8),
    Length(usize, u16),
}

fn mutation() -> impl proptest::strategy::Strategy<Value = Mutation> {
    use proptest::prelude::*;
    prop_oneof![
        (any::<usize>(), any::<u8>()).prop_map(|(at, b)| Mutation::Set(at, b)),
        (any::<usize>(), 0u8..8).prop_map(|(at, bit)| Mutation::Flip(at, bit)),
        any::<usize>().prop_map(Mutation::Cut),
        (any::<usize>(), any::<u8>()).prop_map(|(at, b)| Mutation::Insert(at, b)),
        (
            any::<usize>(),
            prop_oneof![
                Just(0u16),
                Just(1),
                Just(0x4000),
                Just(0xffff),
                any::<u16>()
            ]
        )
            .prop_map(|(at, v)| Mutation::Length(at, v)),
    ]
}

fn apply(bytes: &mut Vec<u8>, mutation: &Mutation) {
    if bytes.is_empty() {
        return;
    }
    let at = |i: &usize| i % bytes.len();
    match mutation {
        Mutation::Set(i, b) => {
            let i = at(i);
            bytes[i] = *b
        }
        Mutation::Flip(i, bit) => {
            let i = at(i);
            bytes[i] ^= 1 << bit
        }
        Mutation::Cut(i) => {
            let i = at(i);
            bytes.truncate(i)
        }
        Mutation::Insert(i, b) => {
            let i = at(i);
            bytes.insert(i, *b)
        }
        Mutation::Length(i, v) => {
            let i = at(i);
            if i + 1 < bytes.len() {
                bytes[i..i + 2].copy_from_slice(&v.to_be_bytes());
            }
        }
    }
}

proptest::proptest! {
    // Fuzzing (ruling 10), bounded for CI: every mutation of real rustls and
    // OpenSSL hellos parses within its record or is refused; it never
    // panics, reads past the buffer, or claims more than one record.
    #![proptest_config(proptest::prelude::ProptestConfig {
        cases: std::env::var("PU_HELLO_FUZZ_CASES").ok().and_then(|n| n.parse().ok()).unwrap_or(20_000),
        failure_persistence: None,
        ..Default::default()
    })]
    #[test]
    fn given_mutated_real_hellos_should_never_panic_or_overread(
        seed in 0usize..4,
        mutations in proptest::collection::vec(mutation(), 1..8),
    ) {
        let mut bytes = seeds()[seed].clone();
        for m in &mutations {
            apply(&mut bytes, m);
        }
        if let Ok(Progress::Complete { len, .. }) = parse(&bytes) {
            proptest::prop_assert!(len <= bytes.len() && len <= HEADER + MAX_RECORD);
        }
    }

    #[test]
    fn given_random_bytes_should_never_panic(bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..2048)) {
        let _ = parse(&bytes);
    }
}
