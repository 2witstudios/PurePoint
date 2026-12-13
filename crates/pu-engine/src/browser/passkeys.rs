//! Passkeys (WebAuthn) in the headless browser.
//!
//! Chromium answers a WebAuthn request with its own dialog, or the system's
//! (iCloud Keychain, Windows Hello, a security key prompt). A headless browser
//! has no window to show either in, so the request stayed pending until the
//! site gave up, and the page froze for the person at the pane. Each page gets
//! a script that refuses such requests at once with `NotAllowedError` (what a
//! site sees when a person cancels, so it offers another way to sign in) and
//! tells the daemon through a binding, so the panes can say why.

use serde_json::Value;

/// The page-side binding the script reports a refused request through.
pub const BINDING: &str = "__puPasskeyRefused";

/// Runs in every document of a tab before its own scripts. Requests without
/// `publicKey` (passwords, federated) are left alone. A conditional request
/// (passkey autofill) stays pending, as it would with no passkeys saved, and
/// the feature checks say no passkeys are available, so sites rarely ask.
pub const SCRIPT: &str = r#"(() => {
  const credentials = navigator.credentials;
  const marker = Symbol.for("purepoint.passkeys");
  if (!credentials || typeof PublicKeyCredential === "undefined" || credentials[marker]) return;
  Object.defineProperty(credentials, marker, { value: true });
  const report = window.__puPasskeyRefused;
  const refuse = (kind, rp) => {
    try {
      report(JSON.stringify({ kind, rp: String(rp || location.hostname), origin: location.origin }));
    } catch (_) {}
    return Promise.reject(new DOMException(
      "Passkeys are not available in the PurePoint browser yet. Choose another way to sign in.",
      "NotAllowedError"));
  };
  const waitForAbort = (signal) => new Promise((_, reject) => {
    if (!signal) return;
    if (signal.aborted) return reject(signal.reason);
    signal.addEventListener("abort", () => reject(signal.reason), { once: true });
  });
  const wrap = (name, kind, rpOf) => {
    const original = credentials[name];
    if (typeof original !== "function") return;
    Object.defineProperty(credentials, name, {
      configurable: true,
      writable: true,
      value: function (options) {
        if (!options || !options.publicKey) return original.apply(this, arguments);
        if (options.mediation === "conditional") return waitForAbort(options.signal);
        return refuse(kind, rpOf(options.publicKey));
      },
    });
  };
  wrap("create", "create", (key) => key.rp && key.rp.id);
  wrap("get", "get", (key) => key.rpId);
  const no = () => Promise.resolve(false);
  PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable = no;
  PublicKeyCredential.isConditionalMediationAvailable = no;
  const capabilities = PublicKeyCredential.getClientCapabilities;
  if (typeof capabilities === "function") {
    PublicKeyCredential.getClientCapabilities = () =>
      capabilities.call(PublicKeyCredential).then((caps) => Object.assign({}, caps, {
        conditionalCreate: false,
        conditionalGet: false,
        hybridTransport: false,
        passkeyPlatformAuthenticator: false,
        userVerifyingPlatformAuthenticator: false,
      }));
  }
})();"#;

/// A refused request, as the script reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    /// `create` (a site registering a passkey) or `get` (signing in with one).
    pub kind: String,
    /// The site that asked: its relying party id, else the page's host.
    pub site: String,
    /// The page's origin, so the notice ends when the tab leaves that site.
    pub origin: String,
}

/// The refusal a `Runtime.bindingCalled` event carries, if it is this binding's.
pub fn refused(params: &Value) -> Option<Refused> {
    if params.get("name").and_then(Value::as_str) != Some(BINDING) {
        return None;
    }
    let payload: Value = serde_json::from_str(params.get("payload")?.as_str()?).ok()?;
    let field = |key: &str| {
        payload
            .get(key)
            .and_then(Value::as_str)
            .map(|s| s.chars().take(253).collect::<String>())
            .filter(|s| !s.is_empty())
    };
    let kind = match field("kind")?.as_str() {
        "create" => "create",
        _ => "get",
    };
    Some(Refused {
        kind: kind.into(),
        site: field("rp")?,
        origin: field("origin").unwrap_or_default(),
    })
}

/// `scheme://host[:port]` of a URL, for comparing a page's site with another.
pub fn origin_of(url: &str) -> &str {
    match url.find("://") {
        Some(start) => {
            let rest = &url[start + 3..];
            let end = rest
                .find(['/', '?', '#'])
                .map_or(url.len(), |i| start + 3 + i);
            &url[..end]
        }
        None => url,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn given_the_binding_should_read_the_refusal() {
        let params = json!({
            "name": BINDING,
            "payload": r#"{"kind":"create","rp":"webauthn.io","origin":"https://webauthn.io"}"#,
        });
        assert_eq!(
            refused(&params),
            Some(Refused {
                kind: "create".into(),
                site: "webauthn.io".into(),
                origin: "https://webauthn.io".into(),
            })
        );
    }

    #[test]
    fn given_another_binding_or_a_bad_payload_should_ignore_it() {
        assert_eq!(refused(&json!({ "name": "other", "payload": "{}" })), None);
        assert_eq!(
            refused(&json!({ "name": BINDING, "payload": "not json" })),
            None
        );
        assert_eq!(
            refused(&json!({ "name": BINDING, "payload": r#"{"kind":"get"}"# })),
            None
        );
    }

    #[test]
    fn given_an_unknown_kind_should_treat_it_as_a_sign_in() {
        let params = json!({ "name": BINDING, "payload": r#"{"kind":"x","rp":"a.b"}"# });
        assert_eq!(refused(&params).map(|r| r.kind), Some("get".into()));
    }

    #[test]
    fn given_urls_should_take_their_origin() {
        assert_eq!(origin_of("https://a.b:8443/x?y#z"), "https://a.b:8443");
        assert_eq!(origin_of("https://a.b"), "https://a.b");
        assert_eq!(origin_of("http://a.b?q"), "http://a.b");
        assert_eq!(origin_of("about:blank"), "about:blank");
    }
}
