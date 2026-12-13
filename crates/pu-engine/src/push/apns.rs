//! The direct sender (PUSH-3.4): the daemon pushes straight to Apple with the
//! owner's own APNs key instead of handing each push to the relay.
//!
//! It is off unless `~/.pu/push/sender.yaml` says `sender: direct`:
//!
//! ```yaml
//! sender: direct
//! keyPath: ~/.pu/push/AuthKey_ABC123DEFG.p8   # the .p8 file Apple issued
//! keyId: ABC123DEFG
//! teamId: M96WTV3CKX
//! ticketSecretPath: ~/.pu/push/ticket-secret  # the relay's TICKET_SECRET
//! ```
//!
//! The apps still get their tickets from a relay when they register; only the
//! sending moves. The daemon opens each ticket with the relay's ticket secret
//! (the same `pt1` format as `services/push-relay/lib/ticket.js`), signs an
//! ES256 provider token with the key, and sends the same payload, collapse id
//! and expiry the relay would. Neither the key nor the secret is logged,
//! echoed in an error or kept anywhere but in memory.
use super::transport::{Outcome, Push, SendFuture, Transport};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The sender's settings, in the push directory.
pub(crate) const CONFIG_FILE: &str = "sender.yaml";

const TICKET_PREFIX: &str = "pt1.";
const TICKET_INFO: &[u8] = b"purepoint push ticket v1";
/// Apple rejects provider tokens older than an hour and throttles refreshes
/// more often than every 20 minutes.
const TOKEN_LIFETIME_S: i64 = 50 * 60;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SenderKind {
    #[default]
    Relay,
    Direct,
}

/// `sender.yaml`. Paths, not secrets: the key and the ticket secret stay in
/// their own files.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SenderConfig {
    #[serde(default)]
    pub sender: SenderKind,
    pub key_path: Option<String>,
    pub key_id: Option<String>,
    pub team_id: Option<String>,
    pub ticket_secret_path: Option<String>,
}

/// The transport `sender.yaml` in `dir` asks for: the relay when there is no
/// file or it says `relay`; the direct sender when it says `direct` and its
/// key and secret load. A direct sender that cannot load fails every push
/// with the reason, rather than quietly going through the relay.
pub(crate) fn transport_for(
    dir: Option<&Path>,
    home: Option<&Path>,
    relay: impl FnOnce() -> Arc<dyn Transport>,
) -> Arc<dyn Transport> {
    let Some(dir) = dir else { return relay() };
    let path = dir.join(CONFIG_FILE);
    let config = match std::fs::read_to_string(&path) {
        Ok(text) => match serde_yaml_ng::from_str::<SenderConfig>(&text) {
            Ok(config) => config,
            Err(e) => {
                let reason = format!("{} is not a valid push sender file: {e}", path.display());
                tracing::error!(%reason, "push sender unavailable");
                return Arc::new(Unavailable(reason));
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return relay(),
        Err(e) => {
            let reason = format!("cannot read {}: {}", path.display(), e.kind());
            tracing::error!(%reason, "push sender unavailable");
            return Arc::new(Unavailable(reason));
        }
    };
    match config.sender {
        SenderKind::Relay => relay(),
        SenderKind::Direct => match Direct::load(&config, dir, home) {
            Ok(direct) => {
                tracing::info!(key_id = %direct.key_id, "push sender: direct to APNs");
                Arc::new(direct)
            }
            Err(reason) => {
                tracing::error!(%reason, "push sender unavailable");
                Arc::new(Unavailable(reason))
            }
        },
    }
}

/// A sender that was asked for but could not start.
pub(crate) struct Unavailable(pub String);

impl Transport for Unavailable {
    fn send(&self, _push: Push) -> SendFuture<'_> {
        let reason = self.0.clone();
        Box::pin(async move { Outcome::Failed(Some(reason)) })
    }
}

/// What a ticket binds: one app install's APNs token.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Ticket {
    pub token: String,
    pub topic: String,
    pub environment: String,
}

/// APNs origins for the two environments a ticket can name.
pub(crate) struct Hosts {
    pub production: String,
    pub development: String,
}

