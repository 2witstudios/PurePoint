//! Point Guard's local chat credential (WIN-9.7): the Swift `PiPairingSecret`. The app's own
//! chat opens the bridge on this PC's loopback with it (C47 keeps it); phones reach Point Guard
//! only through their mesh device session, so nothing here pairs a phone.
//!
//! The secret lives in the Windows Credential Manager through the `keyring` crate, as a
//! generic credential with service [`SERVICE`] and the endpoint as account, the names the
//! Mac's Keychain item uses (`keyring` names it `<endpoint>.<service>`, with the endpoint as
//! user name). It is never written to a file.
//!
//! The secret never goes back to the page: the chat socket's command
//! (`pointguard_chat_open`) and the managed connection (`pointguard_chat_connection`) read
//! and save it here themselves, keyed by endpoint. A page script can only ask whether one is
//! saved.
//!
//! Tauri surface (front end: `ui/src/services/chatSecret.ts`): `pointguard_chat_secret_has`
//! (whether a secret is saved for an endpoint).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// The Keychain service name, kept on Windows.
pub const SERVICE: &str = "PurePoint.PointGuard.Pairing";

/// Where secrets are kept: the Credential Manager, or memory in tests.
pub trait SecretStore: Send + Sync {
    fn get(&self, service: &str, account: &str) -> Result<Option<String>, String>;
    fn set(&self, service: &str, account: &str, secret: &str) -> Result<(), String>;
    fn delete(&self, service: &str, account: &str) -> Result<(), String>;
}

/// The Windows Credential Manager (`keyring`'s native Windows backend).
pub struct CredentialManager;

