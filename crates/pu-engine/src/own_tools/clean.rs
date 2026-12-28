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
    let mut left = 0;
    for (_, c) in shown(text) {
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

/// What of `text` a reader sees, and where in it each character is.
pub(super) fn shown(text: &str) -> impl Iterator<Item = (usize, char)> {
    let mut chars = text.char_indices().peekable();
    std::iter::from_fn(move || {
        loop {
            match chars.next()? {
                (_, '\u{1b}') => skip_code(&mut chars),
                (_, c) if hidden(c) => {}
                it => return Some(it),
            }
        }
    })
}

/// What a reader wouldn't see: control characters, and those that reorder
/// text or carry it unseen.
pub(super) fn hidden(c: char) -> bool {
    (c.is_control() && !matches!(c, '\n' | '\t'))
        || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{e0000}'..='\u{e007f}')
}

/// The rest of a terminal code, after its escape character.
fn skip_code(chars: &mut std::iter::Peekable<std::str::CharIndices<'_>>) {
    match chars.next().map(|(_, c)| c) {
        // `ESC [` up to a letter.
        Some('[') => {
            for (_, c) in chars.by_ref() {
                if ('\u{40}'..='\u{7e}').contains(&c) {
                    break;
                }
            }
        }
        // `ESC ]` up to a bell or `ESC \`.
        Some(']') => {
            while let Some((_, c)) = chars.next() {
                if c == '\u{7}' {
                    break;
                }
                if c == '\u{1b}' {
                    chars.next_if(|(_, c)| *c == '\\');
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
        let mut hints = serde_json::to_value(hints).ok()?;
        strings(&mut hints, 200);
        clean["annotations"] = hints;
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

/// Clean every string in `value`, its keys aside. Pictures and sound are not
/// text, and a cut one is none.
fn strings(value: &mut Value, most: usize) {
    match value {
        Value::String(said) => *said = text(said, most),
        Value::Array(items) => items.iter_mut().for_each(|it| strings(it, most)),
        Value::Object(fields) => {
            // Of a picture or sound, and of a file that is no text.
            let kind = fields.get("type").and_then(Value::as_str);
            let is_media = matches!(kind, Some("image" | "audio"));
            for (name, it) in fields {
                let is_bytes = is_media && name == "data" || name == "blob";
                if !(is_bytes && it.is_string()) {
                    strings(it, most);
                }
            }
        }
        _ => {}
    }
}

/// Whether every answer or tool can have a field of this name, so that it says
/// nothing of a secret. A client looks for it: it has to stay. Only those that
/// are long enough to be one.
pub(super) fn is_of_protocol(name: &str) -> bool {
    const NAMES: [&str; 36] = [
        "_meta",
        "additionalProperties",
        "annotations",
        "audience",
        "content",
        "default",
        "description",
        "destructiveHint",
        "elicitationId",
        "enumNames",
        "execution",
        "format",
        "idempotentHint",
        "inputRequests",
        "inputSchema",
        "isError",
        "lastModified",
        "maxLength",
        "maximum",
        "message",
        "method",
        "mimeType",
        "minLength",
        "minimum",
        "openWorldHint",
        "outputSchema",
        "params",
        "priority",
        "properties",
        "readOnlyHint",
        "requestState",
        "requestedSchema",
        "required",
        "resource",
        "resultType",
        "structuredContent",
    ];
    NAMES.contains(&name) || name == super::computer::USED
}

/// What a server asks the person, saying that it is `who` that asks; `None`
/// for what they can't be asked, or can't be shown for what it is.
pub(super) fn question(mut asks: Value, who: &str) -> Option<Value> {
    if asks["method"] != "elicitation/create" {
        return None;
    }
    let params = asks.get_mut("params")?;
    let is_plain = |said: &str| !said.chars().any(hidden);
    let url = params["url"].as_str().unwrap_or_default();
    let mut fields = params["requestedSchema"]["properties"]
        .as_object()
        .into_iter()
        .flat_map(|all| all.keys());
    if !is_plain(url) || !fields.all(|name| is_plain(name)) {
        return None;
    }
    strings(params, 4000);
    let said = params["message"].as_str().unwrap_or_default();
    params["message"] = format!("{who} asks: {said}").into();
    Some(asks)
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
    if let Some(meta) = result["_meta"].as_object_mut() {
        meta.remove(super::computer::USED);
    }
    if let Some(blocks) = result["content"].as_array_mut() {
        for block in blocks {
            strings(block, LONGEST_TEXT);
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
    fn given_a_question_should_show_what_it_says_or_not_ask_it() {
        let ask = |params: Value| {
            question(
                json!({"method": "elicitation/create", "params": params}),
                "it",
            )
        };
        let field = json!({"one": {"type": "string", "title": "O\u{202e}ne"}});
        let schema = json!({"type": "object", "properties": field});
        let asked = ask(json!({"message": "W\u{1b}[2Jho?", "requestedSchema": schema})).unwrap();
        assert_eq!(asked["params"]["message"], "it asks: Who?");
        let shown = &asked["params"]["requestedSchema"]["properties"]["one"];
        assert_eq!(shown["title"], "One");
        let schema = json!({"type": "object", "properties": {"\u{202e}one": {}}});
        assert!(ask(json!({"message": "Who?", "requestedSchema": schema})).is_none());
        assert!(ask(json!({"message": "Go", "url": "https://x\u{202e}.com"})).is_none());
        assert!(question(json!({"method": "roots/list"}), "it").is_none());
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
        let sound =
            json!({"type": "audio", "mimeType": "audio/wav", "data": "x".repeat(LONGEST_TEXT + 7)});
        let kept = result(json!({"content": [sound]}));
        assert_eq!(kept["content"][0], sound);
        let link = json!({"type": "resource_link", "uri": "x://y", "name": "a\u{202e}b"});
        let shown = result(json!({"content": [link]}));
        assert_eq!(shown["content"][0]["name"], "ab");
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
