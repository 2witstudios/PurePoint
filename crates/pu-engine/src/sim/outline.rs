//! The outline of a screen as agents read it, and finding again what they point at.

use std::fmt::Write as _;

use pu_core::protocol::{SimElement, SimTarget};

use super::seams::{Node, Rect};
use super::{SimError, SimResult};

/// An element an agent was shown, under the ref it was given.
#[derive(Debug, Clone, PartialEq)]
pub struct Shown {
    pub name: String,
    pub node: Node,
}

/// Text in an outline is kept to one line, and to this many characters.
const TEXT_LIMIT: usize = 200;

fn one_line(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(TEXT_LIMIT) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

/// On one line, in quotes, and as it is written in any language.
fn quoted(text: &str) -> String {
    serde_json::Value::from(one_line(text)).to_string()
}

/// The nodes worth a line: what can be read or used, each said once. Apps repeat
/// themselves: a button holds a text and an image of the same name, inside containers
/// that carry it too.
fn worth(nodes: &[Node]) -> Vec<&Node> {
    let named = |node: &Node| !node.label.is_empty() || !node.value.is_empty();
    let mut kept: Vec<&Node> = Vec::new();
    // The kept nodes the next one is inside.
    let mut above: Vec<&Node> = Vec::new();
    for (at, node) in nodes.iter().enumerate() {
        while above.last().is_some_and(|outer| outer.depth >= node.depth) {
            above.pop();
        }
        let wraps_itself = || {
            let inside = nodes[at + 1..].iter();
            inside
                .take_while(|inner| inner.depth > node.depth)
                .any(|inner| inner.label == node.label && inner.kind != "text")
        };
        let said = |outer: &&Node| {
            let says = |text: &str| outer.label.contains(text) || outer.value.contains(text);
            let same = says(&node.label) || (node.kind == "image" && outer.kind == "button");
            // A value alone, or one the outer node does not have, is news.
            same && (node.value.is_empty() || !node.label.is_empty() && says(&node.value))
        };
        let idle = match node.kind.as_str() {
            "other" | "application" => {
                !named(node) && node.identifier.is_empty()
                    || node.label.contains("scroll bar")
                    || !node.label.is_empty() && wraps_itself()
            }
            "text" | "image" => !named(node) || above.last().is_some_and(said),
            _ => !named(node) && node.identifier.is_empty(),
        };
        let twice = kept.iter().rev().take(8).any(|other| {
            other.kind == node.kind
                && other.label == node.label
                && other.value == node.value
                && other.rect == node.rect
                && !node.label.is_empty()
        });
        if !idle && !twice {
            kept.push(node);
            above.push(node);
        }
    }
    kept
}

/// The outline of `nodes`, refs numbered from `first`.
pub fn render(nodes: &[Node], first: u64) -> (String, Vec<Shown>) {
    let mut tree = String::new();
    let mut shown = Vec::new();
    // The depths of the lines the next one may be inside.
    let mut above: Vec<usize> = Vec::new();
    for node in worth(nodes) {
        while above.last().is_some_and(|depth| *depth >= node.depth) {
            above.pop();
        }
        let name = format!("e{}", first + shown.len() as u64);
        let _ = write!(tree, "{}- {}", "  ".repeat(above.len()), node.kind);
        if !node.label.is_empty() {
            let _ = write!(tree, " {}", quoted(&node.label));
        } else if !node.identifier.is_empty() {
            let _ = write!(tree, " id={}", quoted(&node.identifier));
        }
        if !node.value.is_empty() && node.value != node.label {
            let _ = write!(tree, " value={}", quoted(&node.value));
            if node.maybe_hint {
                tree.push_str(" (maybe its hint)");
            }
        }
        if !node.enabled {
            tree.push_str(" (disabled)");
        }
        let _ = writeln!(tree, " [ref={name}]");
        above.push(node.depth);
        shown.push(Shown {
            name,
            node: node.clone(),
        });
    }
    (tree, shown)
}

fn stale(element: &str) -> SimError {
    SimError::new(
        "SIM_STALE_REF",
        format!("{element} is not on the screen any more; take a new snapshot"),
    )
}

/// Refuses a ref that is not from the latest outline, before looking at the screen.
pub fn known<'a>(target: &SimTarget, shown: &'a [Shown]) -> SimResult<Option<&'a Shown>> {
    let SimTarget::Ref { element } = target else {
        return Ok(None);
    };
    let name = element.trim_start_matches('@');
    shown
        .iter()
        .find(|shown| shown.name == name)
        .map(Some)
        .ok_or_else(|| stale(name))
}

