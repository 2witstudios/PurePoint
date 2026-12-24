//! Where a project's managed worktrees live on disk.
//!
//! This is the one place that knows the location. Every other part of
//! PurePoint asks it for a new worktree's path ([`WorktreeLayout::new_path`]),
//! the trash a worktree goes to, or the home a manifest path must sit in;
//! nothing builds a worktree path by hand. An existing worktree is found by
//! its manifest `path`, checked with [`WorktreeLayout::locate`].
//!
//! A project has one worktree home, outside the project so no tool that
//! walks up from a worktree (Next.js, tsconfig, ESLint, Cargo, git hooks)
//! reaches the main checkout: `~/.pu/worktrees/<basename>-<hash8>`, or the
//! folder `config.yaml` names in `worktrees.dir`. The home holds a marker,
//! [`HOME_MARKER`], that names its project. Hub mesh placement (MESH-PLACE)
//! calls [`WorktreeLayout::new_path`] on the daemon that hosts the worktree,
//! so `~` is that computer's home.

use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::canon::{CanonicalPath, normalize, same_path};
use crate::paths;

/// The file in a worktree home that names its project.
pub const HOME_MARKER: &str = ".pu-project.json";

/// The trash folder inside a home.
const TRASH: &str = ".trash";

/// The longest project basename a default home's name keeps.
const KEY_BASENAME_CHARS: usize = 24;

/// What [`HOME_MARKER`] holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HomeMarker {
    pub project_root: String,
    pub version: u32,
}

/// One project's worktree locations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeLayout {
    project_root: PathBuf,
    home: PathBuf,
}

impl WorktreeLayout {
    /// The layout for `project_root` on this host: `worktrees.dir` from the
    /// project's `config.yaml` when set, else
    /// `~/.pu/worktrees/<basename>-<hash8>`. Fails when the config cannot be
    /// read, names a folder a worktree home must not be, or there is no home
    /// folder.
    pub fn for_project(project_root: &Path) -> io::Result<Self> {
        let user_home = paths::home_dir()?;
        let home = match configured_dir(project_root)? {
            Some(dir) => resolve_configured(project_root, &user_home, &dir)?,
            None => worktrees_root()?.join(project_key(project_root)),
        };
        Ok(Self {
            project_root: project_root.to_path_buf(),
            home,
        })
    }

    pub fn project_root(&self) -> &Path {
        &self.project_root
    }

    /// The folder this project's worktrees live in.
    pub fn home(&self) -> &Path {
        &self.home
    }

    /// The home's canonical form, when it exists on disk.
    pub fn canonical_home(&self) -> Option<PathBuf> {
        self.home.canonical().ok()
    }

    /// Creates the home (owner-only) and its marker when missing. Called
    /// before a worktree is added to it.
    pub fn ensure_home(&self) -> io::Result<()> {
        if !self.home.is_dir() {
            crate::private_fs::create_private_dir(&self.home)?;
        }
        let marker = self.home.join(HOME_MARKER);
        if !marker.is_file() {
            let root = self
                .project_root
                .canonical()
                .unwrap_or_else(|_| normalize(&self.project_root));
            let contents = serde_json::to_vec_pretty(&HomeMarker {
                project_root: root.to_string_lossy().into_owned(),
                version: 1,
            })
            .map_err(io::Error::other)?;
            crate::private_fs::write_private_file(&marker, &contents)?;
        }
        Ok(())
    }

    /// The path for a new worktree with this id.
    pub fn new_path(&self, worktree_id: &str) -> PathBuf {
        self.home.join(worktree_id)
    }

    /// Where the worktree `worktree_id` is: its recorded manifest path when
    /// that is the home's child named after the id, otherwise the path a new
    /// worktree with this id would have. A manifest is client-writable, so a
    /// recorded path anywhere else is never used.
    pub fn locate(&self, worktree_id: &str, recorded: Option<&Path>) -> PathBuf {
        recorded
            .filter(|path| path.file_name().is_some_and(|name| name == worktree_id))
            .filter(|path| {
                path.parent()
                    .is_some_and(|parent| same_dir(&self.home, parent))
            })
            .map_or_else(|| self.new_path(worktree_id), Path::to_path_buf)
    }

    /// Whether `path` (which must exist) is strictly inside the home.
    pub fn contains(&self, path: &Path) -> bool {
        self.worktree_dir_of(path).is_some()
    }

    /// The canonical worktree folder (the home's direct child) that `path`
    /// is in or is, if any. `path` must exist.
    pub fn worktree_dir_of(&self, path: &Path) -> Option<PathBuf> {
        let home = self.canonical_home()?;
        let canonical = path.canonical().ok()?;
        let rest = canonical.strip_prefix(&home).ok()?;
        let first = rest.components().next()?;
        Some(home.join(first.as_os_str()))
    }

