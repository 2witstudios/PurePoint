//! Keys by their place on a US keyboard (DOM `KeyboardEvent.code`), as each platform
//! numbers them, and what they type.

/// A key: its DOM code, USB HID usage, Android key code, and what it types alone and
/// with Shift.
#[allow(dead_code)] // Android's code, until its driver lands (SIM-19).
struct Key(&'static str, u32, u32, Option<(char, char)>);

const fn types(code: &'static str, hid: u32, android: u32, plain: char, shifted: char) -> Key {
    Key(code, hid, android, Some((plain, shifted)))
}

const fn named(code: &'static str, hid: u32, android: u32) -> Key {
    Key(code, hid, android, None)
}

const KEYS: &[Key] = &[
    types("KeyA", 0x04, 29, 'a', 'A'),
    types("KeyB", 0x05, 30, 'b', 'B'),
    types("KeyC", 0x06, 31, 'c', 'C'),
    types("KeyD", 0x07, 32, 'd', 'D'),
    types("KeyE", 0x08, 33, 'e', 'E'),
    types("KeyF", 0x09, 34, 'f', 'F'),
    types("KeyG", 0x0a, 35, 'g', 'G'),
    types("KeyH", 0x0b, 36, 'h', 'H'),
    types("KeyI", 0x0c, 37, 'i', 'I'),
    types("KeyJ", 0x0d, 38, 'j', 'J'),
    types("KeyK", 0x0e, 39, 'k', 'K'),
    types("KeyL", 0x0f, 40, 'l', 'L'),
    types("KeyM", 0x10, 41, 'm', 'M'),
    types("KeyN", 0x11, 42, 'n', 'N'),
    types("KeyO", 0x12, 43, 'o', 'O'),
    types("KeyP", 0x13, 44, 'p', 'P'),
    types("KeyQ", 0x14, 45, 'q', 'Q'),
    types("KeyR", 0x15, 46, 'r', 'R'),
    types("KeyS", 0x16, 47, 's', 'S'),
    types("KeyT", 0x17, 48, 't', 'T'),
    types("KeyU", 0x18, 49, 'u', 'U'),
    types("KeyV", 0x19, 50, 'v', 'V'),
    types("KeyW", 0x1a, 51, 'w', 'W'),
    types("KeyX", 0x1b, 52, 'x', 'X'),
    types("KeyY", 0x1c, 53, 'y', 'Y'),
    types("KeyZ", 0x1d, 54, 'z', 'Z'),
    types("Digit1", 0x1e, 8, '1', '!'),
    types("Digit2", 0x1f, 9, '2', '@'),
    types("Digit3", 0x20, 10, '3', '#'),
    types("Digit4", 0x21, 11, '4', '$'),
    types("Digit5", 0x22, 12, '5', '%'),
    types("Digit6", 0x23, 13, '6', '^'),
    types("Digit7", 0x24, 14, '7', '&'),
    types("Digit8", 0x25, 15, '8', '*'),
    types("Digit9", 0x26, 16, '9', '('),
    types("Digit0", 0x27, 7, '0', ')'),
    types("Space", 0x2c, 62, ' ', ' '),
    types("Minus", 0x2d, 69, '-', '_'),
    types("Equal", 0x2e, 70, '=', '+'),
    types("BracketLeft", 0x2f, 71, '[', '{'),
    types("BracketRight", 0x30, 72, ']', '}'),
    types("Backslash", 0x31, 73, '\\', '|'),
    types("Semicolon", 0x33, 74, ';', ':'),
    types("Quote", 0x34, 75, '\'', '"'),
    types("Backquote", 0x35, 68, '`', '~'),
    types("Comma", 0x36, 55, ',', '<'),
    types("Period", 0x37, 56, '.', '>'),
    types("Slash", 0x38, 76, '/', '?'),
    named("Enter", 0x28, 66),
    named("Escape", 0x29, 111),
    named("Backspace", 0x2a, 67),
    named("Tab", 0x2b, 61),
    named("CapsLock", 0x39, 115),
    named("Home", 0x4a, 122),
    named("PageUp", 0x4b, 92),
    named("Delete", 0x4c, 112),
    named("End", 0x4d, 123),
    named("PageDown", 0x4e, 93),
    named("ArrowRight", 0x4f, 22),
    named("ArrowLeft", 0x50, 21),
    named("ArrowDown", 0x51, 20),
    named("ArrowUp", 0x52, 19),
    named("NumpadEnter", 0x58, 160),
    named("ControlLeft", 0xe0, 113),
    named("ShiftLeft", 0xe1, 59),
    named("AltLeft", 0xe2, 57),
    named("MetaLeft", 0xe3, 117),
    named("ControlRight", 0xe4, 114),
    named("ShiftRight", 0xe5, 60),
    named("AltRight", 0xe6, 58),
    named("MetaRight", 0xe7, 118),
];

fn key(code: &str) -> Option<&'static Key> {
    KEYS.iter().find(|key| key.0 == code)
}

pub fn hid_usage(code: &str) -> Option<u32> {
    key(code).map(|key| key.1)
}

/// The code of the key that types `typed`, and whether with Shift.
pub fn stroke(typed: char) -> Option<(&'static str, bool)> {
    KEYS.iter().find_map(|Key(code, _, _, typing)| {
        let (plain, shifted) = (*typing)?;
        (typed == plain || typed == shifted).then_some((*code, typed != plain))
    })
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
        assert_eq!((codes.len(), usages.len()), (KEYS.len(), KEYS.len()));
    }
}
