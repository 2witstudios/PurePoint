//! Turns Chromium's accessibility tree into the outline agents read.
//!
//! Each meaningful node becomes one indented line, `- role "name" [state]`.
//! Interactive elements get a `[ref=eN]` that maps to the node's backend DOM
//! id, so `click e3` and `type e5 …` can find them again. Ignored and purely
//! structural nodes (`generic`, `none`) are flattened into their parent.

use std::collections::HashMap;

use serde_json::Value;

/// Agents read the outline as text; past this the page is cut off with a note.
const MAX_LINES: usize = 3000;
const MAX_BYTES: usize = 2 * 1024 * 1024;
/// Nodes visited, printed or not: ignored and flattened nodes cost work too, and a
/// page can nest them arbitrarily deep.
const MAX_NODES: usize = 200_000;
const MAX_NAME: usize = 200;

const INTERACTIVE: &[&str] = &[
    "button",
    "checkbox",
    "combobox",
    "link",
    "listbox",
    "menuitem",
    "menuitemcheckbox",
    "menuitemradio",
    "option",
    "radio",
    "searchbox",
    "slider",
    "spinbutton",
    "switch",
    "tab",
    "textbox",
    "treeitem",
];

const FLATTENED: &[&str] = &[
    "none",
    "generic",
    "presentation",
    "InlineTextBox",
    "LineBreak",
    "LayoutTableCell",
    "LayoutTableRow",
    "LayoutTable",
];

#[derive(Debug, Default)]
pub struct Snapshot {
    pub tree: String,
    /// `eN` → backend DOM node id.
    pub refs: HashMap<String, i64>,
}

pub fn format(nodes: &[Value]) -> Snapshot {
    format_from(nodes, 1)
}

/// `format`, numbering refs from `e{first}`: a tab's snapshots continue one sequence,
/// so a ref from an earlier snapshot never names an element of a later one.
pub fn format_from(nodes: &[Value], first: usize) -> Snapshot {
    let by_id: HashMap<&str, &Value> = nodes
        .iter()
        .filter_map(|n| Some((n.get("nodeId")?.as_str()?, n)))
        .collect();
    let root = nodes
        .iter()
        .find(|n| n.get("parentId").is_none())
        .or_else(|| nodes.first());
    let mut out = Writer {
        by_id,
        first_ref: first,
        snapshot: Snapshot::default(),
        lines: 0,
        truncated: false,
    };
    if let Some(root) = root {
        out.walk(root);
    }
    if out.truncated {
        out.snapshot
            .tree
            .push_str("- … (outline truncated; scroll or use eval to read more)\n");
    }
    out.snapshot
}

struct Writer<'a> {
    by_id: HashMap<&'a str, &'a Value>,
    first_ref: usize,
    snapshot: Snapshot,
    lines: usize,
    truncated: bool,
}

impl<'a> Writer<'a> {
    /// Depth-first, in document order, with an explicit stack: the tree's depth is
    /// the page's, and must not be the daemon's call depth.
    fn walk(&mut self, root: &'a Value) {
        // (node, depth, the nearest printed ancestor's name)
        let mut stack: Vec<(&'a Value, usize, Option<&'a str>)> = vec![(root, 0, None)];
        let mut visited = 0usize;
        while let Some((node, depth, parent_name)) = stack.pop() {
            if self.truncated {
                return;
            }
            visited += 1;
            if visited > MAX_NODES {
                self.truncated = true;
                return;
            }
            let role = ax_str(node, "role");
            let name = ax_str(node, "name");
            let ignored = node.get("ignored").and_then(Value::as_bool) == Some(true);

            let printed = !ignored && self.line(node, role, name, depth, parent_name);
            let child_depth = if printed { depth + 1 } else { depth };
            let name_for_children = if printed { Some(name) } else { parent_name };

            let Some(children) = node.get("childIds").and_then(Value::as_array) else {
                continue;
            };
            // Pushed last to first, so the first child is visited next.
            for child in children.iter().rev() {
                if let Some(child) = child.as_str().and_then(|id| self.by_id.get(id)).copied() {
                    stack.push((child, child_depth, name_for_children));
                }
            }
        }
    }

