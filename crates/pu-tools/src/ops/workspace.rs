//! The person's workspace, in words.

use pu_core::protocol::PaneSnapshot;

/// Where a pane sits, e.g. "right half", "top-left, 50% × 50%", "whole workspace".
pub fn region(pane: &PaneSnapshot) -> String {
    let full = |extent: f64| extent >= 0.99;
    let start = |at: f64| at <= 0.01;
    let end = |at: f64, extent: f64| at + extent >= 0.99;
    let horizontal = (!full(pane.width)).then(|| {
        if start(pane.x) {
            "left"
        } else if end(pane.x, pane.width) {
            "right"
        } else {
            "middle"
        }
    });
    let vertical = (!full(pane.height)).then(|| {
        if start(pane.y) {
            "top"
        } else if end(pane.y, pane.height) {
            "bottom"
        } else {
            "middle"
        }
    });
    let percent = |f: f64| (f * 100.0).round() as u32;
    match (vertical, horizontal) {
        (None, None) => "whole workspace".into(),
        (None, Some(h)) if (pane.width - 0.5).abs() < 0.01 => format!("{h} half"),
        (Some(v), None) if (pane.height - 0.5).abs() < 0.01 => format!("{v} half"),
        (None, Some(h)) => format!("{h}, {}% wide", percent(pane.width)),
        (Some(v), None) => format!("{v}, {}% tall", percent(pane.height)),
        (Some(v), Some(h)) => format!(
            "{v}-{h}, {}% × {}%",
            percent(pane.width),
            percent(pane.height)
        ),
    }
}