    /// The trash a removed worktree is renamed into: inside the home, so on
    /// the worktree's volume.
    pub fn trash(&self) -> PathBuf {
        self.home.join(TRASH)
    }

    /// [`Self::trash`] resolved, when it really is a folder directly in the
    /// home. A link is refused: only what is in the home may be deleted.
    pub fn real_trash(&self) -> io::Result<PathBuf> {
        let trash = self.home.canonical()?.join(TRASH);
        if !std::fs::symlink_metadata(&trash)?.is_dir() || trash.canonical()? != trash {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a folder of its own", trash.display()),
            ));
        }
        Ok(trash)
    }
}

/// `~/.pu/worktrees`, the folder that holds every project's default home.
pub fn worktrees_root() -> io::Result<PathBuf> {
    if let Some(root) = TEST_ROOT.get() {
        return Ok(root.clone());
    }
    Ok(paths::global_pu_dir()?.join("worktrees"))
}

static TEST_ROOT: OnceLock<PathBuf> = OnceLock::new();

/// Puts every default home of this process under `root` instead of
/// `~/.pu/worktrees`, so tests that run a daemon in-process do not fill the
/// user's home. The first call wins.
#[doc(hidden)]
pub fn use_worktrees_root_for_tests(root: PathBuf) {
    let _ = TEST_ROOT.set(root);
}

/// Shorthand for `WorktreeLayout::for_project(root)?.new_path(id)`.
pub fn new_worktree_path(project_root: &Path, worktree_id: &str) -> io::Result<PathBuf> {
    Ok(WorktreeLayout::for_project(project_root)?.new_path(worktree_id))
}

/// A default home's folder name: `<basename>-<hash8>`, where the basename
/// is the project folder's name (at most 24 characters, anything but
/// letters, digits, `.`, `-` and `_` replaced by `-`) and `hash8` the first
/// 8 hex characters of SHA-256 of the canonical project root. Readable, and
/// distinct for two projects with the same name.
pub fn project_key(project_root: &Path) -> String {
    let root = project_root
        .canonical()
        .unwrap_or_else(|_| normalize(project_root));
    let identity = root.to_string_lossy();
    let identity = if cfg!(windows) {
        identity.to_lowercase()
    } else {
        identity.into_owned()
    };
    let digest = Sha256::digest(identity.as_bytes());
    let hash: String = digest[..4].iter().map(|b| format!("{b:02x}")).collect();
    let base: String = root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .take(KEY_BASENAME_CHARS)
        .collect();
    let base = base.trim_start_matches('.');
    if base.is_empty() {
        format!("project-{hash}")
    } else {
        format!("{base}-{hash}")
    }
}

/// The project a worktree path belongs to, from the marker in the home it
/// sits in: the nearest ancestor of `path` holding [`HOME_MARKER`] whose
/// project's layout really is that folder. For tools that only have a path
/// (a session's cwd, `pu` run by hand in a worktree).
pub fn project_for_worktree(path: &Path) -> Option<PathBuf> {
    path.ancestors().skip(1).find_map(|dir| {
        let bytes = std::fs::read(dir.join(HOME_MARKER)).ok()?;
        let marker: HomeMarker = serde_json::from_slice(&bytes).ok()?;
        let root = PathBuf::from(marker.project_root);
        let layout = WorktreeLayout::for_project(&root).ok()?;
        same_dir(layout.home(), dir).then_some(root)
    })
}

/// The same folder: the same spelling, or the same existing folder reached
/// another way (macOS `/var` is `/private/var`).
pub fn same_dir(a: impl AsRef<Path>, b: impl AsRef<Path>) -> bool {
    let (a, b) = (a.as_ref(), b.as_ref());
    same_path(a, b) || matches!((a.canonical(), b.canonical()), (Ok(a), Ok(b)) if same_path(&a, &b))
}

fn configured_dir(project_root: &Path) -> io::Result<Option<String>> {
    let text = match std::fs::read_to_string(paths::config_path(project_root)) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let config: crate::types::Config = serde_yaml_ng::from_str(&text)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("config.yaml: {e}")))?;
    Ok(config
        .worktrees
        .and_then(|w| w.dir)
        .map(|dir| dir.trim().to_owned())
        .filter(|dir| !dir.is_empty()))
}