    /// Writes the node's line, returning whether it printed one.
    fn line(
        &mut self,
        node: &Value,
        role: &str,
        name: &str,
        depth: usize,
        parent_name: Option<&str>,
    ) -> bool {
        let name = name.trim();
        if role.is_empty() || (FLATTENED.contains(&role) && name.is_empty()) {
            return false;
        }
        if role == "InlineTextBox" {
            return false;
        }
        let (role, name) = match role {
            "StaticText" => {
                // Text repeating its parent's accessible name adds nothing.
                if name.is_empty() || parent_name.is_some_and(|p| p.trim() == name) {
                    return false;
                }
                ("text", name)
            }
            "RootWebArea" | "WebArea" => ("document", name),
            other => (other, name),
        };
        if self.lines >= MAX_LINES || self.snapshot.tree.len() >= MAX_BYTES {
            self.truncated = true;
            return false;
        }
        self.lines += 1;

        let mut line = format!("{}- {role}", "  ".repeat(depth));
        if !name.is_empty() {
            line.push_str(&format!(" \"{}\"", clip(name)));
        }
        let value = ax_value(node);
        let value = value.trim();
        if !value.is_empty() {
            line.push_str(&format!(" value=\"{}\"", clip(value)));
        }
        for state in states(node) {
            line.push_str(&format!(" [{state}]"));
        }
        if INTERACTIVE.contains(&role)
            && let Some(backend) = node.get("backendDOMNodeId").and_then(Value::as_i64)
        {
            let reference = format!("e{}", self.first_ref + self.snapshot.refs.len());
            line.push_str(&format!(" [ref={reference}]"));
            self.snapshot.refs.insert(reference, backend);
        }
        line.push('\n');
        self.snapshot.tree.push_str(&line);
        true
    }
}

/// A node's value as text: strings as they are, numbers (sliders, spinbuttons) printed.
fn ax_value(node: &Value) -> std::borrow::Cow<'_, str> {
    match node.get("value").and_then(|v| v.get("value")) {
        Some(Value::String(s)) => std::borrow::Cow::Borrowed(s),
        Some(Value::Number(n)) => std::borrow::Cow::Owned(n.to_string()),
        _ => std::borrow::Cow::Borrowed(""),
    }
}

fn ax_str<'v>(node: &'v Value, key: &str) -> &'v str {
    node.get(key)
        .and_then(|v| v.get("value"))
        .and_then(Value::as_str)
        .unwrap_or("")
}

fn states(node: &Value) -> Vec<String> {
    let Some(properties) = node.get("properties").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for property in properties {
        let name = property.get("name").and_then(Value::as_str).unwrap_or("");
        let value = property.get("value").and_then(|v| v.get("value"));
        match (name, value) {
            ("focused" | "disabled" | "required" | "selected", Some(Value::Bool(true))) => {
                out.push(name.to_string())
            }
            ("checked" | "pressed", Some(Value::String(v))) if v == "true" || v == "mixed" => out
                .push(if v == "mixed" {
                    format!("{name}=mixed")
                } else {
                    name.to_string()
                }),
            ("checked" | "pressed", Some(Value::Bool(true))) => out.push(name.to_string()),
            ("expanded", Some(Value::Bool(b))) => out.push(format!("expanded={b}")),
            ("level", Some(Value::Number(n))) => out.push(format!("level={n}")),
            _ => {}
        }
    }
    out
}

