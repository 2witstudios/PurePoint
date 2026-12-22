//! Google's sign-in pages.
//!
//! Google refuses to sign anyone in from a headless browser, whatever they type. The
//! daemon recognises the page as it loads, by its address, so the panes can offer the
//! sign-in window before the person enters an email.

use super::passkeys::host_of;

/// Where Google signs people in, for its own products and for "Sign in with Google".
pub const HOST: &str = "accounts.google.com";

/// Pages that ask who is signing in, or for a password: the sign-in form and the start
/// of an OAuth request.
const SIGN_IN: [&str; 8] = [
    "/signin",
    "/v3/signin",
    "/servicelogin",
    "/servicelogin2",
    "/addsession",
    "/interactivelogin",
    "/o/oauth2",
    "/login",
];

/// Steps under those paths that Google shows to someone it already knows: picking one of
/// their accounts, and agreeing to share it with a site.
const SIGNED_IN: [&str; 4] = [
    "accountchooser",
    "oauthchooseaccount",
    "consent",
    "consentsummary",
];

/// Any page of Google's account host, signed in or not.
pub fn is_account_page(url: &str) -> bool {
    host_of(url).eq_ignore_ascii_case(HOST)
}

/// A page where the person would have to sign in to Google.
pub fn is_sign_in_page(url: &str) -> bool {
    if !url.starts_with("https://") || !is_account_page(url) {
        return false;
    }
    let path = url["https://".len()..]
        .find('/')
        .map_or("", |slash| &url["https://".len() + slash..]);
    let path = path
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let under = |prefix: &str| {
        path.strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    SIGN_IN.iter().any(|prefix| under(prefix))
        && !path.split('/').any(|step| SIGNED_IN.contains(&step))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_googles_sign_in_and_oauth_pages_should_recognise_them() {
        for url in [
            "https://accounts.google.com/v3/signin/identifier?continue=https%3A%2F%2Fmail.google.com",
            "https://accounts.google.com/v3/signin/challenge/pwd?TL=x",
            "https://accounts.google.com/signin/v2/identifier",
            "https://accounts.google.com/signin/oauth/identifier?client_id=x",
            "https://accounts.google.com/ServiceLogin?service=mail",
            "https://accounts.google.com/o/oauth2/v2/auth?client_id=x&redirect_uri=y",
            "https://accounts.google.com/o/oauth2/auth",
            "https://accounts.google.com/AddSession?continue=x",
        ] {
            assert!(is_sign_in_page(url), "{url}");
        }
    }

    #[test]
    fn given_someone_already_signed_in_or_another_host_should_leave_the_page_alone() {
        for url in [
            "https://accounts.google.com/v3/signin/accountchooser?continue=x",
            "https://accounts.google.com/o/oauth2/v2/auth/oauthchooseaccount?client_id=x",
            "https://accounts.google.com/signin/oauth/consent?authuser=0",
            "https://accounts.google.com/",
            "https://accounts.google.com/signinfo",
            "https://accounts.google.com.evil.test/v3/signin/identifier",
            "https://accounts.google.com@evil.test/v3/signin/identifier",
            "https://evil.test/?u=https://accounts.google.com/v3/signin/identifier",
            "http://accounts.google.com/v3/signin/identifier",
            "https://myaccount.google.com/signin",
            "about:blank",
        ] {
            assert!(!is_sign_in_page(url), "{url}");
        }
    }
}