/// `worktrees.dir` as a path: `~/` is the home folder, a relative path is
/// relative to the project root. Refuses a folder whose children are not all
/// worktrees: `/`, the home folder, PurePoint's own folders, the project
/// root and its ancestors, under any name and through any link.
fn resolve_configured(project_root: &Path, user_home: &Path, dir: &str) -> io::Result<PathBuf> {
    let path = if dir == "~" {
        user_home.to_path_buf()
    } else if let Some(rest) = dir.strip_prefix("~/").or_else(|| dir.strip_prefix("~\\")) {
        user_home.join(rest)
    } else if Path::new(dir).is_absolute() {
        PathBuf::from(dir)
    } else {
        project_root.join(dir)
    };
    let path = lexical(&path);
    let root = lexical(project_root);
    let real = resolve_links(&path);
    let is = |folder: &Path| same_path(&path, folder) || same_path(&real, resolve_links(folder));
    let refused = path.parent().is_none()
        || real.parent().is_none()
        || is(user_home)
        || is(&user_home.join(".pu"))
        || is(&user_home.join(".pu").join("worktrees"))
        || root.ancestors().any(is)
        || resolve_links(&root).ancestors().any(is);
    if refused {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "worktrees.dir {} cannot hold worktrees: it is /, your home folder, a PurePoint folder, or the project or one of its parents",
                path.display()
            ),
        ));
    }
    Ok(path)
}

/// `path` with every link in the part of it that exists resolved.
fn resolve_links(path: &Path) -> PathBuf {
    path.ancestors()
        .find_map(|existing| {
            let mut real = existing.canonical().ok()?;
            real.extend(path.strip_prefix(existing).ok()?);
            Some(real)
        })
        .unwrap_or_else(|| path.to_path_buf())
}