fn clip(text: &str) -> String {
    // One pass over at most MAX_NAME + 1 characters: the rest of a long name is never
    // read. Cut first, then escape, so an escape is never split.
    let mut chars = text.chars();
    let mut out = String::with_capacity(text.len().min(MAX_NAME * 2));
    for c in chars.by_ref().take(MAX_NAME) {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(id: &str, parent: Option<&str>, role: &str, name: &str, children: &[&str]) -> Value {
        let mut n = json!({
            "nodeId": id,
            "ignored": false,
            "role": {"type": "role", "value": role},
            "name": {"type": "computedString", "value": name},
            "childIds": children,
            "backendDOMNodeId": id.parse::<i64>().unwrap() + 100,
        });
        if let Some(parent) = parent {
            n["parentId"] = json!(parent);
        }
        n
    }

    #[test]
    fn given_a_page_should_outline_it_with_refs_on_interactive_elements() {
        let nodes = vec![
            node("1", None, "RootWebArea", "Login", &["2"]),
            node("2", Some("1"), "generic", "", &["3", "4", "6"]),
            node("3", Some("2"), "heading", "Sign in", &[]),
            node("4", Some("2"), "textbox", "Email", &["5"]),
            node("5", Some("4"), "StaticText", "Email", &[]),
            node("6", Some("2"), "button", "Continue", &[]),
        ];
        let snapshot = format(&nodes);
        assert_eq!(
            snapshot.tree,
            "- document \"Login\"\n  - heading \"Sign in\"\n  - textbox \"Email\" [ref=e1]\n  - button \"Continue\" [ref=e2]\n"
        );
        assert_eq!(snapshot.refs.get("e1"), Some(&104));
        assert_eq!(snapshot.refs.get("e2"), Some(&106));
    }

    #[test]
    fn given_ignored_nodes_should_keep_their_children_at_the_parent_depth() {
        let mut ignored = node("2", Some("1"), "div", "", &["3"]);
        ignored["ignored"] = json!(true);
        let nodes = vec![
            node("1", None, "RootWebArea", "", &["2"]),
            ignored,
            node("3", Some("2"), "link", "Docs", &[]),
        ];
        assert_eq!(
            format(&nodes).tree,
            "- document\n  - link \"Docs\" [ref=e1]\n"
        );
    }

    #[test]
    fn given_values_and_states_should_show_them() {
        let mut field = node("2", Some("1"), "textbox", "Query", &[]);
        field["value"] = json!({"type": "string", "value": "rust"});
        field["properties"] = json!([
            {"name": "focused", "value": {"type": "boolean", "value": true}},
            {"name": "required", "value": {"type": "boolean", "value": false}}
        ]);
        let mut check = node("3", Some("1"), "checkbox", "Remember", &[]);
        check["properties"] =
            json!([{"name": "checked", "value": {"type": "tristate", "value": "true"}}]);
        let mut heading = node("4", Some("1"), "heading", "Title", &[]);
        heading["properties"] =
            json!([{"name": "level", "value": {"type": "integer", "value": 2}}]);
        let nodes = vec![
            node("1", None, "RootWebArea", "", &["2", "3", "4"]),
            field,
            check,
            heading,
        ];
        assert_eq!(
            format(&nodes).tree,
            "- document\n  - textbox \"Query\" value=\"rust\" [focused] [ref=e1]\n  - checkbox \"Remember\" [checked] [ref=e2]\n  - heading \"Title\" [level=2]\n"
        );
    }

    #[test]
    fn given_long_or_quoted_names_should_escape_and_clip_them() {
        let long = "x".repeat(300);
        let nodes = vec![
            node("1", None, "RootWebArea", "", &["2", "3"]),
            node("2", Some("1"), "StaticText", "say \"hi\"\nnow", &[]),
            node("3", Some("1"), "StaticText", &long, &[]),
        ];
        let tree = format(&nodes).tree;
        assert!(tree.contains("- text \"say \\\"hi\\\" now\"\n"), "{tree}");
        assert!(
            tree.contains(&format!("\"{}…\"", "x".repeat(MAX_NAME))),
            "{tree}"
        );
    }

    #[test]
    fn given_backslashes_and_numeric_values_should_escape_and_keep_them() {
        let mut slider = node("3", Some("1"), "slider", "Volume", &[]);
        slider["value"] = json!({"type": "number", "value": 7});
        let nodes = vec![
            node("1", None, "RootWebArea", "", &["2", "3"]),
            node("2", Some("1"), "StaticText", "C:\\dir", &[]),
            slider,
        ];
        let tree = format(&nodes).tree;
        assert!(tree.contains("- text \"C:\\\\dir\"\n"), "{tree}");
        assert!(
            tree.contains("- slider \"Volume\" value=\"7\" [ref=e1]"),
            "{tree}"
        );
    }

    #[test]
    fn given_a_very_deep_tree_should_outline_it_without_recursing() {
        // Far deeper than any call stack allows: generic wrappers around one button.
        let depth = 200_000;
        let mut nodes = vec![node("0", None, "RootWebArea", "", &["1"])];
        for i in 1..depth {
            let id = i.to_string();
            let parent = (i - 1).to_string();
            let child = (i + 1).to_string();
            nodes.push(node(&id, Some(&parent), "generic", "", &[child.as_str()]));
        }
        let last = depth.to_string();
        let parent = (depth - 1).to_string();
        nodes.push(node(&last, Some(&parent), "button", "Deep", &[]));
        let snapshot = format(&nodes);
        // Past the work limit the outline is cut off with a note, not a crash.
        assert!(
            snapshot.tree.starts_with("- document\n"),
            "{}",
            snapshot.tree
        );
        assert!(
            snapshot.tree.contains("outline truncated"),
            "{}",
            snapshot.tree
        );
    }

    #[test]
    fn given_long_names_in_any_script_should_cut_the_outline_at_its_most_bytes() {
        let name = "\u{1f600}".repeat(MAX_NAME);
        let ids: Vec<String> = (2..3000).map(|id| id.to_string()).collect();
        let children: Vec<&str> = ids.iter().map(String::as_str).collect();
        let mut nodes = vec![node("1", None, "RootWebArea", "", &children)];
        nodes.extend(ids.iter().map(|id| {
            let mut field = node(id, Some("1"), "textbox", &name, &[]);
            field["value"] = json!({"type": "string", "value": name});
            field
        }));

        let tree = format(&nodes).tree;

        assert!(tree.contains("outline truncated"));
        assert!(tree.len() >= MAX_BYTES, "{}", tree.len());
        assert!(tree.len() < MAX_BYTES + 4096, "{}", tree.len());
    }

    #[test]
    fn given_a_first_ref_number_should_continue_the_sequence() {
        let nodes = vec![
            node("1", None, "RootWebArea", "", &["2", "3"]),
            node("2", Some("1"), "link", "A", &[]),
            node("3", Some("1"), "button", "B", &[]),
        ];
        let snapshot = format_from(&nodes, 7);
        assert!(snapshot.tree.contains("[ref=e7]") && snapshot.tree.contains("[ref=e8]"));
        assert_eq!(snapshot.refs.get("e7"), Some(&102));
        assert!(!snapshot.refs.contains_key("e1"));
    }

    #[test]
    fn given_no_nodes_should_return_an_empty_outline() {
        let snapshot = format(&[]);
        assert!(snapshot.tree.is_empty());
        assert!(snapshot.refs.is_empty());
    }
}
