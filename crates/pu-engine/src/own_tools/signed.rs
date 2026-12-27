//! Requests to a server where the person is signed in.
//!
//! The library's own client renews a sign-in inside the request that needs
//! it. When that request is cancelled, so is the renewal, and what the server
//! has just given is lost, though it takes nothing else from then on. Here it
//! is a task of its own, which ends only with an answer.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::stream::BoxStream;
use http::{HeaderName, HeaderValue};
use rmcp::model::ClientJsonRpcMessage;
use rmcp::transport::auth::{AuthError, AuthorizationManager};
use rmcp::transport::streamable_http_client::{
    SseError, StreamableHttpClient, StreamableHttpError, StreamableHttpPostResponse,
    StreamableHttpResponseLimits,
};
use sse_stream::Sse;
use tokio_util::task::TaskTracker;

/// For all that a renewal asks the server's sign-in service.
const RENEWS_WITHIN: Duration = Duration::from_secs(60);

type Headers = HashMap<HeaderName, HeaderValue>;
type Failed = StreamableHttpError<reqwest::Error>;

#[derive(Clone)]
pub(super) struct SignedClient {
    http: reqwest::Client,
    manager: Arc<tokio::sync::Mutex<AuthorizationManager>>,
    tracker: TaskTracker,
}

impl SignedClient {
    pub fn new(http: reqwest::Client, manager: AuthorizationManager, tracker: TaskTracker) -> Self {
        Self {
            http,
            manager: Arc::new(tokio::sync::Mutex::new(manager)),
            tracker,
        }
    }

    /// What signs a request now, renewed if it is about to end or the server
    /// `refused` it. `None` when the person has to sign in.
    async fn token(&self, refused: Option<String>) -> Result<Option<String>, AuthError> {
        let manager = Arc::clone(&self.manager);
        let renew = async move {
            let manager = manager.lock().await;
            let token = manager.get_access_token().await?;
            // Another request may have renewed it by now.
            if refused.is_none_or(|refused| refused != token) {
                return Ok(token);
            }
            manager.refresh_token().await?;
            manager.get_access_token().await
        };
        let renew = tokio::time::timeout(RENEWS_WITHIN, renew);
        let failed = |why: &str| AuthError::InternalError(why.into());
        let renewed = self.tracker.spawn(renew).await;
        let renewed = renewed.map_err(|_| failed("the sign-in couldn't be renewed"))?;
        match renewed.unwrap_or_else(|_| Err(failed("renewing the sign-in took too long"))) {
            Ok(token) => Ok(Some(token)),
            Err(AuthError::AuthorizationRequired | AuthError::TokenRefreshRejected(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Make `call`, and once more with another token if the server takes the
    /// first no longer.
    async fn signed<T, F>(&self, call: impl Fn(Option<String>) -> F) -> Result<T, Failed>
    where
        F: Future<Output = Result<T, Failed>>,
    {
        let token = self.token(None).await?;
        match call(token.clone()).await {
            Err(StreamableHttpError::AuthRequired(challenge)) if token.is_some() => {
                match self.token(token.clone()).await? {
                    Some(renewed) if Some(&renewed) != token.as_ref() => call(Some(renewed)).await,
                    _ => Err(StreamableHttpError::AuthRequired(challenge)),
                }
            }
            answer => answer,
        }
    }
}

/// The library passes no token: the configuration has none.
impl StreamableHttpClient for SignedClient {
    type Error = reqwest::Error;

    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        _: Option<String>,
        headers: Headers,
    ) -> Result<StreamableHttpPostResponse, Failed> {
        self.signed(|token| {
            let (uri, message, session, headers) = (
                uri.clone(),
                message.clone(),
                session.clone(),
                headers.clone(),
            );
            async move {
                self.http
                    .post_message(uri, message, session, token, headers)
                    .await
            }
        })
        .await
    }

    async fn post_message_with_response_limits(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        _: Option<String>,
        headers: Headers,
        limits: StreamableHttpResponseLimits,
    ) -> Result<StreamableHttpPostResponse, Failed> {
        self.signed(|token| {
            let (uri, message, session, headers) = (
                uri.clone(),
                message.clone(),
                session.clone(),
                headers.clone(),
            );
            async move {
                self.http
                    .post_message_with_response_limits(
                        uri, message, session, token, headers, limits,
                    )
                    .await
            }
        })
        .await
    }

    async fn delete_session(
        &self,
        uri: Arc<str>,
        session: Arc<str>,
        _: Option<String>,
        headers: Headers,
    ) -> Result<(), Failed> {
        self.signed(|token| {
            let (uri, session, headers) = (uri.clone(), session.clone(), headers.clone());
            async move { self.http.delete_session(uri, session, token, headers).await }
        })
        .await
    }

    async fn get_stream(
        &self,
        uri: Arc<str>,
        session: Option<Arc<str>>,
        last_event: Option<String>,
        _: Option<String>,
        headers: Headers,
    ) -> Result<BoxStream<'static, Result<Sse, SseError>>, Failed> {
        self.signed(|token| {
            let (uri, session, last_event, headers) = (
                uri.clone(),
                session.clone(),
                last_event.clone(),
                headers.clone(),
            );
            async move {
                self.http
                    .get_stream(uri, session, last_event, token, headers)
                    .await
            }
        })
        .await
    }

    async fn get_stream_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        session: Option<Arc<str>>,
        last_event: Option<String>,
        _: Option<String>,
        headers: Headers,
        most: usize,
    ) -> Result<BoxStream<'static, Result<Sse, SseError>>, Failed> {
        self.signed(|token| {
            let (uri, session, last_event, headers) = (
                uri.clone(),
                session.clone(),
                last_event.clone(),
                headers.clone(),
            );
            async move {
                self.http
                    .get_stream_with_max_sse_event_size(
                        uri, session, last_event, token, headers, most,
                    )
                    .await
            }
        })
        .await
    }
}
