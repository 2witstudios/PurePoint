//! Keys by their place on a US keyboard (DOM `KeyboardEvent.code`), as each platform
//! numbers them, and what they type.

/// A key: its DOM code, USB HID usage, Linux input code (which Android takes), and what it
/// types alone and with Shift.
struct Key(&'static str, u32, u32, Option<(char, char)>);

const fn types(code: &'static str, hid: u32, linux: u32, plain: char, shifted: char) -> Key {
    Key(code, hid, linux, Some((plain, shifted)))
}

const fn named(code: &'static str, hid: u32, linux: u32) -> Key {
    Key(code, hid, linux, None)
}

const KEYS: &[Key] = &[
    types("KeyA", 0x04, 30, 'a', 'A'),
    types("KeyB", 0x05, 48, 'b', 'B'),
    types("KeyC", 0x06, 46, 'c', 'C'),
    types("KeyD", 0x07, 32, 'd', 'D'),
    types("KeyE", 0x08, 18, 'e', 'E'),
    types("KeyF", 0x09, 33, 'f', 'F'),
    types("KeyG", 0x0a, 34, 'g', 'G'),
    types("KeyH", 0x0b, 35, 'h', 'H'),
    types("KeyI", 0x0c, 23, 'i', 'I'),
    types("KeyJ", 0x0d, 36, 'j', 'J'),
    types("KeyK", 0x0e, 37, 'k', 'K'),
    types("KeyL", 0x0f, 38, 'l', 'L'),
    types("KeyM", 0x10, 50, 'm', 'M'),
    types("KeyN", 0x11, 49, 'n', 'N'),
    types("KeyO", 0x12, 24, 'o', 'O'),
    types("KeyP", 0x13, 25, 'p', 'P'),
    types("KeyQ", 0x14, 16, 'q', 'Q'),
    types("KeyR", 0x15, 19, 'r', 'R'),
    types("KeyS", 0x16, 31, 's', 'S'),
    types("KeyT", 0x17, 20, 't', 'T'),
    types("KeyU", 0x18, 22, 'u', 'U'),
    types("KeyV", 0x19, 47, 'v', 'V'),
    types("KeyW", 0x1a, 17, 'w', 'W'),
    types("KeyX", 0x1b, 45, 'x', 'X'),
    types("KeyY", 0x1c, 21, 'y', 'Y'),
    types("KeyZ", 0x1d, 44, 'z', 'Z'),
    types("Digit1", 0x1e, 2, '1', '!'),
    types("Digit2", 0x1f, 3, '2', '@'),
    types("Digit3", 0x20, 4, '3', '#'),
    types("Digit4", 0x21, 5, '4', '$'),
    types("Digit5", 0x22, 6, '5', '%'),
    types("Digit6", 0x23, 7, '6', '^'),
    types("Digit7", 0x24, 8, '7', '&'),
    types("Digit8", 0x25, 9, '8', '*'),
    types("Digit9", 0x26, 10, '9', '('),
    types("Digit0", 0x27, 11, '0', ')'),
    types("Space", 0x2c, 57, ' ', ' '),
    types("Minus", 0x2d, 12, '-', '_'),
    types("Equal", 0x2e, 13, '=', '+'),
    types("BracketLeft", 0x2f, 26, '[', '{'),
    types("BracketRight", 0x30, 27, ']', '}'),
    types("Backslash", 0x31, 43, '\\', '|'),
    types("Semicolon", 0x33, 39, ';', ':'),
    types("Quote", 0x34, 40, '\'', '"'),
    types("Backquote", 0x35, 41, '`', '~'),
    types("Comma", 0x36, 51, ',', '<'),
    types("Period", 0x37, 52, '.', '>'),
    types("Slash", 0x38, 53, '/', '?'),
    named("Enter", 0x28, 28),
    named("Escape", 0x29, 1),
    named("Backspace", 0x2a, 14),
    named("Tab", 0x2b, 15),
    named("CapsLock", 0x39, 58),
    named("Home", 0x4a, 102),
    named("PageUp", 0x4b, 104),
    named("Delete", 0x4c, 111),
    named("End", 0x4d, 107),
    named("PageDown", 0x4e, 109),
    named("ArrowRight", 0x4f, 106),
    named("ArrowLeft", 0x50, 105),
    named("ArrowDown", 0x51, 108),
    named("ArrowUp", 0x52, 103),
    named("NumpadEnter", 0x58, 96),
    named("ControlLeft", 0xe0, 29),
    named("ShiftLeft", 0xe1, 42),
    named("AltLeft", 0xe2, 56),
    named("MetaLeft", 0xe3, 125),
    named("ControlRight", 0xe4, 97),
    named("ShiftRight", 0xe5, 54),
    named("AltRight", 0xe6, 100),
    named("MetaRight", 0xe7, 126),
];

fn key(code: &str) -> Option<&'static Key> {
    KEYS.iter().find(|key| key.0 == code)
}

