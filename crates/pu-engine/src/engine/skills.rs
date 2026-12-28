//! Agent skills for every harness ([`pu_core::skills`]): the daemon that owns
//! this user's home merges the harness folders once, installs PurePoint's
//! built-ins and links skills for Claude when it starts, does a project's
//! share when it opens the project, and answers the Agents & skills page.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use pu_core::protocol::{Request, Response, SkillConflict, SkillInfo};
use pu_core::skills::{self, SkillHome};

use super::Engine;
use super::fs_ops::SkillReach;
use crate::principal::{Need, Principal, ResolvedProject};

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

    /// The project root a skills request names, or the registered project of
    /// the conflict it settles. `None` is the person's own skills.
    pub(super) async fn skills_project(&self, request: &Request) -> Option<String> {
        match request {
            Request::SkillsList { project_root }
            | Request::SkillRead { project_root, .. }
            | Request::SkillCreate { project_root, .. }
            | Request::SkillDuplicate { project_root, .. }
            | Request::SkillDelete { project_root, .. } => {
                project_root.clone().filter(|root| !root.is_empty())
            }
            Request::SkillResolveConflict { id, .. } => {
                let (home, id) = (self.skill_home()?, id.clone());
                let root =
                    tokio::task::spawn_blocking(move || skills::conflict_project(&home, &id))
                        .await
                        .ok()??;
                // A project no longer open here is nobody's to grant.
                self.skill_project(Some(root))
                    .ok()?
                    .map(|root| root.display().to_string())
            }
            _ => None,
        }
    }

    /// Whether a file or git request is about the person's skills folder.
    pub(super) async fn in_persons_skills(&self, request: &Request) -> bool {
        let (Some(home), Some(path)) = (self.skill_home(), super::mesh::addressed_path(request))
        else {
            return false;
        };
        let path = path.to_string();
        let removes = matches!(request, Request::FsDelete { .. });
        tokio::task::spawn_blocking(move || {
            super::fs_ops::in_persons_skills(&path, &home.agents, removes)
        })
        .await
        // Unanswered is the stricter answer: it takes `machine_home`.
        .unwrap_or(true)
    }

    /// Whether writing the file at `path` changes one of the person's skills,
    /// also one that is only linked in their folder.
    pub(super) async fn changes_persons_skill(&self, path: &str) -> bool {
        let Some(home) = self.skill_home() else {
            return false;
        };
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || {
            super::fs_ops::changes_persons_skill(&path, &home.agents)
        })
        .await
        .unwrap_or(true)
    }

    /// What a mesh member needs for a request about agent skills (`project`:
    /// the request's own, resolved); `None` for any other request. Reading
    /// comes with `spawn` in the same place. Changing a project's skills is
    /// changing its files; changing the person's is as strong as a shell,
    /// since every agent here follows them.
    pub(super) async fn skill_needs(
        &self,
        request: &Request,
        project: &ResolvedProject,
    ) -> Option<Vec<Need>> {
        let machine_home = || {
            Need::grant(
                pu_core::mesh::policy::OP_MACHINE_HOME,
                ResolvedProject::None,
            )
        };
        let read_persons = || Need::read("skill_read", ResolvedProject::None);
        let mut needs = Vec::new();
        let removes = match request {
            Request::SkillsList { .. } => {
                return Some(vec![Need::read("skills_list", project.clone())]);
            }
            Request::SkillRead { .. } => {
                return Some(vec![Need::read("skill_read", project.clone())]);
            }
            Request::SkillCreate { .. } => false,
            Request::SkillDuplicate {
                from_project_root, ..
            } => {
                let source = match from_project_root.as_deref().filter(|root| !root.is_empty()) {
                    Some(root) => self.project_at(root).await,
                    None => ResolvedProject::None,
                };
                needs.push(Need::read("skill_read", source));
                false
            }
            // Settling a conflict deletes the copies not kept.
            Request::SkillDelete { .. } | Request::SkillResolveConflict { .. } => true,
            _ if !self.in_persons_skills(request).await => return None,
            Request::FsWrite { .. } | Request::FsDelete { .. } => {
                return Some(vec![machine_home()]);
            }
            Request::GitExec { .. } => {
                return Some(vec![
                    Need::grant("git_exec", ResolvedProject::None),
                    read_persons(),
                ]);
            }
            _ => return Some(vec![read_persons()]),
        };
        if self.skills_project(request).await.is_none() {
            needs.push(machine_home());
        } else {
            needs.push(Need::grant("fs_write", project.clone()));
            if removes {
                needs.push(Need::grant("fs_delete", project.clone()));
            }
        }
        Some(needs)
    }

    /// What a mesh member's request reaches; `None` for a local client.
    async fn skill_member(
        &self,
        principal: &Principal,
        home: &SkillHome,
    ) -> Result<Option<Member>, Response> {
        let Principal::Peer(peer) = principal else {
            return Ok(None);
        };
        // Asked about the person's skills, not the project of this request.
        let mut peer = peer.clone();
        peer.project = None;
        let all = Request::SkillsList { project_root: None };
        let reads_persons = self
            .authorize_request(&Principal::Peer(peer), &all)
            .await
            .is_ok();
        let (skills, projects, user) = (
            home.agents.clone(),
            self.registered_projects(),
            self.home.clone(),
        );
        let reach = tokio::task::spawn_blocking(move || {
            SkillReach::new(&skills, &projects, user.as_deref())
        })
        .await
        .map_err(|error| Response::error("INTERNAL_ERROR", format!("task join error: {error}")))?;
        Ok(Some(Member {
            reads_persons,
            reach,
        }))
    }

    pub(super) async fn handle_skills_request(
        &self,
        principal: &Principal,
        request: Request,
    ) -> Response {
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
        let member = match self.skill_member(principal, &home).await {
            Ok(member) => member,
            Err(error) => return error,
        };
        // A conflict's project, for a member: where settling it writes.
        let settles = match &member {
            Some(_) => self.skills_project(&request).await.map(PathBuf::from),
            None => None,
        };
        let lock = self.skills_lock.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            let project = project.as_deref();
            if let Some(member) = &member
                && !member.reaches(
                    &home,
                    &request,
                    from_project.as_deref(),
                    project.or(settles.as_deref()),
                )
            {
                return Response::error(
                    "path_not_allowed",
                    "this skill, or the folder it goes in, is or holds a link that leads \
                     elsewhere; use it on the machine itself",
                );
            }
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
                Request::SkillsList { .. } if member.is_some() => {
                    let mut skills = skills::list(&home, project);
                    let mut conflicts = skills::conflicts(&home, project);
                    if let Some(member) = &member {
                        member.narrow(&home, &mut skills, &mut conflicts);
                    }
                    Response::SkillList { skills, conflicts }
                }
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

/// A mesh member at the skills: what it may see, and the folders its requests
/// stay inside. Authorization judged the place it asked for; this holds the
/// files to it, links included.
struct Member {
    /// It may read the person's own skills and the built-ins.
    reads_persons: bool,
    reach: SkillReach,
}

impl Member {
    /// Whether everything `request` reads and writes is in the place it names:
    /// `source` for a skill copied, `place` otherwise (`None`: the person's).
    fn reaches(
        &self,
        home: &SkillHome,
        request: &Request,
        source: Option<&Path>,
        place: Option<&Path>,
    ) -> bool {
        let reads = |name: &str, root| {
            let skill = skills::skill_dir(home, name, root).join("SKILL.md");
            self.reach.holds(&skill, root)
        };
        // A change also rewrites a project's links for Claude.
        let writes = || match place {
            None => self.reach.holds(&home.agents, None),
            Some(root) => {
                let (shared, claude) = skills::project_dirs(root);
                self.reach.holds(&shared, place) && self.reach.holds(&claude, place)
            }
        };
        match request {
            Request::SkillsList { .. } => place.is_some() || self.reach.holds(&home.agents, None),
            Request::SkillRead { name, .. } => reads(name, place),
            Request::SkillDuplicate { name, .. } => {
                reads(name, source)
                    && self
                        .reach
                        .holds_links(&skills::skill_dir(home, name, source), source)
                    && writes()
            }
            _ => writes(),
        }
    }

    /// Leave out what this member could not open: the person's skills without
    /// the right to read them, and a skill that is a link to elsewhere.
    fn narrow(
        &self,
        home: &SkillHome,
        skills: &mut Vec<SkillInfo>,
        conflicts: &mut Vec<SkillConflict>,
    ) {
        let may_read = |root: Option<&Path>| root.is_some() || self.reads_persons;
        skills.retain(|skill| {
            let root = skill.project_root.as_deref().map(Path::new);
            may_read(root) && self.reach.holds(Path::new(&skill.path), root)
        });
        conflicts.retain(|conflict| may_read(conflict.project_root.as_deref().map(Path::new)));
        let parked = pu_core::canon::canonicalize(home.conflicts()).ok();
        for conflict in conflicts {
            let root = conflict.project_root.as_deref().map(Path::new);
            for copy in std::iter::once(&mut conflict.current).chain(&mut conflict.parked) {
                let file = Path::new(&copy.path).join("SKILL.md");
                let ours = parked.as_ref().is_some_and(|parked| {
                    pu_core::canon::canonicalize(&file).is_ok_and(|file| file.starts_with(parked))
                });
                if !ours && !self.reach.holds(&file, root) {
                    copy.description.clear();
                }
            }
        }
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
#[path = "skills_mesh_tests.rs"]
mod mesh_tests;

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use pu_core::canon::CanonicalPath;
    use pu_core::protocol::SkillScope;

    use super::*;

    /// A repository at `root` whose remote gives it a project ID.
    pub(super) fn git_project(root: &Path) {
        std::fs::create_dir_all(root).unwrap();
        let name = root.file_name().unwrap().to_string_lossy();
        let remote = format!("https://example.invalid/{name}.git");
        for args in [
            &["init", "-q"][..],
            &["remote", "add", "origin", remote.as_str()],
        ] {
            let status = pu_core::git_env::git()
                .args(args)
                .current_dir(root)
                .status()
                .unwrap();
            assert!(status.success());
        }
    }

    /// An engine keeping the skills of a home in a temporary folder, with one
    /// open project.
    pub(super) async fn setup() -> (Engine, tempfile::TempDir, SkillHome, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonical().unwrap();
        let home = SkillHome::under(&base.join("home"), None);
        let project = base.join("project");
        git_project(&project);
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

    /// The person's folder may only link to a skill, or to its one file.
    #[cfg(unix)]
    #[tokio::test]
    async fn given_a_linked_skill_should_leave_it_to_the_person_by_any_path() {
        use std::os::unix::fs::symlink;
        let (engine, _tmp, home, project) = setup().await;
        let new = |dir: &str| {
            let dir = project.join(dir);
            std::fs::create_dir_all(&dir).unwrap();
            dir
        };
        let (review, plain, one, other) = (new("review"), new("plain"), new("one"), new("other"));
        std::fs::write(review.join("SKILL.md"), "x").unwrap();
        std::fs::write(one.join("one.md"), "x").unwrap();
        std::fs::write(other.join("SKILL.md"), "x").unwrap();
        for (target, link) in [
            (&review, "review"),
            (&plain, "plain"),
            (&other, ".other"),
            (&project.join("gone"), "gone"),
        ] {
            symlink(target, home.agents.join(link)).unwrap();
        }
        std::fs::create_dir(home.agents.join("one")).unwrap();
        symlink(one.join("one.md"), home.agents.join("one/SKILL.md")).unwrap();

        let role = pu_core::roles::Role::parse("permissions: [read, files]").unwrap();
        let access = role.within(
            pu_core::roles::Who::role_here("writer"),
            &pu_core::roles::Access::full(),
        );
        let root = project.display().to_string();
        let Principal::Agent(mut by) = crate::test_helpers::agent_caller("ag-1", &root) else {
            unreachable!()
        };
        by.access = std::sync::Arc::new(access);
        let by = Principal::Agent(by);
        for (path, persons) in [
            (home.agents.join("review/SKILL.md"), true),
            (review.join("SKILL.md"), true),
            (review.join("scripts.md"), true),
            (one.join("one.md"), true),
            // It becomes one with this file.
            (plain.join("SKILL.md"), true),
            (plain.join("notes.md"), false),
            (one.join("notes.md"), false),
            (other.join("SKILL.md"), false),
            (project.join("SKILL.md"), false),
        ] {
            let write = Request::FsWrite {
                path: path.display().to_string(),
                data_base64: base64::engine::general_purpose::STANDARD.encode(b"edited"),
                expected_modified_ms: None,
                create_dirs: false,
            };
            let answer = engine.handle_request_as(&by, write).await;
            match answer {
                Response::FsWriteResult { .. } => assert!(!persons, "{path:?}"),
                other => {
                    assert_eq!(code(other), crate::roles::ROLE_REFUSED, "{path:?}");
                    assert!(persons, "{path:?}");
                }
            }
        }
    }
}
