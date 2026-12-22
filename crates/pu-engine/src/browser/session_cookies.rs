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
//! Persistent cookies are Chromium's to keep, but it writes them only every ~30 s and as it
//! exits, and Windows CI saw one lost across a sign-in's hand-over. So around a sign-in the
//! daemon also holds those in memory, never on disk (Chromium encrypts its own store), and
//! sets back the ones the next browser does not have ([`put_back`]).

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

/// A browser's cookies, as `Storage.setCookies` parameters.
#[derive(Debug, Default)]
pub struct Cookies {
    /// Those Chromium drops as it exits.
    pub session: Vec<Value>,
    pub persistent: Vec<Value>,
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
    #[error("the daemon is shutting down, so nothing checked that cookies were kept")]
    Unchecked,
    #[error("the browser that took the cookies exited before it could be asked to save them")]
    Gone,
    #[error("the browser did not take {lost} of {of} cookies: {error}")]
    Restore {
        lost: usize,
        of: usize,
        error: CdpError,
    },
}

/// `Storage.getCookies` results as `Storage.setCookies` parameters.
fn params(cookies: &[Value]) -> Cookies {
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
    let named = |cookie: &&Value| cookie.get("name").is_some_and(Value::is_string);
    let mut all = Cookies::default();
    for cookie in cookies.iter().filter(named) {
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
        if cookie.get("session").and_then(Value::as_bool) == Some(true) {
            all.session.push(Value::Object(param));
        } else if let Some(expires) = cookie.get("expires") {
            param.insert("expires".into(), expires.clone());
            all.persistent.push(Value::Object(param));
        }
    }
    all
}

fn path(profile: &Path) -> PathBuf {
    profile.join(FILE)
}

/// The browser's cookies, including what `pages` (their DevTools sessions) set last.
pub async fn read(cdp: &Cdp, pages: &[String]) -> Result<Cookies, NotKept> {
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
    stored(cdp).await
}

async fn stored(cdp: &Cdp) -> Result<Cookies, NotKept> {
    let reply = cdp
        .call_within(CALL_TIMEOUT, None, "Storage.getCookies", json!({}))
        .await
        .map_err(NotKept::Read)?;
    let cookies = reply.get("cookies").and_then(Value::as_array);
    Ok(cookies.map(|c| params(c)).unwrap_or_default())
}

/// Saves session cookies to the profile, replacing earlier ones.
pub fn save(profile: &Path, cookies: &[Value]) -> Result<(), NotKept> {
    let file = path(profile);
    if cookies.is_empty() {
        let _ = std::fs::remove_file(&file);
        return Ok(());
    }
    let bytes = serde_json::to_vec(cookies).expect("JSON values always serialize");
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
    let mut cookies: Vec<Value> = serde_json::from_slice(&bytes).map_err(|_| {
        consumed(); // no later browser could read it either
        NotKept::Saved("not a list of cookies".into())
    })?;
    // A development build before v0.18 wrote persistent cookies here too. Off the disk first.
    let all = cookies.len();
    cookies.retain(|cookie| cookie.get("expires").is_none());
    let rewritten = if cookies.len() < all {
        save(profile, &cookies)
    } else {
        Ok(())
    };
    if rewritten.is_err() {
        consumed(); // rather no file than persistent cookies in it
    }
    if cookies.is_empty() {
        consumed();
        return rewritten;
    }
    let set = set(cdp, cookies).await;
    match &set {
        // It did not answer. One that refuses a cookie would do so each time.
        Err(NotKept::Restore { error, .. }) if !matches!(error, CdpError::Protocol { .. }) => {}
        _ => consumed(),
    }
    set.and(rewritten)
}

/// Sets back the persistent `cookies` of the last browser that this one does not have, and
/// that have not expired. One it has stays as it is: its value may be newer. Called before
/// any tab opens.
pub async fn put_back(cdp: &Cdp, mut cookies: Vec<Value>) -> Result<(), NotKept> {
    const SAME: [&str; 4] = ["name", "domain", "path", "partitionKey"];
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |now| now.as_secs_f64());
    let live = |cookie: &Value| cookie["expires"].as_f64().is_some_and(|at| at > now);
    cookies.retain(live);
    if cookies.is_empty() {
        return Ok(());
    }
    let there = stored(cdp).await?;
    cookies.retain(|cookie| {
        let same = |found: &Value| SAME.iter().all(|key| found.get(key) == cookie.get(key));
        !there.persistent.iter().chain(&there.session).any(same)
    });
    if cookies.is_empty() {
        return Ok(());
    }
    // A count only: names, values and sites stay out of the log.
    tracing::warn!(
        "setting back {} cookies Chromium had not kept",
        cookies.len()
    );
    set(cdp, cookies).await
}

