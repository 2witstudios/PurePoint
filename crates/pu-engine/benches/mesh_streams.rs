//! `cargo bench -p pu-engine --bench mesh_streams`: a multiplexed session over
//! real TLS on loopback, at sizes too long for CI (whose load tests, with the
//! whole daemon behind them, are `mesh::device_tests::stream_load`).
//!
//! `PU_BENCH_STREAMS` (300) and `PU_BENCH_MIB` (16, for each) set the size.

use std::sync::Arc;
use std::time::{Duration, Instant};

use pu_transport::budget::{Budget, Limits};
use pu_transport::mux::{ClientConfig, MuxClient, ServerConfig, serve};
use rustls::pki_types::{PrivateKeyDer, ServerName};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

const MIB: usize = 1024 * 1024;

fn setting(name: &str, default: usize) -> usize {
    std::env::var(name).map_or(default, |value| value.parse().expect("a number"))
}

/// TLS on both ends of a loopback connection.
async fn connection() -> (
    tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
    tokio_rustls::client::TlsStream<tokio::net::TcpStream>,
) {
    let made = rcgen::generate_simple_self_signed(vec!["bench.mesh.pu".into()]).unwrap();
    let cert = made.cert.der().clone();
    let key = PrivateKeyDer::try_from(made.signing_key.serialize_der()).unwrap();
    #[allow(deprecated)] // Deprecated for want of post-quantum key exchange.
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone()], key)
        .unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert).unwrap();
    let client = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let accept = async {
        let (tcp, _) = listener.accept().await.unwrap();
        tcp.set_nodelay(true).unwrap();
        tokio_rustls::TlsAcceptor::from(Arc::new(server))
            .accept(tcp)
            .await
            .unwrap()
    };
    let dial = async {
        let tcp = tokio::net::TcpStream::connect(address).await.unwrap();
        tcp.set_nodelay(true).unwrap();
        tokio_rustls::TlsConnector::from(Arc::new(client))
            .connect(ServerName::try_from("bench.mesh.pu").unwrap(), tcp)
            .await
            .unwrap()
    };
    tokio::join!(accept, dial)
}

/// Each channel asks for a number of bytes and gets them; asking for 1 is
/// the echo.
async fn answer(mut channel: pu_transport::mux::MuxStream) {
    let block = vec![7u8; 64 * 1024];
    while let Ok(mut left) = channel.reader.read_u64().await {
        channel.reader.prove();
        while left > 0 {
            let piece = left.min(block.len() as u64) as usize;
            if channel.writer.write_all(&block[..piece]).await.is_err() {
                return;
            }
            left -= piece as u64;
        }
    }
}

async fn download(mux: &MuxClient, bytes: usize) {
    let (mut read, mut write) = mux.open().await.unwrap();
    write.write_u64(bytes as u64).await.unwrap();
    let mut buffer = vec![0; 64 * 1024];
    let mut left = bytes;
    while left > 0 {
        let n = read.read(&mut buffer).await.unwrap();
        assert!(n > 0, "ended early");
        left -= n;
    }
}

fn rate(bytes: usize, took: Duration) -> f64 {
    bytes as f64 / MIB as f64 / took.as_secs_f64()
}

/// Echoes for as long as `work` takes, 5 ms apart: how many, p50 and p99.
async fn echoes(mux: &MuxClient, work: impl Future<Output = ()>) -> (usize, Duration, Duration) {
    let (mut read, mut write) = mux.open().await.unwrap();
    let mut took = Vec::new();
    let echoing = async {
        loop {
            let began = Instant::now();
            write.write_u64(1).await.unwrap();
            read.read_u8().await.unwrap();
            took.push(began.elapsed());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::select! {
        () = work => {}
        () = echoing => {}
    }
    took.sort();
    (
        took.len(),
        took[took.len() / 2],
        took[took.len() * 99 / 100],
    )
}

#[tokio::main]
async fn main() {
    // `cargo test --all-targets` runs this too.
    if !std::env::args().any(|arg| arg == "--bench") {
        return;
    }
    let (streams, each) = (
        setting("PU_BENCH_STREAMS", 300),
        setting("PU_BENCH_MIB", 16),
    );
    let budget = Budget::new(Limits::for_memory(32 << 30));
    let member = budget.member("bench");
    let (server, client) = connection().await;
    let config = ServerConfig::new(member.clone());
    tokio::spawn(async move {
        let (read, write) = tokio::io::split(server);
        let accept = |channel| {
            tokio::spawn(answer(channel));
            Ok(())
        };
        serve(read, write, accept, config).await
    });
    let (read, write) = tokio::io::split(client);
    let mux = MuxClient::handshake(read, write, ClientConfig::default())
        .await
        .unwrap();

    let (count, p50, p99) = echoes(&mux, tokio::time::sleep(Duration::from_secs(2))).await;
    println!("echo, idle session:     p50 {p50:>8.1?}  p99 {p99:>8.1?}  ({count})");

    let one = 1024 * MIB;
    let began = Instant::now();
    download(&mux, one).await;
    println!(
        "one stream of 1 GiB:    {:>6.0} MiB/s",
        rate(one, began.elapsed())
    );

    let began = Instant::now();
    let mut most = 0;
    let work = async {
        let mut all = tokio::task::JoinSet::new();
        for _ in 0..streams {
            let mux = mux.clone();
            all.spawn(async move { download(&mux, each * MIB).await });
        }
        while all.join_next().await.is_some() {
            most = most.max(member.used());
        }
    };
    let (count, p50, p99) = echoes(&mux, work).await;
    println!(
        "{streams} streams of {each} MiB: {:>6.0} MiB/s, {} MiB charged of {}",
        rate(streams * each * MIB, began.elapsed()),
        most / MIB,
        member.limit() / MIB
    );
    println!("echo beside them:       p50 {p50:>8.1?}  p99 {p99:>8.1?}  ({count})");
}