/// The element that was `seen`, among those on the screen `now`.
pub fn again<'a>(seen: &Node, now: &'a [Node]) -> Option<&'a Node> {
    // Its value may have changed since (a switch, a field), its place too (a list that
    // scrolled): what it is called has not. Of several, the nearest.
    let distance = |node: &Node| {
        let ((x, y), (was_x, was_y)) = (node.rect.centre(), seen.rect.centre());
        (x - was_x).hypot(y - was_y)
    };
    now.iter()
        .filter(|node| {
            node.kind == seen.kind && node.label == seen.label && node.identifier == seen.identifier
        })
        .min_by(|a, b| distance(a).total_cmp(&distance(b)))
}

/// Whether a field that reads `value` may hold `text`: a field may format what it is given,
/// or show dots for it.
pub fn may_hold(value: &str, text: &str) -> bool {
    let plain = |text: &str| -> String { text.chars().filter(|c| c.is_alphanumeric()).collect() };
    let (read, text) = (plain(value), plain(text));
    !value.is_empty() && (read.is_empty() || text.is_empty() || read.contains(&text))
}

/// Whether a field that reads `value` holds only some of what was typed as `text`: all it
/// has is from there, in order, and more was typed. One that hides or cuts what it shows, or
/// writes it differently, tells nothing.
pub fn holds_part(value: &str, text: &str) -> bool {
    if value.contains(['•', '●', '*', '…']) {
        return false;
    }
    let plain = |text: &str| -> Vec<char> {
        let kept = text.chars().filter(|c| c.is_alphanumeric());
        kept.flat_map(char::to_lowercase).collect()
    };
    let (read, text) = (plain(value), plain(text));
    let mut rest = text.iter();
    !read.is_empty() && read.len() < text.len() && read.iter().all(|c| rest.any(|t| t == c))
}

/// Whether a field that reads `value` still has all it read before, `was`, with `text` or the
/// beginning of it put somewhere into that instead of in its place.
pub fn keeps_old(value: &str, was: &str, text: &str) -> bool {
    if was.is_empty() || value == text {
        return false;
    }
    let Some(more) = value.len().checked_sub(was.len()).filter(|more| *more > 0) else {
        return false;
    };
    value.char_indices().any(|(at, _)| {
        let put = value.get(at..at + more);
        put.is_some_and(|put| text.starts_with(put))
            && was.strip_prefix(&value[..at]) == Some(&value[at + more..])
    })
}

/// The element `target` means, among those on the screen `now`; `None` for a point.
/// `shown` is what the agent last saw.
pub fn find<'a>(
    target: &SimTarget,
    shown: &[Shown],
    now: &'a [Node],
) -> SimResult<Option<&'a Node>> {
    match target {
        SimTarget::Point { .. } => Ok(None),
        SimTarget::Ref { element } => {
            let Some(seen) = known(target, shown)? else {
                return Ok(None);
            };
            again(&seen.node, now)
                .map(Some)
                .ok_or_else(|| stale(element))
        }
        SimTarget::Label { label } => {
            let all = worth(now);
            let named: Vec<&Node> = all
                .into_iter()
                // An empty field shows what goes in it, and may have no other name.
                .filter(|n| n.label == *label || n.label.is_empty() && n.value == *label)
                .collect();
            if named.is_empty() {
                return Err(SimError::new(
                    "SIM_NOT_FOUND",
                    format!("nothing on the screen is labelled {label:?}; take a snapshot"),
                ));
            }
            // A row and what is in it often share a label: they are one, and the row is it.
            let holds = |outer: &Node, inner: &Node| outer.rect.holds(inner.rect.centre());
            let one = named
                .iter()
                .find(|outer| named.iter().all(|inner| holds(outer, inner)));
            one.map(|node| Some(*node)).ok_or_else(|| {
                SimError::new(
                    "SIM_AMBIGUOUS",
                    format!(
                        "{} things are labelled {label:?}; take a snapshot and use a ref",
                        named.len()
                    ),
                )
            })
        }
    }
}

