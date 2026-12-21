//! Agent skills for every harness ([`pu_core::skills`]): the daemon that owns
//! this user's home merges the harness folders once, installs PurePoint's
//! built-ins and links skills for Claude when it starts, does a project's
//! share when it opens the project, and answers the Agents hub.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use pu_core::protocol::{Request, Response};
use pu_core::skills::{self, SkillHome};

use super::Engine;

/// The Claude plugin earlier versions installed: a local marketplace the apps
/// registered with Claude Code, and the CLI's direct copy before that.
const OLD_MARKETPLACE: &str = "purepoint";
const OLD_PLUGIN: &str = "pu@purepoint";

impl Engine {
    /// Give the daemon the person's skill folders. Only the daemon on the
    /// default socket does: a test or development daemon leaves them alone.
    pub fn init_skills(&self, home: SkillHome) {
        let _ = self.skill_home.set(home);
    }

    fn skill_home(&self) -> Option<SkillHome> {
        self.skill_home.get().cloned()
    }

    /// At start: retire the old Claude plugin, then merge, install and link
    /// (in the background; agents do not wait for it).
    pub fn start_skills(self: &Arc<Self>) {
        let Some(home) = self.skill_home() else {
            return;
        };
        let engine = self.clone();
        tokio::spawn(async move {
            engine.retire_claude_plugin(&home).await;
            let lock = engine.skills_lock.clone();
            let result = tokio::task::spawn_blocking(move || {
                let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                skills::sync_global(&home)
            })
            .await;
            match result {
                Ok(Ok(notes)) => {
                    for note in notes {
                        tracing::info!("skills: {note}");
                    }
                }
                Ok(Err(error)) => tracing::warn!(%error, "could not set up agent skills"),
                Err(error) => tracing::warn!(%error, "agent skills setup panicked"),
            }
        });
    }

    /// Remove the Claude plugin earlier versions installed: unregister its
    /// marketplace with Claude Code (when Claude is installed), then delete its
    /// folders. Its `/pu` and `/orchestrate` are the `pu` and `pu-orchestrate` skills now.
    async fn retire_claude_plugin(&self, home: &SkillHome) {
        let marketplace = home.pu.join("marketplace");
        let direct = home
            .claude
            .parent()
            .map(|claude| claude.join("plugins").join("purepoint"));
        let installed = marketplace.symlink_metadata().is_ok();
        if !installed
            && direct
                .as_ref()
                .is_none_or(|dir| dir.symlink_metadata().is_err())
        {
            return;
        }
        if installed {
            let env = self.agent_env().await;
            let path = env
                .iter()
                .find(|(key, _)| key == "PATH")
                .map(|(_, value)| value.clone());
            if let Ok(claude) = which::which_in("claude", path, &home.pu) {
                for args in [
                    &["plugin", "uninstall", OLD_PLUGIN][..],
                    &["plugin", "marketplace", "remove", OLD_MARKETPLACE][..],
                ] {
                    let status = tokio::process::Command::from(pu_core::process::command(&claude))
                        .args(args)
                        .envs(env.iter().cloned())
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .kill_on_drop(true)
                        .status();
                    match tokio::time::timeout(std::time::Duration::from_secs(30), status).await {
                        Ok(Ok(status)) if status.success() => {}
                        outcome => tracing::info!(?args, ?outcome, "claude plugin cleanup"),
                    }
                }
            }
        }
        let dirs: Vec<PathBuf> = [Some(marketplace), direct].into_iter().flatten().collect();
        let _ = tokio::task::spawn_blocking(move || {
            for dir in dirs {
                if dir.symlink_metadata().is_ok()
                    && let Err(error) = pu_core::fs_retry::remove_dir_all(&dir)
                {
                    tracing::warn!(%error, dir = %dir.display(), "could not remove the old Claude plugin");
                }
            }
        })
        .await;
        tracing::info!("retired the old Claude plugin; PurePoint's skills replace it");
    }

