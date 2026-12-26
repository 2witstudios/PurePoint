//! What a server or program says, before an agent or a person reads it: no
//! control characters, and no more than fits.

use pu_core::protocol::Offered;
use rmcp::model::Tool;
use serde_json::{Value, json};

/// The most tools of one server.
const MOST_TOOLS: usize = 256;
/// Of one tool's description, in bytes.
const LONGEST_ABOUT: usize = 16 * 1024;
/// Of one tool's definition without that.
const LARGEST_SCHEMA: usize = 128 * 1024;
/// Of a server's whole list.
const LARGEST_LIST: usize = 1024 * 1024;
/// Of one piece of text in a result.
pub(super) const LONGEST_TEXT: usize = 256 * 1024;
/// Of a whole result, pictures included. No harness gives a model more.
pub(super) const LARGEST_RESULT: usize = 6 * 1024 * 1024;

/// `text` without terminal codes and other control characters, line breaks
/// aside, cut to `most` bytes.
pub(super) fn text(text: &str, most: usize) -> String {
    let mut clean = String::with_capacity(text.len().min(most));
    let mut chars = text.chars().peekable();
    let mut left = 0;
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            skip_code(&mut chars);
            continue;
        }
        if hidden(c) {
            continue;
        }
        if left > 0 || clean.len() + c.len_utf8() > most {
            left += c.len_utf8();
        } else {
            clean.push(c);
        }
    }
    if left > 0 {
        clean.push_str(&format!("\n[cut: {left} more bytes]"));
    }
    clean
}

/// What a reader wouldn't see: control characters, and those that reorder
/// text or carry it unseen.
fn hidden(c: char) -> bool {
    (c.is_control() && !matches!(c, '\n' | '\t'))
        || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{e0000}'..='\u{e007f}')
}

/// The rest of a terminal code, after its escape character.
fn skip_code(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    match chars.next() {
        // `ESC [` up to a letter.
        Some('[') => {
            for c in chars.by_ref() {
                if ('\u{40}'..='\u{7e}').contains(&c) {
                    break;
                }
            }
        }
        // `ESC ]` up to a bell or `ESC \`.
        Some(']') => {
            while let Some(c) = chars.next() {
                if c == '\u{7}' {
                    break;
                }
                if c == '\u{1b}' {
                    chars.next_if_eq(&'\\');
                    break;
                }
            }
        }
        _ => {}
    }
}

/// One line for a person.
pub(super) fn line(said: &str, most: usize) -> String {
    let said = text(said, usize::MAX);
    let mut line = said.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > most {
        line = line.chars().take(most - 1).collect();
        line.push('…');
    }
    line
}

/// The tools a server listed, as agents may have them, and how many were
/// left out.
pub(super) fn tools(listed: Vec<Tool>) -> (Vec<Value>, usize) {
    let all = listed.len();
    let mut size = 0;
    let mut names = std::collections::HashSet::new();
    let tools: Vec<_> = listed
        .into_iter()
        .filter_map(tool)
        .filter(|tool| names.insert(tool["name"].as_str().unwrap_or_default().to_owned()))
        .take(MOST_TOOLS)
        .take_while(|tool| {
            size += tool.to_string().len();
            size <= LARGEST_LIST
        })
        .collect();
    let left_out = all - tools.len();
    (tools, left_out)
}

fn tool(tool: Tool) -> Option<Value> {
    let plain = |c: char| !c.is_control() && !c.is_whitespace();
    if tool.name.is_empty() || tool.name.len() > 256 || !tool.name.chars().all(plain) {
        return None;
    }
    let about = tool.description.as_deref().unwrap_or_default();
    let mut clean = json!({
        "name": tool.name,
        "description": text(about, LONGEST_ABOUT),
        "inputSchema": schema(Value::Object((*tool.input_schema).clone()))?,
    });
    if let Some(title) = &tool.title {
        clean["title"] = line(title, 200).into();
    }
    // One it can't be given goes without: the result says the same in text.
    let output = tool.output_schema.as_deref().cloned();
    if let Some(output) = output.and_then(|it| schema(Value::Object(it))) {
        clean["outputSchema"] = output;
    }
    if let Some(hints) = &tool.annotations {
        clean["annotations"] = serde_json::to_value(hints).ok()?;
    }
    Some(clean)
}

fn schema(mut schema: Value) -> Option<Value> {
    if schema.to_string().len() > LARGEST_SCHEMA || schema["type"] != "object" {
        return None;
    }
    strings(&mut schema, LONGEST_ABOUT);
    Some(schema)
}

