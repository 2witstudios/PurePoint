//! RFC 8785 (JCS) canonical JSON, for the bytes the mesh root signs (C19).
//!
//! Numbers are limited to integers of magnitude at most 2^53 − 1, the range
//! in which a JSON number has one canonical form; anything else (a fraction,
//! an exponent, a larger integer) is refused, so a policy that would sign
//! ambiguously fails closed instead.

use serde_json::Value;

/// The largest integer magnitude JCS can carry exactly (2^53 − 1).
pub const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JcsError {
    #[error("number {0} has no canonical form: only integers within ±(2^53 - 1) are allowed")]
    Number(String),
}

/// The canonical bytes of `value`.
pub fn canonicalize(value: &Value) -> Result<Vec<u8>, JcsError> {
    let mut out = Vec::new();
    write(value, &mut out)?;
    Ok(out)
}

fn write(value: &Value, out: &mut Vec<u8>) -> Result<(), JcsError> {
    match value {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(true) => out.extend_from_slice(b"true"),
        Value::Bool(false) => out.extend_from_slice(b"false"),
        Value::Number(number) => {
            let text = if let Some(n) = number.as_u64().filter(|n| *n <= MAX_SAFE_INTEGER) {
                n.to_string()
            } else if let Some(n) = number
                .as_i64()
                .filter(|n| n.unsigned_abs() <= MAX_SAFE_INTEGER)
            {
                n.to_string()
            } else {
                return Err(JcsError::Number(number.to_string()));
            };
            out.extend_from_slice(text.as_bytes());
        }
        Value::String(text) => write_string(text, out),
        Value::Array(items) => {
            out.push(b'[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write(item, out)?;
            }
            out.push(b']');
        }
        Value::Object(map) => {
            // Members sorted by their names' UTF-16 code units.
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
            out.push(b'{');
            for (i, (name, item)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_string(name, out);
                out.push(b':');
                write(item, out)?;
            }
            out.push(b'}');
        }
    }
    Ok(())
}

fn write_string(text: &str, out: &mut Vec<u8>) {
    out.push(b'"');
    for ch in text.chars() {
        match ch {
            '"' => out.extend_from_slice(b"\\\""),
            '\\' => out.extend_from_slice(b"\\\\"),
            '\u{8}' => out.extend_from_slice(b"\\b"),
            '\u{c}' => out.extend_from_slice(b"\\f"),
            '\n' => out.extend_from_slice(b"\\n"),
            '\r' => out.extend_from_slice(b"\\r"),
            '\t' => out.extend_from_slice(b"\\t"),
            c if (c as u32) < 0x20 => {
                out.extend_from_slice(format!("\\u{:04x}", c as u32).as_bytes());
            }
            c => {
                let mut buf = [0; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
        }
    }
    out.push(b'"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn jcs(value: Value) -> String {
        String::from_utf8(canonicalize(&value).unwrap()).unwrap()
    }

    #[test]
    fn given_members_out_of_order_should_sort_them_by_utf16_code_units() {
        // RFC 8785 §3.2.3: the sorting example (non-numeric members).
        let canonical = jcs(serde_json::from_str(
            r#"{"\u20ac": 1, "\r": 2, "\ufb33": 3, "1": 4, "\ud83d\ude00": 5, "\u0080": 6, "\u00f6": 7}"#,
        )
        .unwrap());
        assert_eq!(
            canonical,
            "{\"\\r\":2,\"1\":4,\"\u{80}\":6,\"\u{f6}\":7,\"\u{20ac}\":1,\"\u{1f600}\":5,\"\u{fb33}\":3}"
        );
    }

    #[test]
    fn given_strings_should_escape_only_what_jcs_escapes() {
        // RFC 8785 §3.2.2.2.
        assert_eq!(
            jcs(json!("\u{20ac}$\u{f}\nA'B\"\\\\\"/")),
            "\"\u{20ac}$\\u000f\\nA'B\\\"\\\\\\\\\\\"/\""
        );
        assert_eq!(
            jcs(json!("\u{8}\u{c}\r\t\u{1f}")),
            "\"\\b\\f\\r\\t\\u001f\""
        );
    }

    #[test]
    fn given_a_nested_value_should_drop_whitespace_and_keep_array_order() {
        assert_eq!(
            jcs(json!({"b": [3, {"z": null, "a": true}], "a": false, "c": -7})),
            r#"{"a":false,"b":[3,{"a":true,"z":null}],"c":-7}"#
        );
    }

    #[test]
    fn given_numbers_outside_the_safe_integer_range_should_refuse_them() {
        assert_eq!(jcs(json!(MAX_SAFE_INTEGER)), "9007199254740991");
        assert_eq!(jcs(json!(-(MAX_SAFE_INTEGER as i64))), "-9007199254740991");
        assert!(canonicalize(&json!(MAX_SAFE_INTEGER + 1)).is_err());
        assert!(canonicalize(&json!(1.5)).is_err());
        assert!(canonicalize(&json!({"v": [u64::MAX]})).is_err());
    }
}
