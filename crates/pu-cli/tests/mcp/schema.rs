//! MCP's own schemas, to check what the server sends. The files are copies
//! of `schema/<version>/schema.json` in the specification's repository.

use serde_json::{Value, json};

fn official(version: &str) -> Value {
    let text = match version {
        "2025-06-18" => include_str!("../fixtures/mcp/schema-2025-06-18.json"),
        "2025-11-25" => include_str!("../fixtures/mcp/schema-2025-11-25.json"),
        "2026-07-28" => include_str!("../fixtures/mcp/schema-2026-07-28.json"),
        other => panic!("no schema for {other}"),
    };
    serde_json::from_str(text).unwrap()
}

/// Check `value` against the definition `name`.
fn matches(version: &str, name: &str, value: &Value) {
    let mut schema = official(version);
    let definitions = match schema.get("$defs") {
        Some(_) => "$defs",
        None => "definitions",
    };
    assert!(
        schema[definitions].get(name).is_some(),
        "no {name} in {version}"
    );
    schema["$ref"] = json!(format!("#/{definitions}/{name}"));
    let schema = jsonschema::validator_for(&schema).unwrap();
    let wrong: Vec<_> = schema
        .iter_errors(value)
        .map(|error| error.to_string())
        .collect();
    assert!(wrong.is_empty(), "{version} {name}: {wrong:?} in {value:#}");
}

/// Check the answer to a request for `method`.
pub fn check(version: &str, method: &str, answer: &Value) {
    let newest = version == "2026-07-28";
    if answer.get("error").is_some() {
        let name = match version {
            "2025-06-18" => "JSONRPCError",
            _ => "JSONRPCErrorResponse",
        };
        return matches(version, name, answer);
    }
    let name = match method {
        "initialize" => "InitializeResult",
        "server/discover" => "DiscoverResult",
        "tools/list" => "ListToolsResult",
        // Older clients never see one, and their schema has none.
        "tools/call" if answer["result"]["resultType"] == "input_required" => "InputRequiredResult",
        "tools/call" => "CallToolResult",
        other => panic!("no definition for the result of {other}"),
    };
    matches(version, name, &answer["result"]);
    let name = if newest || version == "2025-11-25" {
        "JSONRPCResultResponse"
    } else {
        "JSONRPCResponse"
    };
    matches(version, name, answer);
}

pub fn check_progress(version: &str, note: &Value) {
    matches(version, "ProgressNotification", note);
}

/// Whether `schema` is a valid schema itself.
pub fn check_input(schema: &Value) {
    if let Err(error) = jsonschema::draft202012::meta::validate(schema) {
        panic!("{error} in {schema:#}");
    }
}