/// The smallest element that shows `at`, a point of a screen of this size, with the part of
/// it on the screen. The application is everywhere and so is no answer, and neither is a
/// container that says nothing.
pub fn at(nodes: &[Node], at: (f64, f64), screen: (f64, f64)) -> Option<(&Node, Rect)> {
    let says = |node: &Node| {
        !(node.label.is_empty() && node.value.is_empty() && node.identifier.is_empty())
    };
    // Of things in the same place, the one that says best what it is.
    let vague = |node: &Node| match &*node.kind {
        "other" => 2,
        "text" | "image" => 1,
        _ => 0,
    };
    let size = |rect: &Rect| rect.width * rect.height;
    nodes
        .iter()
        .filter(|node| node.kind != "application" && (node.kind != "other" || says(node)))
        .map(|node| (node, node.rect.within(screen)))
        .filter(|(_, rect)| size(rect) > 0.0 && rect.holds(at))
        .min_by(|(a, one), (b, other)| {
            let sizes = size(one).total_cmp(&size(other));
            sizes.then_with(|| vague(a).cmp(&vague(b)))
        })
}

/// `node`, whose visible part is `rect`, as clients see it.
pub fn element(node: &Node, rect: Rect, (width, height): (f64, f64)) -> SimElement {
    let text = |text: &str| Some(one_line(text)).filter(|text| !text.is_empty());
    SimElement {
        kind: node.kind.clone(),
        label: text(&node.label),
        value: text(&node.value),
        identifier: text(&node.identifier),
        enabled: node.enabled,
        x: rect.x / width,
        y: rect.y / height,
        width: rect.width / width,
        height: rect.height / height,
    }
}

/// Whether there is nothing to read but the application itself.
pub fn is_bare(nodes: &[Node]) -> bool {
    worth(nodes).iter().all(|node| node.kind == "application")
}