/// `path` with `.` and `..` resolved without touching the disk.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    normalize(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Env {
        _tmp: tempfile::TempDir,
        home: PathBuf,
        root: PathBuf,
    }

    /// A home folder and a project in it, with `home_dir()` pointed there.
    fn env() -> Env {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonical().unwrap();
        let home = base.join("home");
        let root = base.join("code").join("app");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(paths::pu_dir(&root)).unwrap();
        paths::set_home_override(Some(home.clone()));
        Env {
            _tmp: tmp,
            home,
            root,
        }
    }

    fn configure(root: &Path, dir: &str) {
        std::fs::write(
            paths::config_path(root),
            format!("worktrees:\n  dir: {dir:?}\n"),
        )
        .unwrap();
    }

    #[test]
    fn given_a_project_should_put_its_worktrees_in_a_home_named_after_it() {
        let env = env();
        let layout = WorktreeLayout::for_project(&env.root).unwrap();
        let key = project_key(&env.root);
        assert!(
            key.starts_with("app-") && key.len() == "app-".len() + 8,
            "{key}"
        );
        assert_eq!(
            layout.home(),
            env.home.join(".pu").join("worktrees").join(&key)
        );
        assert_eq!(layout.new_path("wt-1"), layout.home().join("wt-1"));
        assert_eq!(layout.trash(), layout.home().join(".trash"));
        assert!(
            !layout.new_path("wt-1").starts_with(&env.root),
            "no project folder may be an ancestor of a worktree"
        );
    }

    #[test]
    fn given_two_projects_with_one_name_should_give_each_its_own_home() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("one").join("app");
        let b = tmp.path().join("two").join("app");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        assert_ne!(project_key(&a), project_key(&b));
        assert_eq!(project_key(&a), project_key(&a), "stable");
    }

    #[test]
    fn given_a_long_or_odd_project_name_should_keep_the_key_short_and_plain() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("my project with a very long name indeed");
        std::fs::create_dir_all(&root).unwrap();
        let key = project_key(&root);
        let (base, hash) = key.rsplit_once('-').unwrap();
        assert_eq!(base, "my-project-with-a-very-l");
        assert_eq!(hash.len(), 8);
    }

    #[test]
    fn given_worktrees_dir_should_use_it() {
        let env = env();
        configure(&env.root, "~/elsewhere/app-trees");
        assert_eq!(
            WorktreeLayout::for_project(&env.root).unwrap().home(),
            env.home.join("elsewhere").join("app-trees")
        );
        configure(&env.root, "../app-trees");
        assert_eq!(
            WorktreeLayout::for_project(&env.root).unwrap().home(),
            env.root.parent().unwrap().join("app-trees")
        );
    }

    #[test]
    fn given_worktrees_dir_that_would_trust_too_much_should_refuse_it() {
        let env = env();
        let parent = env.root.parent().unwrap().to_string_lossy().into_owned();
        let root = env.root.to_string_lossy().into_owned();
        for dir in [
            "/",
            "~",
            "~/.pu",
            "~/.pu/worktrees",
            "..",
            ".",
            &parent,
            &root,
        ] {
            configure(&env.root, dir);
            assert!(
                WorktreeLayout::for_project(&env.root).is_err(),
                "{dir} must be refused"
            );
        }
    }

    /// A directory link: on Windows a junction, which needs no privilege.
    fn link_dir(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        junction::create(target, link).unwrap();
    }

    #[test]
    fn given_worktrees_dir_that_leads_to_a_refused_folder_through_a_link_should_refuse_it() {
        let env = env();
        std::fs::create_dir_all(env.home.join(".pu")).unwrap();
        let above_home = env.home.parent().unwrap();
        for (name, target, dir) in [
            ("to-home", env.home.as_path(), "to-home"),
            ("to-pu", &env.home.join(".pu"), "to-pu"),
            // The folder itself doesn't exist yet.
            ("to-pu-2", &env.home.join(".pu"), "to-pu-2/worktrees"),
            ("to-root", &env.root, "to-root"),
            ("to-parent", env.root.parent().unwrap(), "to-parent"),
            // The link is further up.
            ("above-home", above_home, "above-home/home"),
        ] {
            link_dir(target, &env.root.join(name));
            configure(&env.root, dir);
            assert!(
                WorktreeLayout::for_project(&env.root).is_err(),
                "{dir} must be refused"
            );
        }
    }

    #[test]
    fn given_a_recorded_path_in_the_home_should_locate_it() {
        let env = env();
        let layout = WorktreeLayout::for_project(&env.root).unwrap();
        let recorded = layout.home().join("wt-1");
        assert_eq!(layout.locate("wt-1", Some(&recorded)), recorded);
    }

    #[test]
    fn given_a_recorded_path_outside_the_home_should_use_the_layout_path() {
        let env = env();
        let layout = WorktreeLayout::for_project(&env.root).unwrap();
        let expected = layout.new_path("wt-1");
        for recorded in [
            PathBuf::from("/elsewhere/wt-1"),
            layout.home().join("wt-2"),
            layout.home().join("nested").join("wt-1"),
            env.root.join(".pu").join("worktrees").join("wt-1"),
            env.root.clone(),
        ] {
            assert_eq!(
                layout.locate("wt-1", Some(&recorded)),
                expected,
                "{}",
                recorded.display()
            );
        }
        assert_eq!(layout.locate("wt-1", None), expected);
    }

    #[test]
    fn given_paths_on_disk_should_find_only_those_strictly_inside_the_home() {
        let env = env();
        let layout = WorktreeLayout::for_project(&env.root).unwrap();
        let wt = layout.new_path("wt-1");
        std::fs::create_dir_all(wt.join("src")).unwrap();
        assert_eq!(layout.worktree_dir_of(&wt), Some(wt.clone()));
        assert_eq!(layout.worktree_dir_of(&wt.join("src")), Some(wt.clone()));
        assert!(layout.contains(&wt.join("src")));
        assert!(!layout.contains(layout.home()));
        assert!(!layout.contains(&env.root));
        assert!(!layout.contains(&layout.home().join("missing")));
        let other = env
            .home
            .join(".pu")
            .join("worktrees")
            .join("other-12345678");
        std::fs::create_dir_all(other.join("wt-1")).unwrap();
        assert!(
            !layout.contains(&other.join("wt-1")),
            "another project's home"
        );
    }

    #[test]
    fn given_a_home_should_write_a_marker_that_leads_back_to_the_project() {
        let env = env();
        let layout = WorktreeLayout::for_project(&env.root).unwrap();
        layout.ensure_home().unwrap();
        let wt = layout.new_path("wt-1");
        std::fs::create_dir_all(wt.join("src")).unwrap();
        assert_eq!(
            project_for_worktree(&wt.join("src")),
            Some(env.root.clone())
        );
        assert_eq!(project_for_worktree(&wt), Some(env.root.clone()));
        assert_eq!(project_for_worktree(&env.root), None);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(layout.home())
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }

    #[cfg(unix)]
    #[test]
    fn given_a_home_configured_through_a_symlink_should_find_the_project_from_the_real_path() {
        let env = env();
        let real = env.home.join("real-trees");
        std::fs::create_dir_all(&real).unwrap();
        let link = env.home.join("linked-trees");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        configure(&env.root, &link.to_string_lossy());
        let layout = WorktreeLayout::for_project(&env.root).unwrap();
        layout.ensure_home().unwrap();
        std::fs::create_dir_all(real.join("wt-1")).unwrap();
        assert_eq!(
            project_for_worktree(&real.join("wt-1")),
            Some(env.root.clone())
        );
        assert_eq!(
            layout.locate("wt-1", Some(&real.join("wt-1"))),
            real.join("wt-1")
        );
    }

    #[test]
    fn given_a_marker_that_names_a_project_whose_home_is_elsewhere_should_ignore_it() {
        let env = env();
        let fake = env.home.join("fake-home");
        std::fs::create_dir_all(fake.join("wt-1")).unwrap();
        std::fs::write(
            fake.join(HOME_MARKER),
            serde_json::to_vec(&HomeMarker {
                project_root: env.root.to_string_lossy().into_owned(),
                version: 1,
            })
            .unwrap(),
        )
        .unwrap();
        assert_eq!(project_for_worktree(&fake.join("wt-1")), None);
    }
}
