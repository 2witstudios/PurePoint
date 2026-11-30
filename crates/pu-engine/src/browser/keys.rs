//! DOM key names to the fields Chromium's `Input.dispatchKeyEvent` needs.

use serde_json::{Value, json};

/// The `key`, `code`, Windows virtual key code and typed text for a DOM key name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyInfo {
    pub key: String,
    pub code: String,
    pub key_code: u32,
    pub text: Option<String>,
}

pub fn lookup(name: &str) -> KeyInfo {
    let named = |key: &str, code: &str, key_code: u32, text: Option<&str>| KeyInfo {
        key: key.to_string(),
        code: code.to_string(),
        key_code,
        text: text.map(str::to_string),
    };
    match name {
        "Enter" | "Return" => named("Enter", "Enter", 13, Some("\r")),
        "Tab" => named("Tab", "Tab", 9, None),
        "Escape" | "Esc" => named("Escape", "Escape", 27, None),
        "Backspace" => named("Backspace", "Backspace", 8, None),
        "Delete" => named("Delete", "Delete", 46, None),
        "Space" | " " => named(" ", "Space", 32, Some(" ")),
        "ArrowUp" | "Up" => named("ArrowUp", "ArrowUp", 38, None),
        "ArrowDown" | "Down" => named("ArrowDown", "ArrowDown", 40, None),
        "ArrowLeft" | "Left" => named("ArrowLeft", "ArrowLeft", 37, None),
        "ArrowRight" | "Right" => named("ArrowRight", "ArrowRight", 39, None),
        "Home" => named("Home", "Home", 36, None),
        "End" => named("End", "End", 35, None),
        "PageUp" => named("PageUp", "PageUp", 33, None),
        "PageDown" => named("PageDown", "PageDown", 34, None),
        "Shift" => named("Shift", "ShiftLeft", 16, None),
        "Control" => named("Control", "ControlLeft", 17, None),
        "Alt" => named("Alt", "AltLeft", 18, None),
        "Meta" => named("Meta", "MetaLeft", 91, None),
        other => {
            if let Some(n) = other
                .strip_prefix('F')
                .and_then(|n| n.parse::<u32>().ok())
                .filter(|n| (1..=12).contains(n))
            {
                return named(other, other, 111 + n, None);
            }
            let mut chars = other.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => {
                    let upper = c.to_ascii_uppercase();
                    let (code, key_code) = if c.is_ascii_alphabetic() {
                        (format!("Key{upper}"), upper as u32)
                    } else if c.is_ascii_digit() {
                        (format!("Digit{c}"), c as u32)
                    } else {
                        (String::new(), 0)
                    };
                    KeyInfo {
                        key: c.to_string(),
                        code,
                        key_code,
                        text: Some(c.to_string()),
                    }
                }
                _ => named(other, "", 0, None),
            }
        }
    }
}

/// The `Input.dispatchKeyEvent` params for one press or release.
pub fn key_event(down: bool, info: &KeyInfo, modifiers: u32) -> Value {
    // A key that types something is a `keyDown` with text; Chromium inserts it.
    // Ctrl/Meta chords must not type (they are shortcuts), except AltGr: Windows
    // layouts report it as Ctrl+Alt, and it types characters such as `@`.
    use super::modifiers::{ALT, CTRL, META};
    let alt_gr = modifiers & (CTRL | ALT) == CTRL | ALT && modifiers & META == 0;
    let types = down && (modifiers & (CTRL | META) == 0 || alt_gr);
    let kind = match (down, types && info.text.is_some()) {
        (true, true) => "keyDown",
        (true, false) => "rawKeyDown",
        (false, _) => "keyUp",
    };
    let mut params = json!({
        "type": kind,
        "key": info.key,
        "code": info.code,
        "windowsVirtualKeyCode": info.key_code,
        "nativeVirtualKeyCode": info.key_code,
        "modifiers": modifiers,
    });
    if kind == "keyDown"
        && let Some(text) = &info.text
    {
        params["text"] = json!(text);
        params["unmodifiedText"] = json!(text);
    }
    params
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_named_keys_should_map_to_dom_codes() {
        assert_eq!(lookup("Enter").key_code, 13);
        assert_eq!(lookup("Enter").text.as_deref(), Some("\r"));
        assert_eq!(lookup("ArrowDown").code, "ArrowDown");
        assert_eq!(lookup("Esc").key, "Escape");
        assert_eq!(lookup("F5").key_code, 116);
    }

    #[test]
    fn given_a_character_should_map_to_its_key_and_text() {
        let a = lookup("a");
        assert_eq!(
            (a.key.as_str(), a.code.as_str(), a.key_code),
            ("a", "KeyA", 65)
        );
        assert_eq!(a.text.as_deref(), Some("a"));
        assert_eq!(lookup("7").code, "Digit7");
        assert_eq!(lookup("/").text.as_deref(), Some("/"));
    }

    #[test]
    fn given_a_typing_key_down_should_carry_text() {
        let params = key_event(true, &lookup("a"), 0);
        assert_eq!(params["type"], "keyDown");
        assert_eq!(params["text"], "a");
    }

    #[test]
    fn given_altgr_text_should_type_it() {
        use super::super::modifiers::{ALT, CTRL};
        let mut at = lookup("q");
        at.text = Some("@".into());
        let params = key_event(true, &at, CTRL | ALT);
        assert_eq!(params["type"], "keyDown");
        assert_eq!(params["text"], "@");
    }

    #[test]
    fn given_a_shortcut_or_release_should_not_type() {
        let chord = key_event(true, &lookup("a"), super::super::modifiers::META);
        assert_eq!(chord["type"], "rawKeyDown");
        assert!(chord.get("text").is_none());
        let up = key_event(false, &lookup("a"), 0);
        assert_eq!(up["type"], "keyUp");
        assert!(up.get("text").is_none());
        assert_eq!(key_event(true, &lookup("Tab"), 0)["type"], "rawKeyDown");
    }
}
