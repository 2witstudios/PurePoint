//! Signing in to a web server (TOOL-5): the person does it in their own
//! browser, wherever that is, and what comes of it stays on this computer.

use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::Duration;

use async_trait::async_trait;
use pu_core::protocol::own_tools::{fill, key};
use pu_core::protocol::{OwnTool, Response, Runs, Secret, SignIn, SignInState};
use rmcp::transport::auth::{
    AuthClient, AuthError, AuthorizationManager, AuthorizationRequest, AuthorizationSession,
    CredentialRefreshGuard, CredentialStore, StoredCredentials,
};
use tokio::time::Instant;

use super::server::{Failure, http_client};
use super::{INVALID, OwnTools, clean, lock, refused};

/// How long the person has to sign in.
const WITHIN: Duration = Duration::from_secs(15 * 60);
/// For everything a server and its sign-in service answer meanwhile.
const ANSWERS_WITHIN: Duration = Duration::from_secs(60);

/// The code of a sign-in that didn't work.
pub const FAILED: &str = "SIGN_IN_FAILED";

/// The sign-ins that wait for the person, by [`key`] of their entry.
#[derive(Default)]
pub(super) struct Begun(tokio::sync::Mutex<HashMap<String, (AuthorizationSession, Instant)>>);

/// Where the library keeps an entry's sign-in: with its secrets.
struct Keeper {
    tools: Weak<OwnTools>,
    name: String,
}

fn cannot(why: impl std::fmt::Display) -> AuthError {
    AuthError::CredentialStoreError(why.to_string())
}

#[async_trait]
impl CredentialStore for Keeper {
    async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
        let tools = self
            .tools
            .upgrade()
            .ok_or_else(|| cannot("PurePoint is closing"))?;
        tools
            .store(|store| store.sign_in(&self.name).cloned())
            .map_err(|_| cannot("the tools' settings can't be read"))
    }

    async fn save(&self, credentials: StoredCredentials) -> Result<(), AuthError> {
        self.set(Some(credentials))
    }

    async fn clear(&self) -> Result<(), AuthError> {
        self.set(None)
    }

    /// Two chats' copies never use one refresh token at once: many services
    /// take that for a theft.
    async fn acquire_refresh_guard(&self) -> Result<Option<CredentialRefreshGuard>, AuthError> {
        let tools = self
            .tools
            .upgrade()
            .ok_or_else(|| cannot("PurePoint is closing"))?;
        let turn = Arc::clone(lock(&tools.refreshing).entry(key(&self.name)).or_default());
        Ok(Some(CredentialRefreshGuard::new(turn.lock_owned().await)))
    }
}

impl Keeper {
    fn set(&self, credentials: Option<StoredCredentials>) -> Result<(), AuthError> {
        let tools = self
            .tools
            .upgrade()
            .ok_or_else(|| cannot("PurePoint is closing"))?;
        tools
            .store(|store| store.set_sign_in(&self.name, credentials))
            .map_err(|_| cannot("the tools' settings can't be read"))?
            .map_err(cannot)
    }
}

/// How far a kept sign-in goes.
pub(super) fn state(kept: &StoredCredentials) -> SignIn {
    let tokens = kept
        .token_response
        .as_ref()
        .and_then(|it| serde_json::to_value(it).ok());
    let tokens = tokens.unwrap_or_default();
    let ends = || {
        let lasts = tokens["expires_in"].as_u64()?;
        i64::try_from(kept.token_received_at? + lasts).ok()
    };
    SignIn {
        state: match tokens.is_object() {
            true => SignInState::SignedIn,
            false => SignInState::Expired,
        },
        until: match tokens["refresh_token"].is_string() {
            true => None,
            false => ends(),
        },
    }
}

/// Whether the person's browser goes back to their own computer, where only
/// who began this listens.
fn returns_home(address: &str) -> bool {
    let rest = address.strip_prefix("http://").unwrap_or_default();
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    host.rsplit_once(':').is_some_and(|(name, port)| {
        matches!(name, "127.0.0.1" | "localhost" | "[::1]") && port.parse::<u16>().is_ok()
    })
}

/// What a person can do about `error`.
fn say(error: &AuthError) -> String {
    match error {
        AuthError::NoAuthorizationSupport => {
            "the server has no sign-in. If it takes a key, give it as a header".into()
        }
        AuthError::RegistrationFailed(why) => format!(
            "the server's sign-in doesn't take new apps by itself. If it takes a key, give it as a header ({})",
            clean::line(why, 200)
        ),
        error => clean::line(&error.to_string(), 400),
    }
}

impl OwnTools {
    async fn manager(&self, name: &str, url: &str) -> Result<AuthorizationManager, AuthError> {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut manager = AuthorizationManager::new(url).await?;
        manager.set_credential_store(Keeper {
            tools: self.me.clone(),
            name: name.to_owned(),
        });
        Ok(manager)
    }

