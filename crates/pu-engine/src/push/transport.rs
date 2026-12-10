//! Handing a push to the relay (`POST <relay>/v1/send`).
use serde_json::{Value, json};
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

/// What became of one push.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    Sent,
    /// The device can no longer be reached: drop it until it registers again.
    Gone(Option<String>),
    /// Worth trying again later.
    Retry(Option<String>),
    /// Rejected; trying again would not help.
    Failed(Option<String>),
}

impl Outcome {
    pub fn label(&self) -> &'static str {
        match self {
            Outcome::Sent => "sent",
            Outcome::Gone(_) => "gone",
            Outcome::Retry(_) => "retry",
            Outcome::Failed(_) => "failed",
        }
    }
    pub fn reason(&self) -> Option<String> {
        match self {
            Outcome::Sent => None,
            Outcome::Gone(r) | Outcome::Retry(r) | Outcome::Failed(r) => r.clone(),
        }
    }
}

/// One push, as the relay takes it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Push {
    pub relay: String,
    pub ticket: String,
    pub payload: Value,
    pub collapse_id: String,
    /// Seconds since the epoch after which Apple should drop it.
    pub expiration: i64,
}

pub(crate) type SendFuture<'a> = Pin<Box<dyn Future<Output = Outcome> + Send + 'a>>;

pub(crate) trait Transport: Send + Sync {
    fn send(&self, push: Push) -> SendFuture<'_>;
}

/// reqwest is built without a crypto provider (`rustls-no-provider`); use ring for the
/// whole process. rustls deprecated ring's provider only for lacking post-quantum key
/// exchange; a push carries a sealed ticket or a provider token and an already sealed
/// preview. Installing fails harmlessly when a provider is already in place.
pub(crate) fn install_crypto_provider() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
}

pub(crate) struct Relay {
    client: Option<reqwest::Client>,
}

impl Relay {
    pub fn new() -> Self {
        install_crypto_provider();
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .inspect_err(|e| tracing::warn!(error = %e, "push relay client unavailable"))
            .ok();
        Self { client }
    }
}

impl Transport for Relay {
    fn send(&self, push: Push) -> SendFuture<'_> {
        Box::pin(async move {
            let Some(client) = &self.client else {
                return Outcome::Retry(Some("no_http_client".into()));
            };
            let url = format!("{}/v1/send", push.relay.trim_end_matches('/'));
            let body = json!({
                "ticket": push.ticket,
                "payload": push.payload,
                "priority": 10,
                "collapseId": push.collapse_id,
                "expiration": push.expiration,
            });
            match client.post(url).json(&body).send().await {
                Ok(response) => {
                    let status = response.status().as_u16();
                    let answer = response.json::<Value>().await.unwrap_or(Value::Null);
                    classify(status, &answer)
                }
                Err(_) => Outcome::Retry(Some("relay_unreachable".into())),
            }
        })
    }
}

/// The relay's HTTP status and answer, as an outcome.
pub(crate) fn classify(status: u16, answer: &Value) -> Outcome {
    let text = |key: &str| answer[key].as_str().map(str::to_owned);
    match status {
        200 => {
            let reason = text("reason");
            match answer["result"].as_str() {
                Some("sent") => Outcome::Sent,
                Some("gone") => Outcome::Gone(reason),
                Some("retry") => Outcome::Retry(reason),
                _ => Outcome::Failed(reason),
            }
        }
        // The relay no longer accepts this ticket (its secret rotated): the
        // app re-registers on its next launch.
        401 => Outcome::Gone(text("error")),
        429 | 500..=599 => Outcome::Retry(text("error")),
        _ => Outcome::Failed(text("error")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_relay_answers_should_map_them_to_outcomes() {
        assert_eq!(
            classify(200, &json!({"result":"sent","status":200})),
            Outcome::Sent
        );
        assert_eq!(
            classify(
                200,
                &json!({"result":"gone","status":410,"reason":"Unregistered"})
            ),
            Outcome::Gone(Some("Unregistered".into()))
        );
        assert_eq!(
            classify(200, &json!({"result":"retry"})),
            Outcome::Retry(None)
        );
        assert_eq!(
            classify(200, &json!({"result":"failed","reason":"PayloadTooLarge"})).label(),
            "failed"
        );
        assert_eq!(
            classify(401, &json!({"error":"bad_ticket"})),
            Outcome::Gone(Some("bad_ticket".into()))
        );
        assert_eq!(
            classify(503, &json!({"error":"not_configured"})).label(),
            "retry"
        );
        assert_eq!(classify(400, &Value::Null).label(), "failed");
    }

    /// The real client against a loopback relay: the request reaches
    /// `/v1/send` with the ticket and payload, and the answer is read.
    #[tokio::test]
    async fn given_a_relay_should_post_the_push_and_read_its_answer() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = socket.read(&mut buf).await.unwrap();
                request.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&request);
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let length = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if body.len() >= length {
                        break;
                    }
                }
            }
            let answer = r#"{"result":"gone","status":410,"reason":"Unregistered"}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                answer.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
            String::from_utf8(request).unwrap()
        });
        let outcome = Relay::new()
            .send(Push {
                relay: format!("http://{address}/"),
                ticket: "pt1.t".into(),
                payload: json!({"aps": {"alert": "x"}}),
                collapse_id: "pp-ag-1".into(),
                expiration: 42,
            })
            .await;
        assert_eq!(outcome, Outcome::Gone(Some("Unregistered".into())));
        let request = server.await.unwrap();
        assert!(request.starts_with("POST /v1/send HTTP/1.1"), "{request}");
        let body: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(
            body,
            json!({"ticket":"pt1.t","payload":{"aps":{"alert":"x"}},"priority":10,"collapseId":"pp-ag-1","expiration":42})
        );
    }
}
