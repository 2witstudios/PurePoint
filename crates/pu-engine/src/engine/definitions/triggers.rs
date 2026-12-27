use std::io;
use std::path::{Path, PathBuf};

use pu_core::protocol::Response;
use pu_core::trigger_preset;
use pu_core::types::TriggerDraft;

use super::super::Engine;

fn presets_dir(project_root: &str, scope: &str) -> io::Result<PathBuf> {
    Engine::resolve_scope_dir(
        project_root,
        scope,
        pu_core::paths::triggers_dir,
        pu_core::paths::global_triggers_dir,
    )
    .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
}

fn no_such_preset(name: &str) -> Response {
    Response::Error {
        code: "NOT_FOUND".into(),
        message: format!("there is no trigger preset '{name}'"),
        detail: None,
    }
}

/// Run `work` on the preset files off the async runtime.
async fn preset_task(work: impl FnOnce() -> io::Result<Response> + Send + 'static) -> Response {
    let done = tokio::task::spawn_blocking(work).await;
    done.map_err(io::Error::other)
        .and_then(|result| result)
        .unwrap_or_else(|error| Response::Error {
            code: match error.kind() {
                io::ErrorKind::InvalidInput => "INVALID_ARGUMENT",
                _ => "IO_ERROR",
            }
            .into(),
            message: error.to_string(),
            detail: None,
        })
}

impl Engine {
    pub(in crate::engine) async fn handle_list_trigger_presets(
        &self,
        project_root: &str,
    ) -> Response {
        let root = project_root.to_owned();
        preset_task(move || {
            Ok(Response::TriggerPresets {
                presets: trigger_preset::list(Path::new(&root)),
            })
        })
        .await
    }

    pub(in crate::engine) async fn handle_get_trigger_preset(
        &self,
        project_root: &str,
        name: &str,
        scope: Option<String>,
    ) -> Response {
        let (root, name) = (project_root.to_owned(), name.to_owned());
        preset_task(move || {
            Ok(
                trigger_preset::find_in(Path::new(&root), &name, scope.as_deref()).map_or_else(
                    || no_such_preset(&name),
                    |preset| Response::TriggerPreset { preset },
                ),
            )
        })
        .await
    }

    pub(in crate::engine) async fn handle_save_trigger_preset(
        &self,
        project_root: String,
        name: String,
        description: String,
        triggers: Vec<TriggerDraft>,
        scope: String,
    ) -> Response {
        preset_task(move || {
            let dir = presets_dir(&project_root, &scope)?;
            trigger_preset::save(&dir, &name, &description, triggers)?;
            Ok(Response::Ok)
        })
        .await
    }

    pub(in crate::engine) async fn handle_delete_trigger_preset(
        &self,
        project_root: String,
        name: String,
        scope: String,
    ) -> Response {
        preset_task(move || {
            let dir = presets_dir(&project_root, &scope)?;
            Ok(if trigger_preset::delete(&dir, &name)? {
                Response::Ok
            } else {
                no_such_preset(&name)
            })
        })
        .await
    }
}
