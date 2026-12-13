//! Session cookies across browser restarts.
//!
//! Chromium drops cookies without an expiry (session cookies) when it exits,
//! and the project browser exits after 30 idle minutes, with its last tab, or
//! with the daemon. Sites whose sign-in is a session cookie would log the
//! person out each time. `--restore-last-session` keeps them, but also reopens
//! every old tab, so instead the daemon saves them as the browser closes and
//! sets them again as the next browser starts, before any tab opens.
//!
//! The file sits in the profile (already private to the user) and is itself
//! readable only by the user (0600 on Unix; on Windows it inherits the
//! profile's private DACL). It is consumed on restore, so a browser that is
//! killed rather than closed does not bring back an older session.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use super::cdp::Cdp;

/// The saved session cookies, in the profile directory.
pub const FILE: &str = ".pu-session-cookies.json";

/// How long each cookie call may take; a slow one only skips the save or restore.
const CALL_TIMEOUT: Duration = Duration::from_secs(3);

/// The session cookies among `Storage.getCookies` results, as `Storage.setCookies`
/// parameters. Persistent cookies are left out: Chromium keeps those itself.
pub fn session_params(cookies: &[Value]) -> Vec<Value> {
    const KEPT: [&str; 11] = [
        "name",
        "value",
        "domain",
        "path",
        "secure",
        "httpOnly",
        "sameSite",
        "priority",
        "sourceScheme",
        "sourcePort",
        "partitionKey",
    ];
    cookies
        .iter()
        .filter(|cookie| cookie.get("session").and_then(Value::as_bool) == Some(true))
        .filter(|cookie| cookie.get("name").and_then(Value::as_str).is_some())
        .map(|cookie| {
            let mut param = serde_json::Map::new();
            for key in KEPT {
                let Some(value) = cookie.get(key).filter(|v| !v.is_null()) else {
                    continue;
                };
                // `partitionKey` is an object in current Chromium; older ones sent a
                // string that `setCookies` does not accept.
                if key == "partitionKey" && !value.is_object() {
                    continue;
                }
                param.insert(key.to_string(), value.clone());
            }
            Value::Object(param)
        })
        .collect()
}

fn path(profile: &Path) -> PathBuf {
    profile.join(FILE)
}

/// Saves the browser's session cookies to the profile, replacing earlier ones.
/// Best effort: a failure is logged and the browser still closes.
pub async fn save(cdp: &Cdp, profile: &Path) {
    let cookies = match cdp
        .call_within(CALL_TIMEOUT, None, "Storage.getCookies", json!({}))
        .await
    {
        Ok(result) => result,
        Err(error) => {
            tracing::debug!("could not read session cookies to keep them: {error:?}");
            return;
        }
    };
    let cookies = cookies
        .get("cookies")
        .and_then(Value::as_array)
        .map(|c| session_params(c))
        .unwrap_or_default();
    let file = path(profile);
    if cookies.is_empty() {
        let _ = std::fs::remove_file(&file);
        return;
    }
    let bytes = serde_json::to_vec(&cookies).expect("JSON values always serialize");
    if let Err(error) = write_private(&file, &bytes) {
        tracing::warn!(%error, "could not save session cookies; they end with this browser");
    }
}

/// Sets the cookies saved by the last browser on this profile and removes the
/// file. Called before any tab opens.
pub async fn restore(cdp: &Cdp, profile: &Path) {
    let file = path(profile);
    let Ok(bytes) = std::fs::read(&file) else {
        return;
    };
    let _ = std::fs::remove_file(&file);
    let cookies: Vec<Value> = match serde_json::from_slice(&bytes) {
        Ok(cookies) => cookies,
        Err(error) => {
            tracing::warn!(%error, "ignoring unreadable saved session cookies");
            return;
        }
    };
    if cookies.is_empty() {
        return;
    }
    if let Err(error) = cdp
        .call_within(
            CALL_TIMEOUT,
            None,
            "Storage.setCookies",
            json!({ "cookies": cookies }),
        )
        .await
    {
        tracing::warn!("could not restore session cookies: {error:?}");
    }
}

/// Writes `bytes` to `file` through a temporary file, readable only by the user.
fn write_private(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let temp = file.with_extension("json.tmp");
    let _ = std::fs::remove_file(&temp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut out = options.open(&temp)?;
    out.write_all(bytes)?;
    out.sync_all()?;
    drop(out);
    std::fs::rename(&temp, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_cookies_should_keep_only_session_ones_as_set_cookie_params() {
        let cookies = vec![
            json!({
                "name": "sid", "value": "abc", "domain": "example.com", "path": "/",
                "expires": -1, "size": 6, "httpOnly": true, "secure": true, "session": true,
                "sameSite": "Lax", "priority": "Medium", "sameParty": false,
                "sourceScheme": "Secure", "sourcePort": 443,
                "partitionKey": { "topLevelSite": "https://example.com", "hasCrossSiteAncestor": false },
            }),
            json!({ "name": "remember", "value": "1", "domain": "example.com", "path": "/",
                    "expires": 1_900_000_000.0, "session": false }),
            json!({ "name": "old", "value": "1", "domain": "a.b", "path": "/", "session": true,
                    "partitionKey": "https://a.b" }),
        ];
        let params = session_params(&cookies);
        assert_eq!(params.len(), 2);
        assert_eq!(
            params[0],
            json!({
                "name": "sid", "value": "abc", "domain": "example.com", "path": "/",
                "httpOnly": true, "secure": true, "sameSite": "Lax", "priority": "Medium",
                "sourceScheme": "Secure", "sourcePort": 443,
                "partitionKey": { "topLevelSite": "https://example.com", "hasCrossSiteAncestor": false },
            })
        );
        assert!(params[1].get("partitionKey").is_none());
        assert!(params.iter().all(|p| p.get("expires").is_none()));
    }

    #[cfg(unix)]
    #[test]
    fn given_a_save_should_write_a_file_only_the_user_can_read() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::TempDir::new().unwrap();
        let file = path(dir.path());
        write_private(&file, b"[]").unwrap();
        write_private(&file, b"[1]").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"[1]");
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}