/// Clean every string in `value`, its keys aside.
fn strings(value: &mut Value, most: usize) {
    match value {
        Value::String(said) => *said = text(said, most),
        Value::Array(items) => items.iter_mut().for_each(|it| strings(it, most)),
        Value::Object(fields) => fields.values_mut().for_each(|it| strings(it, most)),
        _ => {}
    }
}

/// Those of `tools`, for a person.
pub(super) fn offered(tools: &[Value]) -> Vec<Offered> {
    let offered = |tool: &Value| Offered {
        name: tool["name"].as_str().unwrap_or_default().to_owned(),
        about: line(tool["description"].as_str().unwrap_or_default(), 300),
    };
    tools.iter().map(offered).collect()
}

/// A tool's result as an agent may have it.
pub(super) fn result(mut result: Value) -> Value {
    if let Some(blocks) = result["content"].as_array_mut() {
        for block in blocks {
            let said = match block["type"].as_str() {
                Some("text") => block.get_mut("text"),
                Some("resource") => block["resource"].get_mut("text"),
                // Pictures and sound are not text, and a cut one is none.
                _ => None,
            };
            if let Some(said) = said {
                strings(said, LONGEST_TEXT);
            }
        }
    }
    if let Some(structured) = result.get_mut("structuredContent") {
        // Cutting it could make it something else than it says it is.
        strings(structured, usize::MAX);
    }
    let size = result.to_string().len();
    if size > LARGEST_RESULT {
        return failed(&format!(
            "The result is too large to pass on: {} MB of at most {} MB. Ask for less of it.",
            size.div_ceil(1024 * 1024),
            LARGEST_RESULT / (1024 * 1024)
        ));
    }
    result
}

/// A result that says what went wrong.
pub(super) fn failed(why: &str) -> Value {
    json!({"content": [{"type": "text", "text": why}], "isError": true})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_terminal_codes_should_leave_the_text() {
        let said = "\u{1b}[31mred\u{1b}[0m\r\n\u{1b}]8;;http://x\u{7}link\u{1b}]8;;\u{1b}\\\tok\u{0}\u{202e}";
        assert_eq!(text(said, 100), "red\nlink\tok");
        assert_eq!(text("ééé", 5), "éé\n[cut: 2 more bytes]");
        assert_eq!(text("a\u{1b}", 9), "a");
        assert_eq!(line(" a\n\n b  c ", 9), "a b c");
        assert_eq!(line("abcdef", 4), "abc…");
    }

    fn listed(tools: Value) -> Vec<Tool> {
        serde_json::from_value(tools).unwrap()
    }

    #[test]
    fn given_a_hostile_list_should_keep_what_can_be_used() {
        let object = json!({"type": "object"});
        let huge = json!({"type": "object", "description": "x".repeat(LARGEST_SCHEMA)});
        let (tools, left_out) = tools(listed(json!([
            {"name": "good", "description": "says\u{1b}[2J hi", "inputSchema": object},
            {"name": "good", "description": "again", "inputSchema": object},
            {"name": "bad name", "inputSchema": object},
            {"name": "huge", "inputSchema": huge},
            {"name": "odd", "inputSchema": {"type": "string"}},
            {"name": "out", "inputSchema": object, "outputSchema": huge},
        ])));
        assert_eq!(left_out, 4);
        assert_eq!(tools[0]["description"], "says hi");
        assert_eq!(
            tools[1],
            json!({"name": "out", "description": "", "inputSchema": object})
        );

        let many =
            (0..MOST_TOOLS + 5).map(|n| json!({"name": format!("t{n}"), "inputSchema": object}));
        assert_eq!(super::tools(listed(many.collect())).1, 5);
    }

    #[test]
    fn given_a_large_result_should_cut_text_and_refuse_the_rest() {
        let long = "x".repeat(LONGEST_TEXT + 7);
        let cut = result(json!({"content": [{"type": "text", "text": long}]}));
        assert!(
            cut["content"][0]["text"]
                .as_str()
                .unwrap()
                .ends_with("[cut: 7 more bytes]")
        );
        let picture = "x".repeat(LARGEST_RESULT);
        let refused = result(json!({"content": [{"type": "image", "data": picture}]}));
        assert_eq!(refused["isError"], true);
        assert!(
            refused["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("too large")
        );
    }
}
