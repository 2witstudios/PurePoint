//! Signing in to a web server (TOOL-5): the person does it in their own
//! browser, wherever that is, and what comes of it stays on this computer.

use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::Duration;

use async_trait::async_trait;
use pu_core::protocol::own_tools::{Secrets, fill, key};
use pu_core::protocol::{OwnTool, Response, Runs, Secret, SignIn, SignInState};
use rmcp::transport::auth::{
    AuthClient, AuthError, AuthorizationManager, AuthorizationRequest, AuthorizationSession,
    CredentialRefreshGuard, CredentialStore, StoredCredentials,
};
use tokio::time::Instant;

use super::server::{Failure, http_client};
use super::store::{self, Blank, SignedIn};
use super::{INVALID, OwnTools, lock, refused};

/// How long the person has to sign in.
const WITHIN: Duration = Duration::from_secs(15 * 60);
/// For everything a server and its sign-in service answer meanwhile.
const ANSWERS_WITHIN: Duration = Duration::from_secs(60);

/// The code of a sign-in that didn't work.
pub const FAILED: &str = "SIGN_IN_FAILED";

/// The sign-ins that wait for the person, by [`key`] of their entry and the
/// `state` in their address: they may begin one on each of two computers.
#[derive(Default)]
pub(super) struct Begun(
    tokio::sync::Mutex<HashMap<(String, String), (AuthorizationSession, Instant)>>,
);

/// Where the library keeps one sign-in of an entry: with its secrets, for as
/// long as the entry is at the address that it is for.
struct Keeper {
    tools: Weak<OwnTools>,
    name: String,
    /// See [`SignedIn`].
    id: String,
    place: String,
    /// The person signs in now. Otherwise this only renews what is there.
    is_new: bool,
}

fn cannot(why: impl std::fmt::Display) -> AuthError {
    AuthError::CredentialStoreError(why.to_string())
}

