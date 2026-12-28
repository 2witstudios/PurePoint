//! Signing in to a web server (TOOL-5): the person does it in their own
//! browser, wherever that is, and what comes of it stays on this computer.

use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::Duration;

use async_trait::async_trait;
use pu_core::protocol::own_tools::{Secrets, fill, key};
use pu_core::protocol::{OwnTool, Response, Runs, Secret, SignIn, SignInState};
use rmcp::transport::auth::{
    AuthError, AuthorizationManager, AuthorizationRequest, AuthorizationSession,
    CredentialRefreshGuard, CredentialStore, StoredCredentials,
};
use tokio::time::Instant;

use super::keys::{HeldSignIn, Shut, What, new_id, packed_sign_in, purpose_of_sign_in};
use super::server::{Failure, http_client};
use super::signed::SignedClient;
use super::store::{self, Blank, Kept, SignedIn};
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

/// A sign-in that was renewed, and that the store didn't take yet. The one
/// there is good for nothing any more, so this is all there is.
pub(super) type Unsaved = Arc<SignedIn>;

/// Where the library keeps one sign-in of an entry: with its secrets, for as
/// long as the entry is at the address that it is for.
#[derive(Clone)]
struct Keeper {
    tools: Weak<OwnTools>,
    name: String,
    /// See [`HeldSignIn`].
    id: String,
    place: String,
    /// What the entry was as this began.
    was: Kept,
    /// The person signs in now. Otherwise this only renews what is there.
    is_new: bool,
}

fn cannot(why: impl std::fmt::Display) -> AuthError {
    AuthError::CredentialStoreError(why.to_string())
}

#[async_trait]
impl CredentialStore for Keeper {
    async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
        let tools = self.tools()?;
        let read = tools.signed_in(&self.name, Some(&self.id), Some(&self.place));
        let read = read.await.map_err(|why| cannot(why.says(&What::SignIn)))?;
        Ok(read.map(|it| it.credentials))
    }

    async fn save(&self, credentials: StoredCredentials) -> Result<(), AuthError> {
        let tools = self.tools()?;
        let it = SignedIn {
            id: self.id.clone(),
            place: self.place.clone(),
            credentials,
        };
        if !self.is_new {
            // The server takes only this from now on. So it is kept in memory
            // until it is saved.
            lock(&tools.unsaved).insert(self.id.clone(), Arc::new(it.clone()));
        }
        // In a task of its own: whoever asked may give up.
        let (me, saving) = (self.clone(), Arc::clone(&tools));
        let saved = tools
            .tasks
            .tracker
            .spawn(async move { me.saves(&saving, it).await });
        saved.await.unwrap_or_else(|_| Err(cannot("it failed")))
    }

    async fn clear(&self) -> Result<(), AuthError> {
        let tools = self.tools()?;
        let _turn = tools.changing.lock().await;
        let held = tools.store(|store| store.held(&self.name).sign_in);
        let held = held.map_err(|_| unkept())?;
        if held.is_none_or(|it| it.id != self.id) {
            return Ok(());
        }
        lock(&tools.unsaved).remove(&self.id);
        let set = |store: &mut store::Store| store.set_sign_in(&self.name, None);
        tools.store(set).map_err(|_| unkept())?.map_err(cannot)?;
        tools.sweep().await;
        Ok(())
    }

    /// Two chats' copies never use one refresh token at once: many services
    /// take that for a theft.
    async fn acquire_refresh_guard(&self) -> Result<Option<CredentialRefreshGuard>, AuthError> {
        let tools = self.tools()?;
        let turn = Arc::clone(lock(&tools.refreshing).entry(self.id.clone()).or_default());
        Ok(Some(CredentialRefreshGuard::new(turn.lock_owned().await)))
    }
}

impl Keeper {
    fn tools(&self) -> Result<Arc<OwnTools>, AuthError> {
        let tools = self.tools.upgrade();
        tools.ok_or_else(|| cannot("PurePoint is closing"))
    }

    async fn saves(&self, tools: &OwnTools, it: SignedIn) -> Result<(), AuthError> {
        if !self.is_new {
            return match tools.save_renewed(&self.id).await {
                Ok(true) => Ok(()),
                Ok(false) => Err(cannot(CHANGED)),
                Err(why) => {
                    let why = why.says(&What::SignIn);
                    tracing::warn!(tool = self.name, why, "a renewed sign-in isn't saved yet");
                    tools.unsettled.notify_one();
                    Ok(())
                }
            };
        }
        let _turn = tools.changing.lock().await;
        let kept = tools.get(&self.name).ok();
        if !kept.is_some_and(|kept| self.is_as_it_was(tools, &kept)) {
            return Err(cannot(CHANGED));
        }
        let kept = tools.keep_sign_in(&self.name, &it).await;
        kept.map_err(|why| cannot(why.says(&What::SignIn)))
    }

