//! Projects: where their new worktrees go.

use std::path::Path;

use pu_core::protocol::{
    LOCAL_LOCATION, ProjectLocationsReport, ProjectSettingsChange, Request, Response,
};

use super::agent::unexpected;
use crate::{Error, Route, route};

/// Where new worktrees of the project at `root` on this machine can go.
pub async fn locations(socket: &Path, root: &str) -> Result<ProjectLocationsReport, Error> {
    let request = Request::ProjectLocations {
        project_root: root.to_owned(),
    };
    match Route::here(socket).daemon().ask(&request).await? {
        Response::ProjectLocations(report) => Ok(report),
        other => Err(unexpected("where the project is", &other)),
    }
}

/// Have them go to `location` from now on: `local`, or one of the project's
/// locations by key or name (MESH-PROJ.6). As the apps' picker does, this
/// machine is stored by its member ID in a mesh, so every machine reads it
/// the same way.
pub async fn set_location(socket: &Path, root: &str, location: &str) -> Result<(), Error> {
    let refused = |message: String| Error::Refused {
        code: "INVALID_ARGUMENT",
        message,
        command_hint: "",
    };
    let report = locations(socket, root).await?;
    let Some(project_id) = report.project_id else {
        return Err(refused(
            "this project has no ID (no git remote), so it has only this machine".into(),
        ));
    };
    let is_it = |name: &str| name.eq_ignore_ascii_case(location);
    let mut options = report.locations.iter();
    let Some(option) = options.find(|option| is_it(&option.key) || is_it(&option.name)) else {
        let known: Vec<&str> = report.locations.iter().map(|o| o.name.as_str()).collect();
        return Err(refused(format!(
            "{location} is not one of this project's locations ({})",
            known.join(", ")
        )));
    };
    let stored = match option.key.as_str() {
        LOCAL_LOCATION => route::local_mesh(socket)
            .await?
            .map_or_else(|| LOCAL_LOCATION.to_owned(), |(mesh, _)| mesh.member_id),
        key => key.to_owned(),
    };
    let request = Request::ProjectSettingsUpdate {
        change: ProjectSettingsChange::LastLocation {
            project_id,
            location: Some(stored),
        },
    };
    Route::here(socket).daemon().ask(&request).await?;
    Ok(())
}