/// Sets `cookies`, one by one if the browser refuses them together.
async fn set(cdp: &Cdp, cookies: Vec<Value>) -> Result<(), NotKept> {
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
        Ok(_) => return Ok(()),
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
    let each = futures_util::future::join_all(cookies.into_iter().map(|c| set(vec![c]))).await;
    let refused: Vec<CdpError> = each.into_iter().filter_map(Result::err).collect();
    let lost = refused.len();
    match refused.into_iter().next() {
        Some(error) => Err(NotKept::Restore { lost, of, error }),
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

    async fn read_and_save(cdp: &Cdp, dir: &Path, pages: &[&str]) {
        let pages: Vec<String> = pages.iter().map(|page| page.to_string()).collect();
        let cookies = read(cdp, &pages).await.unwrap();
        save(dir, &cookies.session).unwrap();
    }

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
        read_and_save(&cdp, dir.path(), &["S1"]).await;
        assert_eq!(saved(dir.path()), ["early", "pu_sid"]);
    }

    #[tokio::test]
    async fn given_a_page_that_is_gone_should_still_save_the_cookies() {
        let dir = tempfile::TempDir::new().unwrap();
        let cdp = browser(|command| match command["method"].as_str() {
            Some("Storage.getCookies") => Ok(json!({ "cookies": [session_cookie("sid")] })),
            _ => Err("Session with given id not found."),
        });
        read_and_save(&cdp, dir.path(), &["gone"]).await;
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
        read_and_save(&cdp, dir.path(), &["S1", "S2"]).await;
        assert!(started.elapsed() < SETTLE_TIMEOUT * 2);
        assert_eq!(saved(dir.path()), ["sid"]);
    }

    fn persistent(name: &str, value: &str, expires: f64) -> Value {
        json!({ "name": name, "value": value, "domain": "a.b", "path": "/", "secure": true,
                "httpOnly": true, "sameSite": "Lax", "expires": expires, "session": false })
    }

    const LATER: f64 = 32_503_680_000.5; // the year 3000

    #[tokio::test]
    async fn given_persistent_cookies_should_read_them_but_not_write_them_to_the_file() {
        let dir = tempfile::TempDir::new().unwrap();
        let cdp = browser(|_| {
            Ok(json!({ "cookies": [session_cookie("sid"), persistent("token", "1", LATER)] }))
        });
        let cookies = read(&cdp, &[]).await.unwrap();
        save(dir.path(), &cookies.session).unwrap();
        assert_eq!(saved(dir.path()), ["sid"]);
        assert_eq!(cookies.persistent[0]["name"], "token");
        assert_eq!(cookies.persistent[0]["expires"], LATER);
        assert_eq!(cookies.persistent[0]["httpOnly"], true);
        assert_eq!(cookies.persistent[0]["sameSite"], "Lax");
    }

    // Chromium exited in time but had not written "lost". It has a newer "token", and "old"
    // ran out meanwhile.
    #[tokio::test]
    async fn given_a_cookie_chromium_did_not_write_should_set_back_only_that_one() {
        let set = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let cdp = browser({
            let set = set.clone();
            move |command| {
                if command["method"] == "Storage.getCookies" {
                    return Ok(json!({ "cookies": [persistent("token", "newer", LATER)] }));
                }
                let cookies = command["params"]["cookies"].as_array().unwrap();
                set.lock().unwrap().extend(cookies.clone());
                Ok(json!({}))
            }
        });
        let carried = params(&[
            persistent("token", "older", LATER),
            persistent("lost", "1", LATER),
            persistent("old", "1", 1.0),
        ]);
        put_back(&cdp, carried.persistent).await.unwrap();
        let set = set.lock().unwrap().clone();
        assert_eq!(set.len(), 1, "{set:?}");
        assert_eq!(set[0]["name"], "lost");
        assert_eq!(set[0]["expires"], LATER);
    }

    // The same cookie of an embedded site, kept apart for each site that embeds it.
    #[tokio::test]
    async fn given_cookies_that_differ_only_by_partition_should_set_back_the_missing_one() {
        let under = |site: &str| {
            let mut cookie = persistent("token", site, LATER);
            cookie["partitionKey"] = json!({ "topLevelSite": site, "hasCrossSiteAncestor": true });
            cookie
        };
        let set = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let cdp = browser({
            let (set, there) = (set.clone(), under("https://one.test"));
            move |command| {
                if command["method"] == "Storage.getCookies" {
                    return Ok(json!({ "cookies": [there] }));
                }
                let cookies = command["params"]["cookies"].as_array().unwrap();
                set.lock().unwrap().extend(cookies.clone());
                Ok(json!({}))
            }
        });
        let carried = params(&[
            under("https://one.test"),
            under("https://two.test"),
            persistent("token", "unpartitioned", LATER),
        ]);
        put_back(&cdp, carried.persistent).await.unwrap();
        let set = set.lock().unwrap().clone();
        let values: Vec<_> = set.iter().map(|cookie| &cookie["value"]).collect();
        assert_eq!(values, ["https://two.test", "unpartitioned"]);
        assert_eq!(set[0]["partitionKey"]["topLevelSite"], "https://two.test");
    }

    #[tokio::test]
    async fn given_a_cookie_that_cannot_be_put_back_or_checked_should_say_so() {
        let refusing = browser(|command| match command["method"].as_str() {
            Some("Storage.getCookies") => Ok(json!({ "cookies": [] })),
            _ => Err("Sanitizing cookie failed"),
        });
        let carried = || params(&[persistent("token", "1", LATER)]).persistent;
        let kept = put_back(&refusing, carried()).await;
        assert!(
            matches!(kept, Err(NotKept::Restore { lost: 1, of: 1, .. })),
            "{kept:?}"
        );
        let kept = put_back(&browser(|_| Err("no")), carried()).await;
        assert!(matches!(kept, Err(NotKept::Read(_))), "{kept:?}");
    }

    #[tokio::test]
    async fn given_cookies_that_cannot_be_read_should_say_so() {
        let kept = read(&browser(|_| Err("no")), &[]).await;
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
    async fn given_a_file_with_persistent_cookies_should_take_them_off_the_disk() {
        let dir = tempfile::TempDir::new().unwrap();
        let cookies = json!([{ "name": "sid" }, { "name": "token", "expires": LATER }]);
        std::fs::write(path(dir.path()), cookies.to_string()).unwrap();
        // This browser never takes the file, which stays for the next one.
        assert!(restore(&browser(|_| Err(EXIT)), dir.path()).await.is_err());
        assert_eq!(saved(dir.path()), ["sid"]);
    }

    #[tokio::test]
    async fn given_a_file_that_cannot_be_rewritten_should_still_set_the_session_cookies() {
        let dir = tempfile::TempDir::new().unwrap();
        let file = path(dir.path());
        let cookies = json!([{ "name": "sid" }, { "name": "token", "expires": LATER }]);
        std::fs::write(&file, cookies.to_string()).unwrap();
        // A folder where the new file is written first.
        std::fs::create_dir_all(file.with_extension("json.tmp").join("in-the-way")).unwrap();
        let set = std::sync::Arc::new(std::sync::Mutex::new(Value::Null));
        let cdp = browser({
            let set = set.clone();
            move |command| {
                *set.lock().unwrap() = command["params"]["cookies"].clone();
                Ok(json!({}))
            }
        });
        let kept = restore(&cdp, dir.path()).await;
        assert!(matches!(kept, Err(NotKept::Write(_))), "{kept:?}");
        assert_eq!(*set.lock().unwrap(), json!([{ "name": "sid" }]));
        assert!(!file.exists());

        // Nor does it stay for a browser that never takes it.
        std::fs::write(&file, cookies.to_string()).unwrap();
        assert!(restore(&browser(|_| Err(EXIT)), dir.path()).await.is_err());
        assert!(!file.exists());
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
        let params = params(&cookies).session;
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
        let params = params(&[cookie]).session;
        assert!(params[0].get("sourceScheme").is_none());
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
