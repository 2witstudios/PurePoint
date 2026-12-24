/// Validate a resource name used for file-system paths (template, agent def, swarm def).
/// Rejects names that could escape the target directory or create hidden files.
pub fn validate_name(name: &str) -> Result<(), std::io::Error> {
    validate_name_on(name, cfg!(windows))
}

fn validate_name_on(name: &str, windows: bool) -> Result<(), std::io::Error> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "name must not be empty or whitespace-only",
        ));
    }
    if trimmed.starts_with('.') {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("name must not start with '.': {name}"),
        ));
    }
    if trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || (windows && has_windows_meaning(trimmed))
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("name contains invalid characters: {name}"),
        ));
    }
    Ok(())
}

/// Characters Windows doesn't allow in a file name, separators included.
pub const WINDOWS_RESERVED_CHARS: [char; 9] = ['/', '\\', ':', '*', '?', '"', '<', '>', '|'];

/// Whether Windows reads `name` as more than a file's name: it has a reserved
/// character, or names a device, with or without an extension.
pub fn has_windows_meaning(name: &str) -> bool {
    name.contains(WINDOWS_RESERVED_CHARS) || is_windows_device(name)
}

/// Whether Windows opens a device under this name, such as `CON` or `nul.txt`.
pub fn is_windows_device(name: &str) -> bool {
    let stem = name.split(['.', ':']).next().unwrap_or_default();
    let stem = stem.trim_end().to_ascii_uppercase();
    match stem.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" => true,
        port => port
            .strip_prefix("COM")
            .or_else(|| port.strip_prefix("LPT"))
            .is_some_and(|number| {
                let mut chars = number.chars();
                matches!(chars.next(), Some('0'..='9' | '¹' | '²' | '³')) && chars.next().is_none()
            }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_valid_name_should_succeed() {
        assert!(validate_name("my-template").is_ok());
        assert!(validate_name("code-review").is_ok());
        assert!(validate_name("test_123").is_ok());
    }

    #[test]
    fn given_path_traversal_should_reject() {
        assert!(validate_name("../evil").is_err());
        assert!(validate_name("../../etc/foo").is_err());
        assert!(validate_name("foo/../bar").is_err());
    }

    #[test]
    fn given_slash_should_reject() {
        assert!(validate_name("foo/bar").is_err());
        assert!(validate_name("foo\\bar").is_err());
    }

    #[test]
    fn given_hidden_name_should_reject() {
        assert!(validate_name(".hidden").is_err());
        assert!(validate_name(".").is_err());
        assert!(validate_name("..").is_err());
    }

    #[test]
    fn given_whitespace_padded_traversal_should_reject() {
        assert!(validate_name(" ../evil").is_err());
        assert!(validate_name("foo/../bar ").is_err());
        assert!(validate_name(" /root").is_err());
    }

    #[test]
    fn given_a_name_windows_gives_meaning_to_should_reject_it_there() {
        for name in ["a:b", "C:a", "what?", "a*", "nul", "Con.v2", "com1", "LPT³"] {
            assert!(validate_name_on(name, true).is_err(), "{name}");
            assert!(validate_name_on(name, false).is_ok(), "{name}");
        }
        for name in ["console", "com", "com10", "null", "my-template", "v1.2"] {
            assert!(validate_name_on(name, true).is_ok(), "{name}");
        }
    }

    #[test]
    fn given_empty_should_reject() {
        assert!(validate_name("").is_err());
        assert!(validate_name("   ").is_err());
        assert!(validate_name("\t").is_err());
    }
}
