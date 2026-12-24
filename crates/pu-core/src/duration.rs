//! Durations as people write them in settings and on the command line.

use std::time::Duration;

/// The longest a person can ask for.
const LONGEST: Duration = Duration::from_secs(24 * 60 * 60);

/// Parse `90s`, `10m` or `1h`: a whole number, at least a second and at most
/// a day.
pub fn parse(text: &str) -> Result<Duration, String> {
    let text = text.trim();
    let unit = match text.chars().last() {
        Some('s') => 1,
        Some('m') => 60,
        Some('h') => 60 * 60,
        _ => 0,
    };
    let number = text.trim_end_matches(['s', 'm', 'h']);
    let seconds = (number.len() + 1 == text.len() && number.bytes().all(|b| b.is_ascii_digit()))
        .then(|| number.parse::<u64>().ok()?.checked_mul(unit))
        .flatten()
        .filter(|seconds| *seconds > 0)
        .ok_or_else(|| format!("`{text}` is not a time like 90s, 10m or 1h"))?;
    let duration = Duration::from_secs(seconds);
    if duration > LONGEST {
        return Err(format!("`{text}` is longer than a day"));
    }
    Ok(duration)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_number_and_a_unit_should_parse_it() {
        assert_eq!(parse("90s"), Ok(Duration::from_secs(90)));
        assert_eq!(parse(" 10m "), Ok(Duration::from_secs(600)));
        assert_eq!(parse("24h"), Ok(Duration::from_secs(86_400)));
    }

    #[test]
    fn given_anything_else_should_say_what_a_time_looks_like() {
        for text in [
            "", "m", "10", "0s", "-1m", "+1m", "1.5h", "10 m", "1hm", "5d", "é",
        ] {
            let error = parse(text).unwrap_err();
            assert!(error.contains("90s, 10m or 1h"), "{text}: {error}");
        }
        assert!(parse("25h").unwrap_err().contains("longer than a day"));
        assert!(parse("99999999999999999999h").is_err());
        assert!(parse("9999999999999999999h").is_err());
    }
}