    /// After a project opens: merge its `.claude/skills` once and link its
    /// skills for Claude, in the background.
    pub(super) fn sync_project_skills(&self, project_root: &str) {
        let Some(home) = self.skill_home() else {
            return;
        };
        let root = PathBuf::from(project_root);
        let lock = self.skills_lock.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            // The design skill went to agents as a file beside their notes
            // before it was a skill.
            let old_design = pu_core::paths::pu_dir(&root)
                .join("agent-context")
                .join("design.md");
            if old_design.is_file() {
                let _ = pu_core::fs_retry::remove_file(&old_design);
            }
            match skills::sync_project(&home, &root) {
                Ok(notes) => {
                    for note in notes {
                        tracing::info!(project = %root.display(), "skills: {note}");
                    }
                }
                Err(error) => {
                    tracing::warn!(project = %root.display(), %error, "could not set up project skills");
                }
            }
        });
    }

    /// The registered project at `root` (as registered), or an error.
    #[allow(clippy::result_large_err)]
    fn skill_project(&self, root: Option<String>) -> Result<Option<PathBuf>, Response> {
        let Some(root) = root.filter(|root| !root.is_empty()) else {
            return Ok(None);
        };
        let canonical = |path: &str| pu_core::canon::canonicalize(Path::new(path)).ok();
        let wanted = canonical(&root);
        self.registered_projects()
            .into_iter()
            .find(|project| *project == root || wanted.is_some() && canonical(project) == wanted)
            .map(|project| Some(PathBuf::from(project)))
            .ok_or_else(|| {
                Response::error(
                    "PROJECT_NOT_FOUND",
                    format!("{root} is not an open project"),
                )
            })
    }

    pub(super) async fn handle_skills_request(&self, request: Request) -> Response {
        let Some(home) = self.skill_home() else {
            return Response::error(
                "UNSUPPORTED",
                "this daemon does not keep the person's skills (it is not on the default socket)",
            );
        };
        // A listing with a folder that is not a project still lists the
        // person's skills: the CLI sends wherever it runs.
        let listing = matches!(request, Request::SkillsList { .. });
        let project = match &request {
            Request::SkillsList { project_root }
            | Request::SkillRead { project_root, .. }
            | Request::SkillCreate { project_root, .. }
            | Request::SkillDuplicate { project_root, .. }
            | Request::SkillDelete { project_root, .. }
            | Request::SkillImport { project_root, .. } => {
                match self.skill_project(project_root.clone()) {
                    Ok(project) => project,
                    Err(_) if listing => None,
                    Err(error) => return error,
                }
            }
            _ => None,
        };
        let from_project = match &request {
            Request::SkillDuplicate {
                from_project_root, ..
            } => match self.skill_project(from_project_root.clone()) {
                Ok(project) => project,
                Err(error) => return error,
            },
            _ => None,
        };
        let lock = self.skills_lock.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            let project = project.as_deref();
            let detail = |skill: pu_core::protocol::SkillInfo| {
                let scope_root = skill.project_root.as_deref().map(Path::new);
                match skills::read(&home, &skill.name, scope_root) {
                    Ok((skill, content, files)) => Response::SkillDetail {
                        skill,
                        content,
                        files,
                    },
                    Err(error) => io_error(&error),
                }
            };
            match request {
                Request::SkillsList { .. } => {
                    // Skills added by hand (a `skills add`, a copied folder)
                    // get their Claude links here too.
                    if let Err(error) = skills::relink(&home, None) {
                        tracing::warn!(%error, "could not link skills for Claude");
                    }
                    if let Some(root) = project
                        && let Err(error) = skills::relink(&home, Some(root))
                    {
                        tracing::warn!(%error, "could not link project skills for Claude");
                    }
                    Response::SkillList {
                        skills: skills::list(&home, project),
                        conflicts: skills::conflicts(&home, project),
                    }
                }
                Request::SkillRead { name, .. } => match skills::read(&home, &name, project) {
                    Ok((skill, content, files)) => Response::SkillDetail {
                        skill,
                        content,
                        files,
                    },
                    Err(error) => io_error(&error),
                },
                Request::SkillCreate {
                    name, description, ..
                } => match skills::create(&home, &name, &description, project) {
                    Ok(skill) => detail(skill),
                    Err(error) => io_error(&error),
                },
                Request::SkillDuplicate { name, new_name, .. } => {
                    match skills::duplicate(
                        &home,
                        &name,
                        from_project.as_deref(),
                        &new_name,
                        project,
                    ) {
                        Ok(skill) => detail(skill),
                        Err(error) => io_error(&error),
                    }
                }
                Request::SkillDelete { name, .. } => match skills::delete(&home, &name, project) {
                    Ok(()) => Response::Ok,
                    Err(error) => io_error(&error),
                },
                Request::SkillImport { path, .. } => {
                    match skills::import(&home, Path::new(&path), project) {
                        Ok(report) => Response::SkillImportResult {
                            imported: report.imported,
                            skipped: report.skipped,
                            failed: report.failed,
                        },
                        Err(error) => io_error(&error),
                    }
                }
                Request::SkillResolveConflict { id, keep } => {
                    match skills::resolve_conflict(&home, &id, &keep) {
                        Ok(()) => Response::Ok,
                        Err(error) => io_error(&error),
                    }
                }
                other => {
                    Response::error("INTERNAL_ERROR", format!("not a skills request: {other:?}"))
                }
            }
        })
        .await
        .unwrap_or_else(|error| {
            Response::error("INTERNAL_ERROR", format!("task join error: {error}"))
        })
    }
}