impl Default for Hosts {
    fn default() -> Self {
        Self {
            production: "https://api.push.apple.com".into(),
            development: "https://api.sandbox.push.apple.com".into(),
        }
    }
}

pub(crate) struct Direct {
    signer: EcdsaKeyPair,
    key_id: String,
    team_id: String,
    tickets: LessSafeKey,
    hosts: Hosts,
    client: Option<reqwest::Client>,
    /// The provider token in use and when it was issued (seconds).
    token: Mutex<Option<(i64, String)>>,
    rng: SystemRandom,
}

impl Direct {
    /// Load the key and the ticket secret that `config` points at. Relative
    /// paths are taken from the push directory; `~/` from the home directory.
    fn load(config: &SenderConfig, dir: &Path, home: Option<&Path>) -> Result<Self, String> {
        let need = |value: &Option<String>, name: &str| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| format!("sender: direct needs {name} in {CONFIG_FILE}"))
        };
        let key_path = resolve(&need(&config.key_path, "keyPath")?, dir, home)?;
        let secret_path = resolve(
            &need(&config.ticket_secret_path, "ticketSecretPath")?,
            dir,
            home,
        )?;
        let key_id = apple_id(need(&config.key_id, "keyId")?, "keyId")?;
        let team_id = apple_id(need(&config.team_id, "teamId")?, "teamId")?;

        warn_if_shared(&key_path);
        warn_if_shared(&secret_path);
        let pem = std::fs::read_to_string(&key_path).map_err(|e| {
            format!(
                "cannot read the push key at {}: {}",
                key_path.display(),
                e.kind()
            )
        })?;
        let signer = signer_from_pem(&pem).ok_or_else(|| {
            format!(
                "{} is not an APNs .p8 key (PKCS#8, P-256)",
                key_path.display()
            )
        })?;
        let secret = std::fs::read_to_string(&secret_path).map_err(|e| {
            format!(
                "cannot read the ticket secret at {}: {}",
                secret_path.display(),
                e.kind()
            )
        })?;
        let tickets = ticket_key(secret.trim_end_matches(['\r', '\n'])).ok_or_else(|| {
            format!(
                "the ticket secret at {} is shorter than 32 characters",
                secret_path.display()
            )
        })?;
        Ok(Self::new(
            signer,
            key_id,
            team_id,
            tickets,
            Hosts::default(),
        ))
    }

    fn new(
        signer: EcdsaKeyPair,
        key_id: String,
        team_id: String,
        tickets: LessSafeKey,
        hosts: Hosts,
    ) -> Self {
        super::transport::install_crypto_provider();
        // APNs speaks only HTTP/2; with prior knowledge TLS offers just `h2`.
        let client = reqwest::Client::builder()
            .http2_prior_knowledge()
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .inspect_err(|e| tracing::warn!(error = %e, "APNs client unavailable"))
            .ok();
        Self {
            signer,
            key_id,
            team_id,
            tickets,
            hosts,
            client,
            token: Mutex::new(None),
            rng: SystemRandom::new(),
        }
    }

    /// The registration inside a ticket the relay sealed with our secret.
    pub(crate) fn open_ticket(&self, ticket: &str) -> Option<Ticket> {
        open_ticket(&self.tickets, ticket)
    }

    /// An ES256 provider token, reused for 50 minutes.
    fn provider_token(&self, now: i64) -> Option<String> {
        let mut cached = self.token.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((issued, jwt)) = cached.as_ref()
            && now >= *issued
            && now - issued < TOKEN_LIFETIME_S
        {
            return Some(jwt.clone());
        }
        let part = |v: Value| URL_SAFE_NO_PAD.encode(v.to_string());
        let input = format!(
            "{}.{}",
            part(json!({"alg": "ES256", "kid": self.key_id})),
            part(json!({"iss": self.team_id, "iat": now}))
        );
        let signature = self.signer.sign(&self.rng, input.as_bytes()).ok()?;
        let jwt = format!("{input}.{}", URL_SAFE_NO_PAD.encode(signature.as_ref()));
        *cached = Some((now, jwt.clone()));
        Some(jwt)
    }

    fn forget_token(&self) {
        *self.token.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

impl Transport for Direct {
    fn send(&self, push: Push) -> SendFuture<'_> {
        Box::pin(async move {
            let Some(client) = &self.client else {
                return Outcome::Retry(Some("no_http_client".into()));
            };
            // As the relay answers a ticket it cannot open: the app registers again.
            let Some(ticket) = self.open_ticket(&push.ticket) else {
                return Outcome::Gone(Some("bad_ticket".into()));
            };
            let host = match ticket.environment.as_str() {
                "production" => &self.hosts.production,
                _ => &self.hosts.development,
            };
            let now = chrono::Utc::now().timestamp();
            let Some(jwt) = self.provider_token(now) else {
                return Outcome::Failed(Some("provider_token".into()));
            };
            let request = client
                .post(format!("{host}/3/device/{}", ticket.token))
                .bearer_auth(jwt)
                .header("apns-topic", &ticket.topic)
                .header("apns-push-type", "alert")
                .header("apns-priority", "10")
                .header("apns-collapse-id", &push.collapse_id)
                .header("apns-expiration", push.expiration.to_string())
                .json(&push.payload);
            match request.send().await {
                Ok(response) => {
                    let status = response.status().as_u16();
                    let answer = response.json::<Value>().await.unwrap_or(Value::Null);
                    let reason = answer["reason"].as_str().map(str::to_owned);
                    let outcome = classify(status, reason);
                    if status == 403 {
                        self.forget_token();
                    }
                    outcome
                }
                Err(_) => Outcome::Retry(Some("apns_unreachable".into())),
            }
        })
    }
}