    /// Whether `kept` is still at the address that the person signed in to:
    /// that, and the values in it, are what they were.
    fn is_as_it_was(&self, tools: &OwnTools, kept: &Kept) -> bool {
        let vault = tools.keys.vault().name();
        let ids = |kept: &Kept| {
            let held = kept.keys.get(vault).cloned().unwrap_or_default();
            let mut ids = held.values;
            ids.retain(|name, _| kept.tool.is_in_address(name));
            ids
        };
        store::is_same_place(&self.was.tool, &kept.tool) && ids(&self.was) == ids(kept)
    }
}

const CHANGED: &str = "the tool was changed meanwhile: sign in again";

fn unkept() -> AuthError {
    cannot("the tools' settings can't be kept")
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
    /// The sign-in of `name`, if there is one: with this `id`, and for this
    /// `place`, where they are given.
    pub(super) async fn signed_in(
        &self,
        name: &str,
        id: Option<&str>,
        place: Option<&str>,
    ) -> Result<Option<SignedIn>, Shut> {
        let held = || {
            let held = self.store(|store| store.held(name).sign_in);
            let held = held.ok().flatten();
            held.filter(|it| id.is_none_or(|id| it.id == id))
        };
        let is_it = |it: &SignedIn| place.is_none_or(|place| it.place == place);
        loop {
            let Some(before) = held() else {
                return Ok(None);
            };
            let renewed = lock(&self.unsaved)
                .get(&before.id)
                .map(|renewed| SignedIn::clone(renewed));
            if let Some(it) = renewed {
                return Ok(Some(it).filter(is_it));
            }
            let read = self.keys.read(before.kept_as.clone()).await;
            // Another may have taken its place, and it is deleted then.
            if held().is_none_or(|now| now.kept_as != before.kept_as) {
                continue;
            }
            // One that somebody wrote over is none.
            let it = read?.and_then(|item| {
                let it: SignedIn = serde_json::from_str(item.value.expose()).ok()?;
                (item.is_for == purpose_of_sign_in(name, &it.place)).then_some(it)
            });
            return Ok(it.filter(|it| it.id == before.id).filter(is_it));
        }
    }

    /// Keep `it` as the sign-in of `name`. For whoever holds `changing`.
    async fn keep_sign_in(&self, name: &str, it: &SignedIn) -> Result<(), Shut> {
        let unkept = |_| Shut::Other("the tools' settings can't be kept".into());
        self.keys.opens().await?;
        let now = HeldSignIn {
            id: it.id.clone(),
            kept_as: new_id(),
            is: state(&it.credentials),
        };
        self.will_write(name, vec![now.kept_as.clone()])
            .map_err(unkept)?;
        let value = packed_sign_in(&now.kept_as, name, it);
        let written = self.keys.write(vec![value]).await;
        let kept = written.and_then(|()| {
            let set = self.store(|store| store.set_sign_in(name, Some(now)));
            let set = set.map_err(unkept)?;
            set.map_err(|error| Shut::Other(error.to_string()))
        });
        self.sweep().await;
        kept
    }

    /// Keep the renewed sign-in `id` in the store. Whether its entry still has
    /// that one.
    async fn save_renewed(&self, id: &str) -> Result<bool, Shut> {
        let _turn = self.changing.lock().await;
        // By its ID: the tool may have another name by now.
        let named = self.store(|store| store.signed_in_as(id));
        let named = named.map_err(|_| Shut::Other("the tools' settings can't be read".into()))?;
        let renewed = lock(&self.unsaved).get(id).cloned();
        if let (Some(name), Some(it)) = (&named, &renewed) {
            self.keep_sign_in(name, it).await?;
        }
        // It may have been renewed once more.
        let is_it = |it: &Unsaved| renewed.as_ref().is_some_and(|saved| Arc::ptr_eq(saved, it));
        lock(&self.unsaved).retain(|_, it| !is_it(it));
        Ok(named.is_some())
    }

    /// Try again to keep what the store didn't take.
    pub(super) async fn save_unsaved(&self) {
        let ids: Vec<_> = lock(&self.unsaved).keys().cloned().collect();
        for id in ids {
            let _ = self.save_renewed(&id).await;
        }
    }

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
    ) -> Result<Option<SignedClient>, Failure> {
        let Ok(was) = self.get(&tool.name) else {
            return Ok(None);
        };
        // One for another address is none.
        let Some(place) = store::place(tool, secrets) else {
            return Ok(None);
        };
        let held = self.signed_in(&tool.name, None, Some(&place)).await;
        let held = held.map_err(|why| Failure::Other(why.says(&What::SignIn)))?;
        let Some(held) = held else {
            return Ok(None);
        };
        let failed = |why: String| Failure::Other(format!("its sign-in can't be checked: {why}"));
        let url = address(tool, secrets).map_err(failed)?;
        let restored = async {
            let keeper = Keeper {
                tools: self.me.clone(),
                name: tool.name.clone(),
                id: held.id,
                place,
                was,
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
        Ok(Some(SignedClient::new(
            http_client().map_err(failed)?,
            manager,
            self.tasks.tracker.clone(),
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
        {
            let _turn = self.changing.lock().await;
            self.move_in().await;
        }
        // Otherwise the person signs in for nothing.
        if let Err(why) = self.keys.opens().await {
            return refused(FAILED, why.says(&What::SignIn));
        }
        // Those that are fetched are never part of an address.
        let secrets = match self.of_address(&tool).await {
            Ok(secrets) => secrets,
            Err(why) => return refused(FAILED, why),
        };
        // Only now: what was in `secrets.json` may just have been moved.
        let was = match self.get(name) {
            Ok(kept) if kept.tool.runs == tool.runs => kept,
            Ok(_) => return refused(FAILED, CHANGED),
            Err(refusal) => return *refusal,
        };
        let url = match address(&tool, &secrets) {
            Ok(url) => url,
            Err(why) => return refused(INVALID, why),
        };
        let challenge =
            lock(&self.trouble)
                .get(&key(name))
                .and_then(|trouble| match &trouble.failure {
                    Failure::SignIn(challenge) => challenge.clone(),
                    Failure::TypeAgain(_) | Failure::Other(_) => None,
                });
        let begin = async {
            let keeper = Keeper {
                tools: self.me.clone(),
                name: tool.name.clone(),
                id: crate::engine_state::new_id("si"),
                place: store::place(&tool, &secrets).unwrap_or_default(),
                was,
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

    /// The values in the address of `tool`.
    async fn of_address(&self, tool: &OwnTool) -> Result<Secrets, String> {
        let kept = self.store(|store| (store.held(&tool.name).values, store.waits(&tool.name)));
        let (mut held, mut waits) = kept.unwrap_or_default();
        waits.values.retain(|name| tool.is_in_address(name));
        if !waits.values.is_empty() {
            let what = What::of(tool, waits.values);
            return Err(self.why_waits(&tool.name).says(&what));
        }
        held.retain(|name, _| tool.is_in_address(name));
        match self.keys.values(tool, &held).await {
            Ok((secrets, again)) if again.is_empty() => Ok(secrets),
            Ok((_, again)) => Err(Shut::TypeAgain.says(&What::of(tool, again))),
            Err(why) => Err(why.says(&What::of(tool, held.into_keys()))),
        }
    }

    /// The person signed in: their browser went to `address`.
    pub async fn end_sign_in(&self, name: &str, address: &Secret) -> Response {
        let state = state_in(address.expose()).unwrap_or_default();
        let begun = self.signing_in.0.lock().await.remove(&(key(name), state));
        let Some((session, at)) = begun else {
            return refused(FAILED, format!("no such sign-in to `{name}` has begun"));
        };
        let secrets = match self.get(name) {
            Ok(kept) => self.of_address(&kept.tool).await.unwrap_or_default(),
            Err(refusal) => return *refusal,
        };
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
        let _turn = self.changing.lock().await;
        if let Ok(Some(held)) = self.store(|store| store.held(name).sign_in) {
            lock(&self.unsaved).remove(&held.id);
        }
        match self.store(|store| store.set_sign_in(name, None)) {
            Err(refusal) => return *refusal,
            Ok(Err(error)) => return super::failed(error),
            Ok(Ok(())) => {}
        }
        self.sweep().await;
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
    use super::super::store_of_this_computer;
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
        let tools = OwnTools::new(
            None,
            store_of_this_computer(),
            Arc::default(),
            Arc::default(),
            "/".into(),
        );
        let runs = Runs::Web {
            url: "https://x.com/mcp".into(),
            headers: Default::default(),
        };
        let tool = OwnTool::new("fake", runs);
        tools
            .save(tool.clone(), Secrets::new(), None, None, true)
            .await;
        let keeper = |id: &str, is_new| Keeper {
            tools: Arc::downgrade(&tools),
            name: "fake".into(),
            id: id.into(),
            place: store::place(&tool, &Secrets::new()).unwrap(),
            is_new,
            was: tools.get("fake").unwrap_or_else(|_| panic!()),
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

        // What renews it may end after it got another name.
        let (before, mut other) = (keeper("two", false), tool.clone());
        other.name = "other".into();
        tools
            .save(other, Secrets::new(), Some("fake"), None, true)
            .await;
        let mut renewed = credentials();
        renewed.client_id = "renewed".into();
        before.save(renewed).await.unwrap();
        let now = tools.signed_in("other", Some("two"), None).await.unwrap();
        assert_eq!(now.unwrap().credentials.client_id, "renewed");
        assert!(lock(&tools.unsaved).is_empty());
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
