//! The trial's alone: a phone of the mesh, speaking what the iPhone app 1.1 speaks (`pu-enroll/1`
//! to join, `pu-device/3` and its mux after that, one daemon connection a channel). It has no
//! screen: what it asks for stands on its input, one line each, and the answers on its output.
//!
//!   phone enroll FILE ADDRESS NAME   the invite stands on its input; it joins and keeps who it is in FILE
//!   phone serve FILE ADDRESS COMPUTER   {"request": …, "until": "a word"}: the answer, or of a stream the line with that word
use std::sync::Arc;
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use pu_core::mesh::invite::{Invite, root_sha256};
use pu_core::mesh::join::MeshJoinRequest;
use pu_core::mesh::root::{MemberKind, from_pem, mesh_id_of_root, verify_member};
use pu_transport::mux::{ClientConfig, MuxClient};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair as _};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

type Tls = tokio_rustls::client::TlsStream<tokio::net::TcpStream>;
type Failure = Box<dyn std::error::Error + Send + Sync>;

fn now() -> i64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.unwrap().as_secs() as i64
}

/// The computer has to be this one of this mesh, by the root that the invite pins or the phone kept.
#[derive(Debug)]
struct Pinned {
    mesh_id: String,
    computer: String,
    root: Option<Vec<u8>>,
    root_sha256: String,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        others: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let bad = |why: &str| rustls::Error::General(why.into());
        let sent = others.iter().find(|it| root_sha256(it) == self.root_sha256);
        let root = self.root.as_deref().or(sent.map(|it| it.as_ref()));
        let root = root.ok_or_else(|| bad("no root with the invite's sum"))?;
        let member = verify_member(root, end_entity, &self.mesh_id, now())
            .map_err(|error| bad(&error.to_string()))?;
        if member.member_id != self.computer {
            return Err(bad("another computer"));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.3 only".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        rustls::crypto::verify_tls13_signature(message, cert, dss, algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        let algorithms = &self.provider.signature_verification_algorithms;
        algorithms.supported_schemes()
    }
}

/// `me`: the phone's certificate and key, once it has them.
#[allow(deprecated)] // ring has no post-quantum hybrid; the mesh uses ring
async fn dial(
    address: &str,
    alpn: &[u8],
    mut pinned: Pinned,
    me: Option<(Vec<u8>, Vec<u8>)>,
) -> Result<Tls, Failure> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    pinned.provider = provider.clone();
    let name = ServerName::try_from(format!("{}.mesh.pu", pinned.computer))?;
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(pinned));
    let mut config = match me {
        Some((cert, key)) => config.with_client_auth_cert(
            vec![CertificateDer::from(cert)],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key)),
        )?,
        None => config.with_no_client_auth(),
    };
    config.alpn_protocols = vec![alpn.to_vec()];
    let tcp = tokio::net::TcpStream::connect(address).await?;
    let tls = tokio_rustls::TlsConnector::from(Arc::new(config));
    Ok(tls.connect(name, tcp).await?)
}

fn pinned(mesh_id: &str, computer: &str, root: Option<Vec<u8>>, root_sha256: &str) -> Pinned {
    Pinned {
        mesh_id: mesh_id.into(),
        computer: computer.into(),
        root,
        root_sha256: root_sha256.into(),
        provider: Arc::new(rustls::crypto::ring::default_provider()),
    }
}