impl SecretStore for CredentialManager {
    fn get(&self, service: &str, account: &str) -> Result<Option<String>, String> {
        let entry = keyring::Entry::new(service, account).map_err(|e| e.to_string())?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn set(&self, service: &str, account: &str, secret: &str) -> Result<(), String> {
        keyring::Entry::new(service, account)
            .and_then(|entry| entry.set_password(secret))
            .map_err(|e| e.to_string())
    }

    fn delete(&self, service: &str, account: &str) -> Result<(), String> {
        let entry = keyring::Entry::new(service, account).map_err(|e| e.to_string())?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// Secrets in memory, for tests.
#[derive(Default)]
pub struct MemoryStore(Mutex<HashMap<(String, String), String>>);

impl MemoryStore {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<(String, String), String>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl SecretStore for MemoryStore {
    fn get(&self, service: &str, account: &str) -> Result<Option<String>, String> {
        Ok(self.lock().get(&(service.into(), account.into())).cloned())
    }

    fn set(&self, service: &str, account: &str, secret: &str) -> Result<(), String> {
        self.lock()
            .insert((service.into(), account.into()), secret.into());
        Ok(())
    }

    fn delete(&self, service: &str, account: &str) -> Result<(), String> {
        self.lock().remove(&(service.into(), account.into()));
        Ok(())
    }
}

/// The bridge's desktop chat endpoint in canonical form (the Swift `PointGuardLoopback`):
/// `ws://127.0.0.1:<port>/v1`, with no credentials, query or fragment.
pub fn endpoint(input: &str) -> Option<String> {
    let input = input.trim();
    let url = url::Url::parse(input).ok()?;
    if url.scheme() != "ws"
        || url.port().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || input.contains(['?', '#'])
        || url.path() != "/v1"
    {
        return None;
    }
    let loopback = matches!(url.host()?, url::Host::Ipv4(ip) if ip.octets() == [127, 0, 0, 1]);
    loopback.then(|| url.as_str().to_owned())
}

/// A secret the bridge can take as a bearer header: 32 characters to 1 KiB, one line.
pub fn valid_secret(secret: &str) -> bool {
    secret.chars().count() >= 32 && secret.len() <= 1024 && !secret.contains(['\n', '\r'])
}

/// The saved secret for `endpoint`, or empty when there is none or it cannot be read
/// (`PiPairingSecret.read`).
pub fn read(store: &dyn SecretStore, endpoint: &str) -> String {
    store
        .get(SERVICE, endpoint)
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// The canonical endpoint and its saved secret, for the chat socket to authenticate with.
pub fn chat_secret(store: &dyn SecretStore, address: &str) -> Result<(String, String), String> {
    let address = endpoint(address).ok_or(BAD_ADDRESS)?;
    let secret = read(store, &address);
    if !valid_secret(&secret) {
        return Err(NO_SECRET.into());
    }
    Ok((address, secret))
}

/// Validate and save `secret` for `address`; returns the canonical endpoint.
pub fn save_checked(
    store: &dyn SecretStore,
    address: &str,
    secret: &str,
) -> Result<String, String> {
    let address = checked(address, secret)?;
    save(store, secret, &address)?;
    Ok(address)
}

/// Save (or replace) the secret for `endpoint` (`PiPairingSecret.save`).
pub fn save(store: &dyn SecretStore, secret: &str, endpoint: &str) -> Result<(), String> {
    store.set(SERVICE, endpoint, secret).map_err(|e| {
        format!("Could not save Point Guard's chat credential in Credential Manager ({e}).")
    })
}

pub const BAD_ADDRESS: &str =
    "Point Guard's chat endpoint is not this PC's loopback. Restart Point Guard.";
pub const BAD_SECRET: &str = "Point Guard's local chat credential is invalid. Restart Point Guard.";
pub const NO_SECRET: &str = "Point Guard's local chat credential is missing. Restart Point Guard.";

fn checked(address: &str, secret: &str) -> Result<String, String> {
    let address = endpoint(address).ok_or(BAD_ADDRESS)?;
    if !valid_secret(secret) {
        return Err(BAD_SECRET.into());
    }
    Ok(address)
}

/// Tauri state: the store the commands use.
#[derive(Clone)]
pub struct ChatSecrets(pub Arc<dyn SecretStore>);

impl Default for ChatSecrets {
    fn default() -> Self {
        Self(Arc::new(CredentialManager))
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

/// Whether a usable secret is saved for `endpoint`. The secret itself never leaves the
/// backend.
#[tauri::command]
pub async fn pointguard_chat_secret_has(
    secrets: tauri::State<'_, ChatSecrets>,
    endpoint: String,
) -> Result<bool, String> {
    let store = secrets.0.clone();
    blocking(move || Ok(chat_secret(store.as_ref(), &endpoint).is_ok())).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn given_addresses_should_accept_only_this_pcs_loopback_in_canonical_form() {
        let ok = |input: &str| endpoint(input);
        assert_eq!(
            ok(" ws://127.0.0.1:8787/v1 ").as_deref(),
            Some("ws://127.0.0.1:8787/v1")
        );
        assert_eq!(
            ok("WS://127.0.0.1:9/v1").as_deref(),
            Some("ws://127.0.0.1:9/v1")
        );
        for bad in [
            "wss://127.0.0.1:1/v1",
            "ws://127.0.0.1/v1",
            "ws://100.100.1.2:8787/v1",
            "wss://mac.tail1.ts.net/v1",
            "ws://[::1]:9/v1",
            "ws://localhost:9/v1",
            "http://127.0.0.1:1/v1",
            "ws://8.8.8.8:1/v1",
            "ws://100.128.0.1:1/v1",
            "ws://127.0.0.2:1/v1",
            "ws://127.0.0.1:1/v2",
            "ws://127.0.0.1:1/v1?",
            "ws://u:p@127.0.0.1:1/v1",
            "ws://example.com/v1",
        ] {
            assert!(ok(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn given_a_chat_endpoint_should_find_its_secret_by_canonical_endpoint() {
        let store = MemoryStore::default();
        assert_eq!(
            chat_secret(&store, "ws://127.0.0.1:1/v1"),
            Err(NO_SECRET.into())
        );
        assert_eq!(
            save_checked(&store, " WS://127.0.0.1:1/v1 ", SECRET),
            Ok("ws://127.0.0.1:1/v1".into())
        );
        assert_eq!(
            chat_secret(&store, "ws://127.0.0.1:1/v1"),
            Ok(("ws://127.0.0.1:1/v1".into(), SECRET.into()))
        );
        assert_eq!(
            chat_secret(&store, "ws://8.8.8.8:1/v1"),
            Err(BAD_ADDRESS.into())
        );
        assert_eq!(
            save_checked(&store, "ws://127.0.0.1:1/v1", "short"),
            Err(BAD_SECRET.into())
        );
    }

    #[test]
    fn given_a_saved_secret_should_read_it_back_by_endpoint() {
        let store = MemoryStore::default();
        assert_eq!(read(&store, "ws://127.0.0.1:1/v1"), "");
        save(&store, SECRET, "ws://127.0.0.1:1/v1").unwrap();
        save(&store, &SECRET.repeat(2), "ws://127.0.0.1:1/v1").unwrap();
        assert_eq!(read(&store, "ws://127.0.0.1:1/v1"), SECRET.repeat(2));
        assert_eq!(read(&store, "ws://127.0.0.1:2/v1"), "");
        assert_eq!(
            store.get(SERVICE, "ws://127.0.0.1:1/v1").unwrap(),
            Some(SECRET.repeat(2))
        );
    }

    /// One live round trip through the real Credential Manager, under a unique test-only
    /// service name that is deleted afterwards. The product service name is never touched.
    #[cfg(windows)]
    #[test]
    fn given_the_credential_manager_should_round_trip_and_delete_a_test_secret() {
        struct Cleanup(String, &'static str);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = CredentialManager.delete(&self.0, self.1);
            }
        }
        let service = format!("PurePoint.Test.{}", uuid::Uuid::new_v4());
        let account = "ws://127.0.0.1:65000/v1";
        let _cleanup = Cleanup(service.clone(), account);
        let store = CredentialManager;
        assert_eq!(store.get(&service, account).unwrap(), None);
        store.set(&service, account, SECRET).unwrap();
        store.set(&service, account, &SECRET.repeat(2)).unwrap();
        assert_eq!(
            store.get(&service, account).unwrap(),
            Some(SECRET.repeat(2))
        );
        store.delete(&service, account).unwrap();
        assert_eq!(store.get(&service, account).unwrap(), None);
        store.delete(&service, account).unwrap();
    }
}
