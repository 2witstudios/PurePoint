//! Session cookies across browser restarts.
//!
//! Chromium drops cookies without an expiry (session cookies) when it exits,
//! and the machine browser exits after 30 idle minutes, with its last tab, or
//! with the daemon. Sites whose sign-in is a session cookie would log the
//! person out each time. `--restore-last-session` keeps them, but also reopens
//! every old tab, so instead the daemon saves them as the browser closes and
//! sets them again as the next browser starts, before any tab opens.
//!
//! The file sits in the profile (already private to the user) and is itself
//! readable only by the user (0600 on Unix; on Windows it inherits the
//! profile's private DACL). It is consumed on restore, so a browser that is
//! killed rather than closed does not bring back an older session.
//!
//! Around a sign-in the persistent cookies go the same way ([`Kept::All`]). Chromium writes
//! those only every ~30 s and as it exits, and Windows CI saw one lost although Chromium
//! had closed in time. They are in the file only until the next browser has started.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use super::cdp::{Cdp, CdpError};

/// The saved session cookies, in the profile directory.
pub const FILE: &str = ".pu-session-cookies.json";

/// How long reading or setting all cookies may take. Generous, for a machine under load: a
/// timeout signs people out.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a page may take to answer [`SETTLE`]. One with a dialog open never does.
const SETTLE_TIMEOUT: Duration = Duration::from_secs(3);

/// Reads the cookies of a page and its same-origin frames, and returns none of them.
///
/// A page's `document.cookie = …` goes to Chromium's network service without waiting for
/// it, and `Storage.getCookies` asks that service by another route, so it can be answered
/// first, without the cookie. A page's own read waits for all its writes.
const SETTLE: &str = "(function settle(w) { \
    try { void w.document.cookie; } catch {} \
    for (let i = 0; i < w.length; i++) { try { settle(w[i]); } catch {} } \
})(window)";

/// Which cookies are saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// Those Chromium drops as it exits.
    Session,
    /// The persistent ones too, for a browser that starts right after.
    All,
}

/// Why sign-ins may not have made it to the next browser.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotKept {
    #[error("cookies could not be read from the browser: {0}")]
    Read(CdpError),
    #[error("cookies could not be saved: {0}")]
    Write(String),
    #[error("the saved cookies could not be read: {0}")]
    Saved(String),
    #[error(
        "the browser did not close in time and was stopped, so what it had not saved may be gone"
    )]
    Killed,
    #[error("the browser did not take {lost} of {of} cookies: {error}")]
    Restore {
        lost: usize,
        of: usize,
        error: CdpError,
    },
}

/// The `kept` cookies among `Storage.getCookies` results, as `Storage.setCookies`
/// parameters.
pub fn params(cookies: &[Value], kept: Kept) -> Vec<Value> {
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
        .filter(|cookie| kept == Kept::All || is_session(cookie))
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
                // `setCookies` refuses a Secure cookie from an insecure origin, which
                // `http://localhost` may set. Left out, it counts as set over https.
                if key == "sourceScheme" && value == "NonSecure" && cookie["secure"] == true {
                    continue;
                }
                param.insert(key.to_string(), value.clone());
            }
            if !is_session(cookie)
                && let Some(expires) = cookie.get("expires")
            {
                param.insert("expires".into(), expires.clone());
            }
            Value::Object(param)
        })
        .collect()
}

fn is_session(cookie: &Value) -> bool {
    cookie.get("session").and_then(Value::as_bool) == Some(true)
}

fn path(profile: &Path) -> PathBuf {
    profile.join(FILE)
}