async fn enroll(file: &str, address: &str, name: &str) -> Result<(), Failure> {
    let mut text = String::new();
    BufReader::new(tokio::io::stdin())
        .read_line(&mut text)
        .await?;
    let invite = Invite::parse(text.trim(), now()).map_err(|error| format!("{error:?}"))?;
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
        .map_err(|_| "no key")?;
    let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng)
        .map_err(|_| "no key")?;
    let spki = pu_core::identity::p256_spki(key.public_key().as_ref())
        .map_err(|error| error.to_string())?;
    let request = MeshJoinRequest::new(MemberKind::Device, name, &spki, now())
        .map_err(|error| format!("{error:?}"))?
        .sign(|bytes| {
            let signed = key.sign(&SystemRandom::new(), bytes);
            signed.map(|it| it.as_ref().to_vec()).map_err(|_| "sign")
        })
        .map_err(|error| format!("{error:?}"))?;
    let to = pinned(&invite.mesh_id, &invite.computer, None, &invite.root_sha256);
    let (read, mut write) = tokio::io::split(dial(address, b"pu-enroll/1", to, None).await?);
    let asks = json!({"type": "enroll", "request": request, "token": invite.token});
    write.write_all(format!("{asks}\n").as_bytes()).await?;
    write.flush().await?;
    let mut lines = BufReader::new(read).lines();
    while let Some(line) = lines.next_line().await? {
        let said: Value = serde_json::from_str(&line)?;
        if said["type"] == "join_approved" {
            let pem = |of: &str| from_pem("CERTIFICATE", said[of].as_str().unwrap_or_default());
            let cert = pem("member_cert_pem").map_err(|error| format!("{error:?}"))?;
            let root = pem("root_cert_pem").map_err(|error| format!("{error:?}"))?;
            write.write_all(b"{\"type\":\"join_received\"}\n").await?;
            write.flush().await?;
            let kept = json!({"cert": B64.encode(cert), "key": B64.encode(pkcs8.as_ref()), "root": B64.encode(root)});
            std::fs::write(file, kept.to_string())?;
            println!("{}", json!({"type": "join_approved"}));
            return Ok(());
        }
        println!("{said}");
        if said["type"] != "join_pending" {
            return Err("not let in".into());
        }
    }
    Err("the computer hung up".into())
}

async fn answer(mux: &MuxClient, asks: &Value) -> Result<Value, Failure> {
    let (read, mut write) = mux.open().await?;
    write
        .write_all(format!("{}\n", asks["request"]).as_bytes())
        .await?;
    write.flush().await?;
    let mut lines = BufReader::new(read).lines();
    while let Some(line) = lines.next_line().await? {
        let said: Value = serde_json::from_str(&line)?;
        let until = asks["until"].as_str();
        if said["type"] == "error" || until.is_none_or(|word| line.contains(word)) {
            return Ok(said);
        }
    }
    Err("the channel ended before the answer".into())
}

async fn serve(file: &str, address: &str, computer: &str) -> Result<(), Failure> {
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(file)?)?;
    let of = |name: &str| B64.decode(kept[name].as_str().unwrap_or_default());
    let root = of("root")?;
    let mesh_id = mesh_id_of_root(&root).map_err(|error| format!("{error:?}"))?;
    let to = pinned(&mesh_id, computer, Some(root), "");
    let tls = dial(address, b"pu-device/3", to, Some((of("cert")?, of("key")?))).await?;
    let (read, write) = tokio::io::split(tls);
    let mux = MuxClient::handshake(read, write, ClientConfig::default()).await?;
    let hello = json!({"request": {"type": "device_hello", "protocol_version": pu_core::protocol::PROTOCOL_VERSION}});
    println!("{}", answer(&mux, &hello).await?);
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = lines.next_line().await? {
        let said = tokio::time::timeout(
            Duration::from_secs(40),
            answer(&mux, &serde_json::from_str(&line)?),
        );
        let said = match said.await {
            Ok(Ok(said)) => said,
            Ok(Err(error)) => json!({"type": "trial_failed", "why": error.to_string()}),
            Err(_) => json!({"type": "trial_failed", "why": "no answer in 40 s"}),
        };
        println!("{said}");
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Failure> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["enroll", file, address, name] => enroll(file, address, name).await,
        ["serve", file, address, computer] => serve(file, address, computer).await,
        _ => Err("enroll FILE ADDRESS NAME | serve FILE ADDRESS COMPUTER".into()),
    }
}
