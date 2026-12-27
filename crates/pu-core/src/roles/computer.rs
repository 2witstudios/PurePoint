//! How much an agent may do with the apps on the person's computer (C5).

use serde::{Deserialize, Serialize};

/// From least to most: the lower of two is what counts.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "ComputerTrust"))]
#[serde(rename_all = "snake_case")]
pub enum Trust {
    /// It doesn't have the tools.
    #[default]
    Off,
    /// The person is asked before a step that sends, deletes, pays, publishes
    /// or installs.
    Ask,
    /// Nothing asks.
    Full,
}

impl Trust {
    pub const ALL: [Self; 3] = [Self::Off, Self::Ask, Self::Full];

    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Ask => "ask",
            Self::Full => "full",
        }
    }
}

impl std::fmt::Display for Trust {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// The only apps and websites one role may use. `None`: any.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "ComputerOnly"))]
#[serde(deny_unknown_fields)]
pub struct Only {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub apps: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub sites: Option<Vec<String>>,
}

impl Only {
    pub(super) fn check(&self) -> Result<(), String> {
        for (field, listed) in [("apps", &self.apps), ("sites", &self.sites)] {
            let Some(listed) = listed else { continue };
            if listed.is_empty() {
                return Err(format!(
                    "`{field}` names none: leave it out for any, or write `computer: off`"
                ));
            }
            let plain = |name: &String| {
                !name.trim().is_empty()
                    && name.trim() == name
                    && name.chars().count() <= 200
                    && !name.chars().any(char::is_control)
            };
            if let Some(name) = listed.iter().find(|name| !plain(name)) {
                return Err(format!("`{field}` has a name that can't be one: {name:?}"));
            }
        }
        // A host, so that nobody takes `example.com/blog` for less than it is.
        let host = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | ':');
        let mut sites = self.sites.iter().flatten();
        if let Some(site) = sites.find(|site| !site.chars().all(host)) {
            return Err(format!(
                "`{site}` is not a website's name, such as `appstoreconnect.apple.com`"
            ));
        }
        Ok(())
    }

    pub(super) fn is_any(&self) -> bool {
        self.apps.is_none() && self.sites.is_none()
    }
}
