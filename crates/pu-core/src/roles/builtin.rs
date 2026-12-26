//! The roles PurePoint comes with. They are files like any other, but nobody
//! can replace them.

use super::{FULL, REVIEWER};

pub(super) const NAMES: &[&str] = &[FULL, REVIEWER];

pub(super) fn content(name: &str) -> Option<&'static str> {
    match name {
        FULL => Some(include_str!("full.yaml")),
        REVIEWER => Some(include_str!("reviewer.yaml")),
        _ => None,
    }
}