/// Saves the browser's `kept` cookies to the profile, replacing earlier ones, including
/// what `pages` (their DevTools sessions) set last. The browser closes even if
/// this fails.
pub async fn save(cdp: &Cdp, profile: &Path, pages: &[String], kept: Kept) -> Result<(), NotKept> {
    let settled = pages.iter().map(|session| async move {
        let params = json!({ "expression": SETTLE, "silent": true });
        let read = cdp.call_within(SETTLE_TIMEOUT, Some(session), "Runtime.evaluate", params);
        match read.await {
            Ok(_) => {}
            // Open but stuck (a dialog, a busy script): what it set last may be missing.
            Err(error @ CdpError::Timeout(_)) => {
                tracing::warn!("a page's last cookies may not be kept: {error}");
            }
            // Gone, and its cookies with it to the browser: they are read below.
            Err(error) => tracing::debug!("no page to wait for: {error}"),
        }
    });
    futures_util::future::join_all(settled).await;
    let cookies = cdp
        .call_within(CALL_TIMEOUT, None, "Storage.getCookies", json!({}))
        .await
        .map_err(NotKept::Read)?;
    let cookies = cookies
        .get("cookies")
        .and_then(Value::as_array)
        .map(|c| params(c, kept))
        .unwrap_or_default();
    let file = path(profile);
    if cookies.is_empty() {
        let _ = std::fs::remove_file(&file);
        return Ok(());
    }
    let bytes = serde_json::to_vec(&cookies).expect("JSON values always serialize");
    if std::fs::read(&file).is_ok_and(|saved| saved == bytes) {
        return Ok(()); // an open sign-in window saves every second
    }
    write_private(&file, &bytes).map_err(|error| NotKept::Write(error.to_string()))
}