pub fn hid_usage(code: &str) -> Option<u32> {
    key(code).map(|key| key.1)
}

pub fn linux_code(code: &str) -> Option<u32> {
    key(code).map(|key| key.2)
}

/// The code of the key that types `typed`, and whether with Shift.
pub fn stroke(typed: char) -> Option<(&'static str, bool)> {
    match typed {
        '\n' => return Some(("Enter", false)),
        '\t' => return Some(("Tab", false)),
        _ => {}
    }
    KEYS.iter().find_map(|Key(code, _, _, typing)| {
        let (plain, shifted) = (*typing)?;
        (typed == plain || typed == shifted).then_some((*code, typed != plain))
    })
}

/// How far apart typed characters are sent, so an app keeps up.
pub const PACE: std::time::Duration = std::time::Duration::from_millis(8);

/// Whether keys can type all of `text`.
pub fn can_type(text: &str) -> bool {
    text.chars().all(|typed| stroke(typed).is_some())
}

/// The key an agent calls `name`: a DOM `key` ("Enter", "ArrowDown", "a", "?").
pub fn called(name: &str) -> Option<(&'static str, bool)> {
    let mut chars = name.chars();
    if let (Some(typed), None) = (chars.next(), chars.next()) {
        return stroke(typed);
    }
    let code = match name {
        "Return" => "Enter",
        "Esc" => "Escape",
        "Up" => "ArrowUp",
        "Down" => "ArrowDown",
        "Left" => "ArrowLeft",
        "Right" => "ArrowRight",
        other => other,
    };
    KEYS.iter()
        .find(|key| key.0 == code)
        .map(|key| (key.0, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_what_an_agent_calls_a_key_should_find_it() {
        assert_eq!(called("Enter"), Some(("Enter", false)));
        assert_eq!(called("Esc"), Some(("Escape", false)));
        assert_eq!(called("a"), Some(("KeyA", false)));
        assert_eq!(called("A"), Some(("KeyA", true)));
        assert_eq!(called("?"), Some(("Slash", true)));
        assert_eq!(called(" "), Some(("Space", false)));
        assert_eq!(called("é"), None);
        assert_eq!(called("Hyper"), None);
    }

    #[test]
    fn given_every_printable_ascii_character_should_have_a_stroke() {
        for typed in ' '..='~' {
            assert!(stroke(typed).is_some(), "{typed:?}");
        }
    }

    #[test]
    fn given_the_table_should_name_each_key_once() {
        let codes: std::collections::HashSet<_> = KEYS.iter().map(|key| key.0).collect();
        let usages: std::collections::HashSet<_> = KEYS.iter().map(|key| key.1).collect();
        let linux: std::collections::HashSet<_> = KEYS.iter().map(|key| key.2).collect();
        assert_eq!((codes.len(), usages.len()), (KEYS.len(), KEYS.len()));
        assert_eq!(linux.len(), KEYS.len());
    }
}
