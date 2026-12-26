//! Where a page, a simulator or a definition is: a machine, and this chat's
//! project there. Their IDs are given and taken like an agent's: bare on this
//! machine, `<machine>:<id>` on another.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pu_core::protocol::{Request, Response};

use serde_json::{Value, json};

use super::{Failure, Outcome, Session, lock};
use crate::ops::agent::unexpected;
use crate::{Daemon, Route, route};

/// The project's folder on other machines. Finding it asks every machine, and
/// each click on a page there needs it.
#[derive(Default)]
pub struct Checkouts(Mutex<HashMap<(String, String), (Instant, String)>>);

/// A folder may be moved, or removed and cloned again.
const FRESH_FOR: Duration = Duration::from_secs(5 * 60);

pub struct Place {
    pub route: Route,
    /// The project's folder there.
    pub project: String,
}

impl Place {
    pub fn daemon(&self) -> Daemon {
        self.route.daemon().in_project(Some(self.project.clone()))
    }

    /// `id` as every tool gives and takes it.
    pub fn label(&self, id: &str) -> String {
        self.route.label(id)
    }
}

impl Session {
    /// This chat's project on `machine`, or here without one.
    pub(super) async fn place(&self, machine: Option<&str>) -> Result<Place, Failure> {
        let socket = &self.shared.socket;
        let project = self.project().await?;
        let route = match machine {
            Some(name) => Route::new(socket, route::resolve(socket, name).await?),
            None => Route::here(socket),
        };
        let Some((member_id, name)) = route.remote() else {
            return Ok(Place { route, project });
        };
        let key = (member_id.to_owned(), project.clone());
        {
            let known = lock(&self.shared.checkouts.0);
            if let Some((since, project)) = known.get(&key)
                && since.elapsed() < FRESH_FOR
            {
                let project = project.clone();
                return Ok(Place { route, project });
            }
        }
        let request = Request::ProjectLocations {
            project_root: project,
        };
        let report = match Route::here(socket).daemon().ask(&request).await? {
            Response::ProjectLocations(report) => report,
            other => return Err(unexpected("where the project is", &other).into()),
        };
        let there = report.locations.iter().find(|one| one.key == member_id);
        match there.map(|there| (there.checkout.clone(), &there.state)) {
            Some((Some(project), _)) => {
                let mut known = lock(&self.shared.checkouts.0);
                known.insert(key, (Instant::now(), project.clone()));
                Ok(Place { route, project })
            }
            Some((None, state)) if state != "ok" => Err(Failure::new(
                "PEER_UNREACHABLE",
                format!("{name} can't be asked now: {state}"),
                super::next("PEER_UNREACHABLE"),
            )),
            _ => Err(Failure::new(
                "NOT_ON_MACHINE",
                format!("this project isn't on {name}"),
                "Starting an agent there with agent_spawn brings the project to that machine.",
            )),
        }
    }

    /// What a page's or simulator's ID names: where it is, and its ID there.
    pub(super) async fn at<'a>(&self, id: &'a str) -> Result<(Place, &'a str), Failure> {
        let (machine, id) = split(id);
        Ok((self.place(machine).await?, id))
    }
}

/// A simulator's own ID has its platform before a colon.
fn split(id: &str) -> (Option<&str>, &str) {
    let native = |id: &str| id.starts_with("ios:") || id.starts_with("android:");
    match id.split_once(':') {
        Some((machine, rest)) if !native(id) => (Some(machine), rest),
        _ => (None, id),
    }
}

/// Outlines of pages and screens too long for one answer, each set under a
/// short name until it is read. A new outline has new refs, so the rest of
/// one can't be asked for again where it came from.
#[derive(Default)]
pub struct Outlines(Mutex<VecDeque<(String, Arc<str>)>>);

/// Outlines kept, and the most they take together, in bytes.
const KEPT: usize = 50;
const TOGETHER: usize = 8 * 1024 * 1024;

impl Outlines {
    /// As much of `outline` as fits in `most` bytes, whole lines, put into
    /// `value` with a name for the rest.
    pub fn put(&self, value: &mut Value, outline: &str, most: usize) {
        if outline.len() <= most {
            value["outline"] = json!(outline);
            return;
        }
        let most = outline.floor_char_boundary(most);
        let end = outline[..most].rfind('\n').map_or(most, |at| at + 1);
        let (first, rest) = outline.split_at(end);
        value["outline"] = json!(first);
        value["left_out_bytes"] = json!(rest.len());
        let name = pu_core::id::message_id().replacen("ms-", "ou-", 1);
        value["rest"] = json!(name);
        let mut kept = lock(&self.0);
        kept.push_back((name, rest.into()));
        let size = |kept: &VecDeque<(String, Arc<str>)>| -> usize {
            kept.iter().map(|(_, rest)| rest.len()).sum()
        };
        // The latest always stays.
        while kept.len() > 1 && (kept.len() > KEPT || size(&kept) > TOGETHER) {
            kept.pop_front();
        }
    }

    /// The next part of the outline kept as `name`.
    pub fn go_on(&self, name: &str, most: usize) -> Outcome {
        let rest = {
            let kept = lock(&self.0);
            let found = kept.iter().find(|(kept, _)| kept == name);
            found.map(|(_, rest)| rest.clone())
        };
        let Some(rest) = rest else {
            return Err(Failure::new(
                "UNKNOWN_REST",
                format!("there is no rest {name}: it is too old, or this server has restarted"),
                "Call again without `rest` for a new outline.",
            ));
        };
        let mut value = json!({});
        self.put(&mut value, &rest, most);
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_an_id_should_tell_the_machine_from_the_platform() {
        for (id, expected) in [
            ("4F2A", (None, "4F2A")),
            ("studio:4F2A", (Some("studio"), "4F2A")),
            ("ios:77-B", (None, "ios:77-B")),
            ("studio:ios:77-B", (Some("studio"), "ios:77-B")),
            ("iPhone 17", (None, "iPhone 17")),
        ] {
            assert_eq!(split(id), expected, "{id}");
        }
    }

    #[test]
    fn given_a_long_outline_should_give_the_rest_and_lose_nothing() {
        let outline: String = (0..100).map(|n| format!("- button é{n}\n")).collect();
        let kept = Outlines::default();
        let mut value = json!({});
        kept.put(&mut value, &outline, 300);
        let mut whole = value["outline"].as_str().unwrap().to_owned();
        while let Some(rest) = value["rest"].as_str().map(str::to_owned) {
            value = kept.go_on(&rest, 300).unwrap();
            let part = value["outline"].as_str().unwrap();
            assert!(part.len() <= 300 && part.ends_with('\n'));
            whole.push_str(part);
            // A lost answer can be asked for again.
            assert_eq!(kept.go_on(&rest, 300).unwrap()["outline"], part);
        }
        assert_eq!(whole, outline);
        assert_eq!(kept.go_on("ou-none", 300).unwrap_err().code, "UNKNOWN_REST");
    }
}