/// Whether `text` is on the screen.
pub fn has_text(nodes: &[Node], text: &str) -> bool {
    nodes
        .iter()
        .any(|node| node.label.contains(text) || node.value.contains(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(kind: &str, label: &str, depth: usize, y: f64) -> Node {
        Node {
            kind: kind.into(),
            label: label.into(),
            depth,
            rect: Rect {
                x: 0.0,
                y,
                width: 100.0,
                height: 40.0,
            },
            enabled: true,
            maybe_hint: false,
            ..Node::default()
        }
    }

    #[test]
    fn given_an_app_that_repeats_itself_should_say_each_thing_once() {
        let narrow = |kind: &str, label: &str, depth| {
            let mut node = node(kind, label, depth, 10.0);
            node.rect.width = 20.0;
            node
        };
        let mut chevron = narrow("image", "", 3);
        chevron.identifier = "chevron.forward".into();
        let nodes = [
            node("other", "General", 1, 0.0),
            node("button", "General", 2, 0.0),
            narrow("text", "General", 3),
            chevron,
            node("other", "Vertical scroll bar, 2 pages", 1, 0.0),
            node("button", "Dictate", 1, 50.0),
            node("button", "Dictate", 1, 50.0),
            node("text", "Version 26.3", 1, 90.0),
        ];
        let (tree, _) = render(&nodes, 1);
        assert_eq!(
            tree,
            "- button \"General\" [ref=e1]\n\
             - button \"Dictate\" [ref=e2]\n\
             - text \"Version 26.3\" [ref=e3]\n"
        );
        let general = SimTarget::Label {
            label: "General".into(),
        };
        let found = find(&general, &[], &nodes).unwrap().unwrap();
        assert_eq!(found.kind, "button");
    }

    #[test]
    fn given_a_text_with_a_value_its_button_does_not_say_should_keep_it() {
        let valued = |label: &str, value: &str| {
            let mut text = node("text", label, 2, 0.0);
            text.value = value.into();
            text
        };
        let mut button = node("button", "Alarm", 1, 0.0);
        button.value = "On".into();
        let nodes = [
            button,
            valued("", "5:30"),
            valued("Alarm", "Weekdays"),
            valued("Alarm", "On"),
            valued("Alarm", ""),
        ];
        let (tree, _) = render(&nodes, 1);
        assert_eq!(
            tree,
            "- button \"Alarm\" value=\"On\" [ref=e1]\n\
             \x20 - text value=\"5:30\" [ref=e2]\n\
             \x20 - text \"Alarm\" value=\"Weekdays\" [ref=e3]\n"
        );
    }

    #[test]
    fn given_a_point_should_find_the_smallest_element_that_says_something() {
        const SCREEN: (f64, f64) = (400.0, 800.0);
        let sized = |kind: &str, label: &str, (x, y, width, height)| {
            let mut node = node(kind, label, 0, 0.0);
            node.rect = Rect {
                x,
                y,
                width,
                height,
            };
            node
        };
        let nodes = [
            sized("application", "App", (0.0, 0.0, 400.0, 800.0)),
            sized("other", "", (0.0, 0.0, 400.0, 800.0)),
            sized("other", "Row", (0.0, 700.0, 400.0, 200.0)),
            sized("cell", "Row", (0.0, 700.0, 400.0, 200.0)),
            sized("image", "", (10.0, 720.0, 40.0, 40.0)),
            sized("text", "", (20.0, 730.0, 0.0, 0.0)),
        ];
        let kind = |x, y| at(&nodes, (x, y), SCREEN).map(|(node, _)| &*node.kind);
        assert_eq!(kind(20.0, 730.0), Some("image"));
        assert_eq!(kind(200.0, 750.0), Some("cell"));
        assert_eq!(kind(200.0, 100.0), None);
        let (cell, rect) = at(&nodes, (200.0, 750.0), SCREEN).unwrap();
        let cell = element(cell, rect, SCREEN);
        assert_eq!((cell.y, cell.height), (0.875, 0.125));
        assert_eq!((cell.label.as_deref(), cell.value), (Some("Row"), None));
    }

    fn by_ref(name: &str) -> SimTarget {
        SimTarget::Ref {
            element: name.into(),
        }
    }

    #[test]
    fn given_nodes_should_nest_what_can_be_read_and_number_on_from_the_last_outline() {
        let mut field = node("text-field", "Name", 3, 80.0);
        field.value = "Adá\nLovelace".into();
        let mut off = node("button", "Save", 1, 120.0);
        off.enabled = false;
        let nodes = [
            node("application", "Settings", 0, 0.0),
            node("other", "", 1, 0.0),
            node("cell", "General", 2, 40.0),
            field,
            off,
        ];
        let (tree, shown) = render(&nodes, 7);
        assert_eq!(
            tree,
            "- application \"Settings\" [ref=e7]\n\
             \x20 - cell \"General\" [ref=e8]\n\
             \x20   - text-field \"Name\" value=\"Adá Lovelace\" [ref=e9]\n\
             \x20 - button \"Save\" (disabled) [ref=e10]\n"
        );
        assert_eq!(shown.len(), 4);
    }

    #[test]
    fn given_a_ref_whose_element_moved_should_find_the_nearest_of_that_name() {
        let (_, shown) = render(&[node("cell", "Row", 0, 100.0)], 1);
        let now = [node("cell", "Row", 0, 400.0), node("cell", "Row", 0, 60.0)];
        let found = find(&by_ref("@e1"), &shown, &now).unwrap().unwrap();
        assert_eq!(found.rect.y, 60.0);
    }

    #[test]
    fn given_a_ref_that_is_gone_or_from_an_older_outline_should_call_it_stale() {
        let (_, shown) = render(&[node("cell", "Row", 0, 100.0)], 5);
        let other = [node("cell", "Else", 0, 100.0)];
        for (name, now) in [("e5", &other[..]), ("e1", &[node("cell", "Row", 0, 100.0)])] {
            let error = find(&by_ref(name), &shown, now).unwrap_err();
            assert_eq!(error.code, "SIM_STALE_REF");
        }
    }

    #[test]
    fn given_a_label_should_want_exactly_one_place_with_it() {
        let label = |label: &str| SimTarget::Label {
            label: label.into(),
        };
        let row = [node("cell", "Wi-Fi", 1, 0.0), node("text", "Wi-Fi", 2, 0.0)];
        assert!(find(&label("Wi-Fi"), &[], &row).unwrap().is_some());
        let two = [
            node("cell", "Wi-Fi", 1, 0.0),
            node("cell", "Wi-Fi", 1, 90.0),
        ];
        let code = |nodes: &[Node], l: &str| find(&label(l), &[], nodes).unwrap_err().code;
        assert_eq!(code(&two, "Wi-Fi"), "SIM_AMBIGUOUS");
        assert_eq!(code(&two, "Bluetooth"), "SIM_NOT_FOUND");
        let mut field = node("text-field", "", 1, 200.0);
        field.value = "Search".into();
        assert!(find(&label("Search"), &[], &[field]).unwrap().is_some());
    }
}