#[async_trait]
impl CredentialStore for Keeper {
    async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
        self.with(|store| {
            let kept = store.sign_in(&self.name).filter(|it| self.is_mine(it));
            Ok(kept.map(|it| it.credentials.clone()))
        })
    }

    async fn save(&self, credentials: StoredCredentials) -> Result<(), AuthError> {
        self.with(|store| {
            let still = match self.is_new {
                true => store.place(&self.name).as_ref() == Some(&self.place),
                false => store.sign_in(&self.name).is_some_and(|it| self.is_mine(it)),
            };
            if !still {
                return Err(cannot("the tool was changed meanwhile: sign in again"));
            }
            let now = SignedIn {
                id: self.id.clone(),
                place: self.place.clone(),
                credentials,
            };
            store.set_sign_in(&self.name, Some(now)).map_err(cannot)
        })
    }

    async fn clear(&self) -> Result<(), AuthError> {
        self.with(|store| {
            if !store.sign_in(&self.name).is_some_and(|it| self.is_mine(it)) {
                return Ok(());
            }
            store.set_sign_in(&self.name, None).map_err(cannot)
        })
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
    fn is_mine(&self, kept: &SignedIn) -> bool {
        kept.id == self.id && kept.place == self.place
    }

    fn with<T>(
        &self,
        work: impl FnOnce(&mut store::Store) -> Result<T, AuthError>,
    ) -> Result<T, AuthError> {
        let tools = self
            .tools
            .upgrade()
            .ok_or_else(|| cannot("PurePoint is closing"))?;
        tools
            .store(work)
            .map_err(|_| cannot("the tools' settings can't be read"))?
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

/// The `state` of an address, which says to which sign-in it belongs.
fn state_in(address: &str) -> Option<String> {
    let address = reqwest::Url::parse(address).ok()?;
    let mut parts = address.query_pairs();
    parts.find_map(|(name, value)| (name == "state").then(|| value.into_owned()))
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

/// What a person can do about `error`, without `secrets`: those of an address
/// can be in it.
fn say(error: &AuthError, secrets: &Secrets) -> String {
    // They are out before it is cut, so no part of one stays.
    let blank = Blank::of(secrets);
    match error {
        AuthError::NoAuthorizationSupport => {
            "the server has no sign-in. If it takes a key, give it as a header".into()
        }
        AuthError::RegistrationFailed(why) => format!(
            "the server's sign-in doesn't take new apps by itself. If it takes a key, give it as a header ({})",
            blank.line(why, 200)
        ),
        error => blank.line(&error.to_string(), 400),
    }
}

impl OwnTools {
    /// Speaks to the sign-in service of `url` for `keeper`'s entry.
    async fn manager(&self, url: &str, keeper: Keeper) -> Result<AuthorizationManager, AuthError> {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut manager = AuthorizationManager::new(url).await?;
        manager.set_credential_store(keeper);
        Ok(manager)
    }

    /// What signs the messages to `tool`, at the address it has with
    /// `secrets`, if the person is signed in there.
    pub(super) async fn auth(
        &self,
        tool: &OwnTool,
        secrets: &Secrets,
    ) -> Result<Option<AuthClient<reqwest::Client>>, Failure> {
        let kept = self.store(|store| store.sign_in(&tool.name).cloned());
        let place = store::place(tool, secrets);
        let (Ok(Some(kept)), Some(place)) = (kept, place) else {
            return Ok(None);
        };
        if kept.place != place {
            return Ok(None);
        }
        let failed = |why: String| Failure::Other(format!("its sign-in can't be checked: {why}"));
        let url = address(tool, secrets).map_err(failed)?;
        let restored = async {
            let keeper = Keeper {
                tools: self.me.clone(),
                name: tool.name.clone(),
                id: kept.id,
                place,
                is_new: false,
            };
            let mut manager = self.manager(&url, keeper).await?;
            let there = manager.initialize_from_store().await?;
            Ok::<_, AuthError>(there.then_some(manager))
        };
        let restored = tokio::time::timeout(ANSWERS_WITHIN, restored).await;
        let restored = restored.map_err(|_| failed("it took too long".into()))?;
        let Some(manager) = restored.map_err(|error| failed(say(&error, secrets)))? else {
            return Ok(None);
        };
        Ok(Some(AuthClient::new(
            http_client().map_err(failed)?,
            manager,
        )))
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
        let secrets = self.store(|store| store.secrets_for(&tool));
        // Those that are fetched are never part of an address.
        let (secrets, _) = secrets.ok().flatten().unwrap_or_default();
        let url = match address(&tool, &secrets) {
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
            let keeper = Keeper {
                tools: self.me.clone(),
                name: tool.name.clone(),
                id: crate::engine_state::new_id("si"),
                place: store::place(&tool, &secrets).unwrap_or_default(),
                is_new: true,
            };
            let mut manager = self.manager(&url, keeper).await?;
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
            Ok(Err(error)) => return refused(FAILED, say(&error, &secrets)),
            Err(_) => return refused(FAILED, "the server took too long to answer"),
        };
        let url = session.get_authorization_url().to_owned();
        // The person's browser is about to open it.
        if !url.starts_with("https://") && !returns_home(&url) {
            return refused(FAILED, "the server's sign-in page isn't encrypted");
        }
        let Some(state) = state_in(&url) else {
            return refused(FAILED, "the server's sign-in page has no address");
        };
        let mut begun = self.signing_in.0.lock().await;
        begun.retain(|_, (_, at)| at.elapsed() < WITHIN);
        begun.insert((key(name), state), (session, Instant::now()));
        Response::OwnToolSignInAt { url }
    }

    /// The person signed in: their browser went to `address`.
    pub async fn end_sign_in(&self, name: &str, address: &Secret) -> Response {
        let state = state_in(address.expose()).unwrap_or_default();
        let begun = self.signing_in.0.lock().await.remove(&(key(name), state));
        let Some((session, at)) = begun else {
            return refused(FAILED, format!("no such sign-in to `{name}` has begun"));
        };
        let secrets = self.store(|store| store.secrets(name)).unwrap_or_default();
        if at.elapsed() >= WITHIN {
            return refused(FAILED, "that took too long: sign in again");
        }
        let exchange = session.handle_callback_url(address.expose());
        match tokio::time::timeout(ANSWERS_WITHIN, exchange).await {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => return refused(FAILED, say(&error, &secrets)),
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
        let mut begun = self.signing_in.0.lock().await;
        begun.retain(|(of, _), _| *of != key(name));
        drop(begun);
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

fn address(tool: &OwnTool, secrets: &Secrets) -> Result<String, String> {
    let Runs::Web { url, .. } = &tool.runs else {
        return Err("it is not a web server".into());
    };
    fill(url, secrets).map_err(|name| format!("`{name}` has no value"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_saved_value_where_an_error_is_cut_should_leave_no_part_of_it() {
        let secrets = Secrets::from([("KEY".to_owned(), Secret::new("sesame-open"))]);
        for (error, most) in [
            (
                AuthError::RegistrationFailed as fn(String) -> AuthError,
                200,
            ),
            (AuthError::InternalError, 400),
        ] {
            for before in most - 40..most {
                let told = say(
                    &error(format!("{}sesame-open", "x".repeat(before))),
                    &secrets,
                );
                assert!(!told.contains("sesame"), "{told}");
            }
        }
    }

    /// What renews a sign-in may end after the person signed out.
    #[tokio::test]
    async fn given_a_sign_in_that_is_gone_should_not_bring_it_back() {
        let tools = OwnTools::new(None, Arc::default(), Arc::default(), "/".into());
        let runs = Runs::Web {
            url: "https://x.com/mcp".into(),
            headers: Default::default(),
        };
        let tool = OwnTool::new("fake", runs);
        tools.save(tool.clone(), Secrets::new(), None, None, true);
        let keeper = |id: &str, is_new| Keeper {
            tools: Arc::downgrade(&tools),
            name: "fake".into(),
            id: id.into(),
            place: store::place(&tool, &Secrets::new()).unwrap(),
            is_new,
        };
        let credentials = || {
            let it = serde_json::json!({"client_id": "c", "token_response": null});
            serde_json::from_value::<StoredCredentials>(it).unwrap()
        };
        keeper("one", true).save(credentials()).await.unwrap();
        keeper("one", false).save(credentials()).await.unwrap();
        tools.sign_out("fake").await;
        assert!(keeper("one", false).save(credentials()).await.is_err());
        keeper("two", true).save(credentials()).await.unwrap();
        assert!(keeper("one", false).load().await.unwrap().is_none());
        keeper("one", false).clear().await.unwrap();
        assert!(keeper("two", false).load().await.unwrap().is_some());
    }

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