    /// What signs the messages to `tool`, if the person is signed in to it.
    pub(super) async fn auth(
        &self,
        tool: &OwnTool,
    ) -> Result<Option<AuthClient<reqwest::Client>>, Failure> {
        let Runs::Web { .. } = &tool.runs else {
            return Ok(None);
        };
        let signed_in = self.store(|store| store.sign_in(&tool.name).is_some());
        if !signed_in.unwrap_or_default() {
            return Ok(None);
        }
        let failed = |why: String| Failure::Other(format!("its sign-in can't be checked: {why}"));
        let url = self.address(tool).map_err(failed)?;
        let restored = async {
            let mut manager = self.manager(&tool.name, &url).await?;
            let there = manager.initialize_from_store().await?;
            Ok::<_, AuthError>(there.then_some(manager))
        };
        let restored = tokio::time::timeout(ANSWERS_WITHIN, restored).await;
        let restored = restored.map_err(|_| failed("it took too long".into()))?;
        let Some(manager) = restored.map_err(|error| failed(say(&error)))? else {
            return Ok(None);
        };
        Ok(Some(AuthClient::new(
            http_client().map_err(failed)?,
            manager,
        )))
    }

    fn address(&self, tool: &OwnTool) -> Result<String, String> {
        let Runs::Web { url, .. } = &tool.runs else {
            return Err("it is not a web server".into());
        };
        let secrets = self.store(|store| store.secrets(&tool.name));
        fill(url, &secrets.unwrap_or_default()).map_err(|name| format!("`{name}` has no value"))
    }

    /// Where the person signs in to `name`. Their browser then goes to
    /// `return_to`, on their own computer.
    pub async fn begin_sign_in(&self, name: &str, return_to: &str) -> Response {
        let tool = match self.get(name) {
            Ok(kept) => kept.tool,
            Err(refusal) => return *refusal,
        };
        if !returns_home(return_to) {
            return refused(
                INVALID,
                "a sign-in comes back to http://127.0.0.1 and a port",
            );
        }
        let url = match self.address(&tool) {
            Ok(url) => url,
            Err(why) => return refused(INVALID, why),
        };
        let challenge =
            lock(&self.trouble)
                .get(&key(name))
                .and_then(|trouble| match &trouble.failure {
                    Failure::SignIn(challenge) => challenge.clone(),
                    Failure::Other(_) => None,
                });
        let begin = async {
            let mut manager = self.manager(&tool.name, &url).await?;
            let found = manager
                .resolve_metadata_from_challenge(challenge.as_deref())
                .await?;
            manager.set_metadata(found.metadata);
            let request = AuthorizationRequest::new(return_to)
                .with_client_name("PurePoint")
                .with_initial_scope_selection();
            AuthorizationSession::new(manager, request)
                .await
                .map_err(|(_, error)| error)
        };
        let session = match tokio::time::timeout(ANSWERS_WITHIN, begin).await {
            Ok(Ok(session)) => session,
            Ok(Err(error)) => return refused(FAILED, say(&error)),
            Err(_) => return refused(FAILED, "the server took too long to answer"),
        };
        let url = session.get_authorization_url().to_owned();
        // The person's browser is about to open it.
        if !url.starts_with("https://") && !returns_home(&url) {
            return refused(FAILED, "the server's sign-in page isn't encrypted");
        }
        let mut begun = self.signing_in.0.lock().await;
        begun.retain(|_, (_, at)| at.elapsed() < WITHIN);
        begun.insert(key(name), (session, Instant::now()));
        Response::OwnToolSignInAt { url }
    }

    /// The person signed in: their browser went to `address`.
    pub async fn end_sign_in(&self, name: &str, address: &Secret) -> Response {
        let Some((session, at)) = self.signing_in.0.lock().await.remove(&key(name)) else {
            return refused(FAILED, format!("no sign-in to `{name}` has begun"));
        };
        if at.elapsed() >= WITHIN {
            return refused(FAILED, "that took too long: sign in again");
        }
        let exchange = session.handle_callback_url(address.expose());
        match tokio::time::timeout(ANSWERS_WITHIN, exchange).await {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => return refused(FAILED, say(&error)),
            Err(_) => return refused(FAILED, "the server took too long to answer"),
        }
        self.end(name);
        self.tell();
        self.look_in_background(name);
        self.answer(name)
    }

    pub async fn sign_out(&self, name: &str) -> Response {
        if let Err(refusal) = self.get(name) {
            return *refusal;
        }
        self.signing_in.0.lock().await.remove(&key(name));
        match self.store(|store| store.set_sign_in(name, None)) {
            Err(refusal) => return *refusal,
            Ok(Err(error)) => return super::failed(error),
            Ok(Ok(())) => {}
        }
        self.end(name);
        self.tell();
        self.answer(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_where_a_sign_in_returns_to_should_take_only_the_persons_computer() {
        for good in [
            "http://127.0.0.1:4000/x",
            "http://localhost:1/",
            "http://[::1]:9",
        ] {
            assert!(returns_home(good), "{good}");
        }
        for bad in [
            "http://127.0.0.1/",
            "https://example.com:80/",
            "http://127.0.0.1.example.com:80/",
            "http://localhost:80@example.com/",
            "purepoint://x:1",
        ] {
            assert!(!returns_home(bad), "{bad}");
        }
    }
}