/// Apple's answer to one push, as the relay classifies it
/// (`services/push-relay/lib/apns.js`).
pub(crate) fn classify(status: u16, reason: Option<String>) -> Outcome {
    let is = |names: &[&str]| reason.as_deref().is_some_and(|r| names.contains(&r));
    match status {
        200 => Outcome::Sent,
        410 => Outcome::Gone(reason),
        400 if is(&["BadDeviceToken", "DeviceTokenNotForTopic"]) => Outcome::Gone(reason),
        429 | 500..=599 => Outcome::Retry(reason),
        403 if is(&["ExpiredProviderToken", "InvalidProviderToken"]) => Outcome::Retry(reason),
        _ => Outcome::Failed(reason),
    }
}

/// `~/x` from home, a relative path from the push directory.
fn resolve(path: &str, dir: &Path, home: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(rest) = path.strip_prefix("~/") {
        let home = home.ok_or("no home directory to resolve ~/ in the push sender file")?;
        return Ok(home.join(rest));
    }
    let path = Path::new(path);
    Ok(if path.is_absolute() {
        path.to_path_buf()
    } else {
        dir.join(path)
    })
}

/// Apple key and team ids are ten letters and digits.
fn apple_id(value: String, name: &str) -> Result<String, String> {
    if value.len() <= 32 && value.chars().all(|c| c.is_ascii_alphanumeric()) {
        Ok(value)
    } else {
        Err(format!(
            "{name} in {CONFIG_FILE} should be letters and digits"
        ))
    }
}

#[cfg(unix)]
fn warn_if_shared(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = std::fs::metadata(path)
        && meta.permissions().mode() & 0o077 != 0
    {
        tracing::warn!(path = %path.display(), "push secret file is readable by other users; chmod 600 it");
    }
}

#[cfg(not(unix))]
fn warn_if_shared(_path: &Path) {}

/// The signing key from an APNs `.p8` file (PEM around PKCS#8).
fn signer_from_pem(pem: &str) -> Option<EcdsaKeyPair> {
    if !pem.contains("-----BEGIN PRIVATE KEY-----") {
        return None;
    }
    let body: String = pem
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("-----"))
        .collect();
    let der = STANDARD.decode(body).ok()?;
    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der, &SystemRandom::new()).ok()
}

/// The ticket key: HKDF-SHA256 of the relay's secret, as the relay derives it.
fn ticket_key(secret: &str) -> Option<LessSafeKey> {
    if secret.chars().count() < 32 {
        return None;
    }
    let mut key = [0u8; 32];
    hkdf::Hkdf::<sha2::Sha256>::new(Some(&[]), secret.as_bytes())
        .expand(TICKET_INFO, &mut key)
        .ok()?;
    Some(LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &key).ok()?))
}