/// Sets the cookies saved by the last browser on this profile, then removes the file: one
/// that never answers leaves it for the next. Called before any tab opens.
pub async fn restore(cdp: &Cdp, profile: &Path) -> Result<(), NotKept> {
    let file = path(profile);
    let bytes = match std::fs::read(&file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(NotKept::Saved(error.to_string())),
    };
    let consumed = || {
        let _ = std::fs::remove_file(&file);
    };
    let cookies: Vec<Value> = serde_json::from_slice(&bytes).map_err(|error| {
        consumed(); // no later browser could read it either
        NotKept::Saved(error.to_string())
    })?;
    let of = cookies.len();
    let set = |cookies: Vec<Value>| {
        cdp.call_within(
            CALL_TIMEOUT,
            None,
            "Storage.setCookies",
            json!({ "cookies": cookies }),
        )
    };
    match set(cookies.clone()).await {
        Ok(_) => {
            consumed();
            return Ok(());
        }
        // One cookie it does not accept makes Chromium refuse them all.
        Err(CdpError::Protocol { .. }) => {}
        Err(error) => {
            return Err(NotKept::Restore {
                lost: of,
                of,
                error,
            });
        }
    }
    let each = cookies.into_iter().map(|cookie| {
        let answer = set(vec![cookie.clone()]);
        async move { answer.await.err().map(|error| (cookie, error)) }
    });
    let each = futures_util::future::join_all(each).await;
    let mut refused: Vec<(Value, CdpError)> = each.into_iter().flatten().collect();
    // A persistent one that Chromium had written itself is there all the same.
    if !refused.is_empty()
        && let Ok(there) = cdp
            .call_within(CALL_TIMEOUT, None, "Storage.getCookies", json!({}))
            .await
        && let Some(there) = there.get("cookies").and_then(Value::as_array)
    {
        const SAME: [&str; 5] = ["name", "value", "domain", "path", "partitionKey"];
        refused.retain(|(cookie, _)| {
            !there
                .iter()
                .any(|found| SAME.iter().all(|key| found.get(key) == cookie.get(key)))
        });
    }
    consumed();
    let lost = refused.len();
    match refused.into_iter().next() {
        Some((_, error)) => Err(NotKept::Restore { lost, of, error }),
        None => Ok(()),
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
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    fn session_cookie(name: &str) -> Value {
        json!({ "name": name, "value": "1", "domain": "a.b", "path": "/", "session": true })
    }

    /// A browser that answers each command with `answer`'s result, or an error for `Err`.
    /// It exits instead of answering `EXIT`, and leaves a command `SILENT` unanswered.
    fn browser(
        mut answer: impl FnMut(&Value) -> Result<Value, &'static str> + Send + 'static,
    ) -> std::sync::Arc<Cdp> {
        let (client_out, browser_in) = tokio::io::duplex(64 * 1024);
        let (mut browser_out, client_in) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move {
            let mut commands = BufReader::new(browser_in);
            loop {
                let mut bytes = Vec::new();
                if commands.read_until(0, &mut bytes).await.unwrap_or(0) == 0 {
                    return;
                }
                bytes.pop();
                let command: Value = serde_json::from_slice(&bytes).unwrap();
                let mut reply = match answer(&command) {
                    Err(EXIT) => return,
                    Err(SILENT) => continue,
                    Ok(result) => json!({ "id": command["id"], "result": result }),
                    Err(message) => json!({
                        "id": command["id"], "error": { "code": -32602, "message": message }
                    }),
                }
                .to_string()
                .into_bytes();
                reply.push(0);
                if browser_out.write_all(&reply).await.is_err() {
                    return;
                }
            }
        });
        Cdp::start(client_in, client_out)
    }

    const EXIT: &str = "exit";
    const SILENT: &str = "silent";

    fn saved(profile: &Path) -> Vec<String> {
        let bytes = std::fs::read(path(profile)).unwrap_or_else(|_| b"[]".to_vec());
        let cookies: Vec<Value> = serde_json::from_slice(&bytes).unwrap();
        cookies
            .iter()
            .map(|c| c["name"].as_str().unwrap().to_string())
            .collect()
    }

    // The page's script had set its cookie, but the network service did not
    // have it yet. Chromium only promises that it does once that page reads its cookies.
    #[tokio::test]
    async fn given_a_cookie_still_on_its_way_from_the_page_should_save_it() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut arrived = false;
        let cdp = browser(move |command| match command["method"].as_str() {
            Some("Runtime.evaluate") => {
                let expression = command["params"]["expression"].as_str().unwrap();
                arrived |= command["sessionId"] == "S1" && expression.contains("document.cookie");
                Ok(json!({ "result": { "type": "undefined" } }))
            }
            Some("Storage.getCookies") if arrived => {
                Ok(json!({ "cookies": [session_cookie("early"), session_cookie("pu_sid")] }))
            }
            Some("Storage.getCookies") => Ok(json!({ "cookies": [session_cookie("early")] })),
            other => panic!("{other:?}"),
        });
        save(&cdp, dir.path(), &["S1".into()], Kept::Session)
            .await
            .unwrap();
        assert_eq!(saved(dir.path()), ["early", "pu_sid"]);
    }

    #[tokio::test]
    async fn given_a_page_that_is_gone_should_still_save_the_cookies() {
        let dir = tempfile::TempDir::new().unwrap();
        let cdp = browser(|command| match command["method"].as_str() {
            Some("Storage.getCookies") => Ok(json!({ "cookies": [session_cookie("sid")] })),
            _ => Err("Session with given id not found."),
        });
        save(&cdp, dir.path(), &["gone".into()], Kept::Session)
            .await
            .unwrap();
        assert_eq!(saved(dir.path()), ["sid"]);
    }

    // One with a dialog open. The two are waited for together.
    #[tokio::test(start_paused = true)]
    async fn given_pages_that_never_answer_should_wait_briefly_and_save_the_cookies() {
        let dir = tempfile::TempDir::new().unwrap();
        let cdp = browser(|command| match command["method"].as_str() {
            Some("Storage.getCookies") => Ok(json!({ "cookies": [session_cookie("sid")] })),
            _ => Err(SILENT),
        });
        let started = tokio::time::Instant::now();
        save(&cdp, dir.path(), &["S1".into(), "S2".into()], Kept::Session)
            .await
            .unwrap();
        assert!(started.elapsed() < SETTLE_TIMEOUT * 2);
        assert_eq!(saved(dir.path()), ["sid"]);
    }

    #[tokio::test]
    async fn given_a_sign_in_ending_should_carry_persistent_cookies_over_too() {
        let dir = tempfile::TempDir::new().unwrap();
        let old = browser(|_| {
            let token = json!({ "name": "token", "value": "1", "domain": "a.b", "path": "/",
                                "expires": 1_900_000_000.5, "session": false });
            Ok(json!({ "cookies": [session_cookie("sid"), token] }))
        });
        save(&old, dir.path(), &[], Kept::Session).await.unwrap();
        assert_eq!(
            saved(dir.path()),
            ["sid"],
            "Chromium keeps the other itself"
        );
        save(&old, dir.path(), &[], Kept::All).await.unwrap();
        let set = std::sync::Arc::new(std::sync::Mutex::new(Value::Null));
        let new = browser({
            let set = set.clone();
            move |command| {
                *set.lock().unwrap() = command["params"]["cookies"].clone();
                Ok(json!({}))
            }
        });
        restore(&new, dir.path()).await.unwrap();
        let set = set.lock().unwrap().clone();
        assert_eq!(set[0]["name"], "sid");
        assert!(set[0].get("expires").is_none());
        assert_eq!(set[1]["name"], "token");
        assert_eq!(set[1]["expires"], 1_900_000_000.5);
        assert!(!path(dir.path()).exists());
    }

    #[tokio::test]
    async fn given_a_refused_cookie_the_browser_already_has_should_not_call_it_lost() {
        let dir = tempfile::TempDir::new().unwrap();
        let token = json!({ "name": "token", "value": "1", "domain": "a.b", "path": "/" });
        std::fs::write(path(dir.path()), json!([token]).to_string()).unwrap();
        let cdp = browser(move |command| match command["method"].as_str() {
            Some("Storage.getCookies") => Ok(json!({ "cookies": [token] })),
            _ => Err("Sanitizing cookie failed"),
        });
        assert_eq!(restore(&cdp, dir.path()).await, Ok(()));
    }

    #[tokio::test]
    async fn given_cookies_that_cannot_be_read_should_say_so() {
        let dir = tempfile::TempDir::new().unwrap();
        let cdp = browser(|_| Err("no"));
        let kept = save(&cdp, dir.path(), &[], Kept::Session).await;
        assert!(matches!(kept, Err(NotKept::Read(_))), "{kept:?}");
    }

    #[tokio::test]
    async fn given_a_browser_that_exits_before_taking_the_cookies_should_leave_them_saved() {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(path(dir.path()), r#"[{ "name": "sid" }]"#).unwrap();
        let kept = restore(&browser(|_| Err(EXIT)), dir.path()).await;
        assert!(
            matches!(kept, Err(NotKept::Restore { lost: 1, of: 1, .. })),
            "{kept:?}"
        );
        assert_eq!(saved(dir.path()), ["sid"]);
    }

    #[tokio::test]
    async fn given_one_cookie_the_browser_refuses_should_restore_the_rest_and_say_so() {
        let dir = tempfile::TempDir::new().unwrap();
        let cookies = json!([{ "name": "a" }, { "name": "bad" }, { "name": "b" }]);
        std::fs::write(path(dir.path()), cookies.to_string()).unwrap();
        let set = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let cdp = browser({
            let set = set.clone();
            move |command| {
                if command["method"] == "Storage.getCookies" {
                    return Ok(json!({ "cookies": [] }));
                }
                let cookies = command["params"]["cookies"].as_array().unwrap();
                if cookies.iter().any(|c| c["name"] == "bad") {
                    return Err("Invalid cookie fields");
                }
                let names = cookies
                    .iter()
                    .map(|c| c["name"].as_str().unwrap().to_string());
                set.lock().unwrap().extend(names);
                Ok(json!({}))
            }
        });
        let kept = restore(&cdp, dir.path()).await;
        assert!(
            matches!(kept, Err(NotKept::Restore { lost: 1, of: 3, .. })),
            "{kept:?}"
        );
        assert_eq!(*set.lock().unwrap(), ["a", "b"]);
        assert!(!path(dir.path()).exists());
    }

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
        let params = params(&cookies, Kept::Session);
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

    #[test]
    fn given_a_secure_cookie_from_localhost_over_http_should_leave_out_the_scheme() {
        let cookie = json!({ "name": "a", "secure": true, "sourceScheme": "NonSecure",
                             "session": true });
        assert!(
            params(&[cookie], Kept::Session)[0]
                .get("sourceScheme")
                .is_none()
        );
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