fn io_error(error: &std::io::Error) -> Response {
    let code = match error.kind() {
        std::io::ErrorKind::NotFound => "NOT_FOUND",
        std::io::ErrorKind::AlreadyExists => "ALREADY_EXISTS",
        std::io::ErrorKind::InvalidInput => "INVALID_ARGUMENT",
        std::io::ErrorKind::PermissionDenied => "READ_ONLY",
        _ => "IO_ERROR",
    };
    Response::error(code, error.to_string())
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use pu_core::canon::CanonicalPath;
    use pu_core::protocol::{SkillInfo, SkillScope};

    use super::*;

    /// An engine keeping the skills of a home in a temporary folder, with one
    /// open project.
    async fn setup() -> (Engine, tempfile::TempDir, SkillHome, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonical().unwrap();
        let home = SkillHome::under(&base.join("home"), None);
        let project = base.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let status = pu_core::git_env::git()
            .args(["init", "-q"])
            .current_dir(&project)
            .status()
            .unwrap();
        assert!(status.success());
        let engine = Engine::new();
        engine
            .login_env
            .set(vec![(
                "PATH".into(),
                std::env::var("PATH").unwrap_or_default(),
            )])
            .unwrap();
        engine.init_skills(home.clone());
        let lock = engine.skills_lock.clone();
        let sync_home = home.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = lock.lock().unwrap();
            skills::sync_global(&sync_home).unwrap();
        })
        .await
        .unwrap();
        let init = engine
            .handle_request(Request::Init {
                project_root: project.display().to_string(),
            })
            .await;
        assert!(matches!(init, Response::InitResult { .. }), "{init:?}");
        (engine, tmp, home, project)
    }

    async fn list(engine: &Engine, project: Option<&Path>) -> Vec<SkillInfo> {
        match engine
            .handle_request(Request::SkillsList {
                project_root: project.map(|p| p.display().to_string()),
            })
            .await
        {
            Response::SkillList { skills, .. } => skills,
            other => panic!("expected a skill list, got {other:?}"),
        }
    }

    fn code(response: Response) -> String {
        match response {
            Response::Error { code, .. } => code,
            other => panic!("expected an error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn given_the_hub_should_create_duplicate_read_and_delete_skills() {
        let (engine, _tmp, home, project) = setup().await;
        let builtins: Vec<_> = list(&engine, None)
            .await
            .into_iter()
            .filter(|s| s.scope == SkillScope::Builtin)
            .map(|s| s.name)
            .collect();
        assert_eq!(builtins, ["pu", "pu-orchestrate", "pu-design"]);

        let created = engine
            .handle_request(Request::SkillCreate {
                name: "review".into(),
                description: "Review a PR".into(),
                project_root: None,
            })
            .await;
        let Response::SkillDetail {
            skill,
            content,
            files,
        } = created
        else {
            panic!("expected the new skill, got {created:?}");
        };
        assert_eq!(skill.scope, SkillScope::User);
        assert!(content.contains("description: Review a PR"));
        assert_eq!(files, ["SKILL.md"]);

        let copied = engine
            .handle_request(Request::SkillDuplicate {
                name: "pu".into(),
                from_project_root: None,
                new_name: "pu-mine".into(),
                project_root: Some(project.display().to_string()),
            })
            .await;
        let Response::SkillDetail { skill, files, .. } = copied else {
            panic!("expected the copy, got {copied:?}");
        };
        assert_eq!(skill.scope, SkillScope::Project);
        assert_eq!(files, ["SKILL.md", "reference.md"]);
        assert!(project.join(".agents/skills/pu-mine/SKILL.md").is_file());
        assert!(project.join(".claude/skills/pu-mine/SKILL.md").is_file());
        let project_skills: Vec<_> = list(&engine, Some(&project))
            .await
            .into_iter()
            .filter(|s| s.scope == SkillScope::Project)
            .map(|s| s.name)
            .collect();
        assert_eq!(project_skills, ["pu-mine"]);

        assert_eq!(
            code(
                engine
                    .handle_request(Request::SkillDelete {
                        name: "pu".into(),
                        project_root: None,
                    })
                    .await
            ),
            "READ_ONLY"
        );
        assert_eq!(
            code(
                engine
                    .handle_request(Request::SkillCreate {
                        name: "x".into(),
                        description: String::new(),
                        project_root: Some("/not/a/project".into()),
                    })
                    .await
            ),
            "PROJECT_NOT_FOUND"
        );
        assert!(matches!(
            engine
                .handle_request(Request::SkillDelete {
                    name: "review".into(),
                    project_root: None,
                })
                .await,
            Response::Ok
        ));
        assert!(home.agents.join("review").symlink_metadata().is_err());
    }

    #[tokio::test]
    async fn given_the_file_editor_should_edit_the_persons_skills_but_not_the_builtins() {
        let (engine, _tmp, home, _project) = setup().await;
        engine
            .handle_request(Request::SkillCreate {
                name: "review".into(),
                description: String::new(),
                project_root: None,
            })
            .await;
        let write = |path: PathBuf| Request::FsWrite {
            path: path.display().to_string(),
            data_base64: base64::engine::general_purpose::STANDARD.encode(b"edited"),
            expected_modified_ms: None,
            create_dirs: false,
        };
        let mine = home.agents.join("review").join("SKILL.md");
        let response = engine.handle_request(write(mine.clone())).await;
        assert!(
            matches!(response, Response::FsWriteResult { .. }),
            "{response:?}"
        );
        assert_eq!(std::fs::read_to_string(&mine).unwrap(), "edited");

        let builtin = home.agents.join("pu").join("SKILL.md");
        assert_eq!(
            code(engine.handle_request(write(builtin.clone())).await),
            "read_only"
        );
        assert_eq!(
            code(
                engine
                    .handle_request(Request::FsDelete {
                        path: home.agents.join("pu").display().to_string(),
                    })
                    .await
            ),
            "read_only"
        );
        let read = engine
            .handle_request(Request::FsRead {
                path: builtin.display().to_string(),
                max_bytes: 1 << 20,
            })
            .await;
        assert!(matches!(read, Response::FsReadResult { .. }), "{read:?}");
    }
}