/// `pt1.<base64url: iv (12) | ciphertext | tag (16)>`, AES-256-GCM with the
/// prefix as associated data, around `{"t": token, "p": topic, "e": environment}`.
fn open_ticket(key: &LessSafeKey, ticket: &str) -> Option<Ticket> {
    if ticket.len() > 1024 {
        return None;
    }
    let raw = URL_SAFE_NO_PAD
        .decode(ticket.strip_prefix(TICKET_PREFIX)?)
        .ok()?;
    if raw.len() < 12 + 16 + 2 {
        return None;
    }
    let (iv, sealed) = raw.split_at(12);
    let nonce = Nonce::try_assume_unique_for_key(iv).ok()?;
    let mut sealed = sealed.to_vec();
    let plain = key
        .open_in_place(nonce, Aad::from(TICKET_PREFIX.as_bytes()), &mut sealed)
        .ok()?;
    let inner: Value = serde_json::from_slice(plain).ok()?;
    let token = inner["t"].as_str()?;
    let topic = inner["p"].as_str()?;
    let environment = inner["e"].as_str()?;
    // The token goes into the request path and the topic into a header.
    let token_ok =
        (32..=200).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_hexdigit());
    let topic_ok = !topic.is_empty()
        && topic.len() <= 255
        && topic
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b));
    let environment_ok = matches!(environment, "production" | "development");
    (token_ok && topic_ok && environment_ok).then(|| Ticket {
        token: token.to_ascii_lowercase(),
        topic: topic.to_owned(),
        environment: environment.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{ECDSA_P256_SHA256_FIXED, KeyPair, UnparsedPublicKey};

    /// Issued by `services/push-relay/lib/ticket.js` with [`SECRET`].
    const TICKET: &str = "pt1.1S7o3FiRyefur15_Zcl4E4rtKbNM0AZe01EMW7LZZRiZp3_sNPKNz5KbcmVRAfrxPi246S4zHXxYYSdd18hhwfIciOq7l_lfdrdqCH5-8bVH1nPgNTJFAfzGSu20nVS1T7y_48ZvD9oLxBfw8pq4-aUWTo_S7ndIo3KnBSrllgUqUZ-d4al905Rk9YH4f-aW8OktUKdxjCvOrPDfbISn1mc-lto3htLvwPo";
    const SECRET: &str = "purepoint-test-ticket-secret-0123456789";
    const TOKEN: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";

    fn pem() -> String {
        let pkcs8 =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
                .unwrap();
        let body = STANDARD.encode(pkcs8.as_ref());
        let lines: Vec<&str> = body
            .as_bytes()
            .chunks(64)
            .map(|c| std::str::from_utf8(c).unwrap())
            .collect();
        format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            lines.join("\n")
        )
    }

    fn direct(pem: &str, hosts: Hosts) -> Direct {
        Direct::new(
            signer_from_pem(pem).unwrap(),
            "ABC123DEFG".into(),
            "M96WTV3CKX".into(),
            ticket_key(SECRET).unwrap(),
            hosts,
        )
    }

    #[test]
    fn given_a_relay_ticket_should_open_it_only_with_the_relays_secret() {
        let key = ticket_key(SECRET).unwrap();
        assert_eq!(
            open_ticket(&key, TICKET),
            Some(Ticket {
                token: TOKEN.into(),
                topic: "com.2witstudios.PurePoint.ipad".into(),
                environment: "development".into(),
            })
        );
        let other = ticket_key("another-secret-that-is-long-enough-000").unwrap();
        assert_eq!(open_ticket(&other, TICKET), None, "wrong secret");
        let mut tampered = TICKET.to_owned();
        tampered.replace_range(10..11, if &TICKET[10..11] == "A" { "B" } else { "A" });
        assert_eq!(open_ticket(&key, &tampered), None, "tampered");
        assert_eq!(open_ticket(&key, "pt1."), None);
        assert_eq!(open_ticket(&key, &TICKET[4..]), None, "no prefix");
        assert!(ticket_key("too short").is_none());
    }

    #[test]
    fn given_a_p8_key_should_sign_a_provider_token_and_reuse_it_for_fifty_minutes() {
        let pem = pem();
        let sender = direct(&pem, Hosts::default());
        let jwt = sender.provider_token(1_000).unwrap();
        let parts: Vec<&str> = jwt.split('.').collect();
        assert_eq!(parts.len(), 3);
        let decode = |p: &str| -> Value {
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(p).unwrap()).unwrap()
        };
        assert_eq!(
            decode(parts[0]),
            json!({"alg": "ES256", "kid": "ABC123DEFG"})
        );
        assert_eq!(decode(parts[1]), json!({"iss": "M96WTV3CKX", "iat": 1_000}));
        let public = signer_from_pem(&pem)
            .unwrap()
            .public_key()
            .as_ref()
            .to_vec();
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, public)
            .verify(
                format!("{}.{}", parts[0], parts[1]).as_bytes(),
                &URL_SAFE_NO_PAD.decode(parts[2]).unwrap(),
            )
            .expect("signature verifies");
        assert_eq!(
            sender.provider_token(1_000 + 49 * 60).unwrap(),
            jwt,
            "reused"
        );
        assert_ne!(
            sender.provider_token(1_000 + 50 * 60).unwrap(),
            jwt,
            "renewed"
        );
        assert!(signer_from_pem("not a key").is_none());
    }

    #[test]
    fn given_apple_answers_should_classify_them_as_the_relay_does() {
        let r = |s: &str| Some(s.to_owned());
        assert_eq!(classify(200, None), Outcome::Sent);
        assert_eq!(
            classify(410, r("Unregistered")),
            Outcome::Gone(r("Unregistered"))
        );
        assert_eq!(classify(400, r("BadDeviceToken")).label(), "gone");
        assert_eq!(classify(400, r("DeviceTokenNotForTopic")).label(), "gone");
        assert_eq!(classify(400, r("PayloadTooLarge")).label(), "failed");
        assert_eq!(classify(429, r("TooManyRequests")).label(), "retry");
        assert_eq!(classify(503, None).label(), "retry");
        assert_eq!(classify(403, r("ExpiredProviderToken")).label(), "retry");
        assert_eq!(classify(403, r("BadCertificate")).label(), "failed");
    }

    struct NoRelay;
    impl Transport for NoRelay {
        fn send(&self, _push: Push) -> SendFuture<'_> {
            Box::pin(async { Outcome::Sent })
        }
    }
    fn relay() -> Arc<dyn Transport> {
        Arc::new(NoRelay)
    }
    async fn outcome(transport: Arc<dyn Transport>) -> Outcome {
        transport
            .send(Push {
                relay: String::new(),
                ticket: TICKET.into(),
                payload: json!({"aps": {}}),
                collapse_id: "c".into(),
                expiration: 0,
            })
            .await
    }

    #[tokio::test]
    async fn given_sender_settings_should_pick_the_transport_and_never_echo_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        assert_eq!(
            outcome(transport_for(None, None, relay)).await,
            Outcome::Sent
        );
        assert_eq!(
            outcome(transport_for(Some(home), Some(home), relay)).await,
            Outcome::Sent,
            "no file: the relay"
        );
        let write = |text: &str| std::fs::write(home.join(CONFIG_FILE), text).unwrap();
        write("sender: relay\n");
        assert_eq!(
            outcome(transport_for(Some(home), Some(home), relay)).await,
            Outcome::Sent
        );

        let reason = |o: Outcome| match o {
            Outcome::Failed(Some(r)) => r,
            other => panic!("expected a failure, got {other:?}"),
        };
        write(
            "sender: direct\nkeyPath: ~/key.p8\nkeyId: ABC123DEFG\nteamId: M96WTV3CKX\nticketSecretPath: secret\n",
        );
        let missing = reason(outcome(transport_for(Some(home), Some(home), relay)).await);
        assert!(missing.contains("key.p8"), "{missing}");

        std::fs::write(
            home.join("key.p8"),
            "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n",
        )
        .unwrap();
        std::fs::write(home.join("secret"), format!("{SECRET}\n")).unwrap();
        let bad_key = reason(outcome(transport_for(Some(home), Some(home), relay)).await);
        assert!(
            bad_key.contains("not an APNs .p8 key") && !bad_key.contains("AAAA"),
            "{bad_key}"
        );

        std::fs::write(home.join("key.p8"), pem()).unwrap();
        std::fs::write(home.join("secret"), "short\n").unwrap();
        let short = reason(outcome(transport_for(Some(home), Some(home), relay)).await);
        assert!(
            short.contains("shorter than 32") && !short.contains("short\n"),
            "{short}"
        );

        write("sender: direct\nkeyPath: key.p8\n");
        let incomplete = reason(outcome(transport_for(Some(home), Some(home), relay)).await);
        assert!(incomplete.contains("ticketSecretPath"), "{incomplete}");
        write("sender: direct\nkey: inline\n");
        let unknown = reason(outcome(transport_for(Some(home), Some(home), relay)).await);
        assert!(
            unknown.contains("unknown field") && !unknown.contains("inline"),
            "{unknown}"
        );
    }

    /// The real client against a loopback HTTP/2 server standing in for APNs.
    #[tokio::test]
    async fn given_a_ticket_should_push_to_apns_with_the_relays_headers_and_read_the_answer() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let answers = Arc::new(Mutex::new(vec![
            (410, r#"{"reason":"Unregistered"}"#),
            (200, ""),
        ]));
        let (tx, mut seen) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            loop {
                let (socket, _) = listener.accept().await.unwrap();
                let (answers, tx) = (answers.clone(), tx.clone());
                tokio::spawn(async move {
                    let mut connection = h2::server::handshake(socket).await.unwrap();
                    while let Some(Ok((request, mut respond))) = connection.accept().await {
                        let (answers, tx) = (answers.clone(), tx.clone());
                        tokio::spawn(async move {
                            let (head, mut body) = request.into_parts();
                            let mut bytes = Vec::new();
                            while let Some(chunk) = body.data().await {
                                let chunk = chunk.unwrap();
                                let _ = body.flow_control().release_capacity(chunk.len());
                                bytes.extend_from_slice(&chunk);
                            }
                            let (status, text) = answers.lock().unwrap().remove(0);
                            let response =
                                http::Response::builder().status(status).body(()).unwrap();
                            let mut stream =
                                respond.send_response(response, text.is_empty()).unwrap();
                            if !text.is_empty() {
                                stream
                                    .send_data(text.as_bytes().to_vec().into(), true)
                                    .unwrap();
                            }
                            tx.send((head, bytes)).unwrap();
                        });
                    }
                });
            }
        });
        let sender = direct(
            &pem(),
            Hosts {
                production: "http://127.0.0.1:1".into(),
                development: origin,
            },
        );
        let push = Push {
            relay: "https://relay.invalid".into(),
            ticket: TICKET.into(),
            payload: json!({"aps": {"alert": "x"}, "pp": {"v": 1}}),
            collapse_id: "pp-ag-1".into(),
            expiration: 42,
        };
        assert_eq!(
            sender.send(push.clone()).await,
            Outcome::Gone(Some("Unregistered".into()))
        );
        assert_eq!(sender.send(push.clone()).await, Outcome::Sent);
        let (head, body) = &seen.recv().await.unwrap();
        assert_eq!(head.method, http::Method::POST);
        assert_eq!(head.version, http::Version::HTTP_2);
        assert_eq!(head.uri.path(), format!("/3/device/{TOKEN}"));
        let header = |name: &str| head.headers[name].to_str().unwrap().to_owned();
        assert_eq!(header("apns-topic"), "com.2witstudios.PurePoint.ipad");
        assert_eq!(header("apns-push-type"), "alert");
        assert_eq!(header("apns-priority"), "10");
        assert_eq!(header("apns-collapse-id"), "pp-ag-1");
        assert_eq!(header("apns-expiration"), "42");
        assert!(header("authorization").starts_with("Bearer "));
        assert_eq!(serde_json::from_slice::<Value>(body).unwrap(), push.payload);

        let forged = Push {
            ticket: "pt1.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".into(),
            ..push
        };
        assert_eq!(
            sender.send(forged).await,
            Outcome::Gone(Some("bad_ticket".into()))
        );
    }
}
