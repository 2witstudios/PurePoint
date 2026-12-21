//! The folders the local file commands may touch: the open projects' roots.
//!
//! The webview is not trusted with arbitrary paths. Every `fs_*` command (and the default-app
//! opener, `opener.rs`) resolves its path here first: the path is canonicalized
//! (`pu_core::canon`, so `..`, 8.3 names, junctions and symbolic links are resolved) and must
//! lie at or under an allowed root, compared case-insensitively on Windows. Mutations (write,
//! rename, delete) also refuse a reparse point between the root and the target, act on the
//! resolved path rather than the caller's spelling, and Delete never targets a root itself.
//!
//! Roots come from the backend's own view of the open projects: the daemon's registered
//! projects (the projects subscription, recorded before the front end hears of them), and the
//! roots the front end starts subscriptions or watchers on. A folder that could hold every
//! project (a drive or share root, the user profile or one of its ancestors) is never a root.
//! A project's `.pu\workspaces.json` (the layout document) lives under its root, so it is
//! covered by it. Its worktrees live in its worktree home (`~\.pu\worktrees\<key>`, or
//! `worktrees.dir`), outside the root: a path in one of them is allowed when the home's
//! marker names an allowed project that resolves its home to that folder, and the worktree
//! folder is then the root for that path (so the home itself and its `.trash` never are).
//!
//! The Agents hub's Skills tab edits the person's skills: the skills folder (`~\.agents\skills`,
//! set at startup) is a root, and so is each folder a skill in it links to, when that folder is
//! a skill (it holds a `SKILL.md`), is not too broad and is not in a dot-folder of the profile.
//! PurePoint's built-in skills in it are read-only: only an update of the app changes them.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use super::text::FsError;

/// What the caller is about to do with the path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Read, list or stat; links are followed, the target must be inside a root.
    Read,
    /// Replace a file's contents; a link to a file is followed to its target (the save writes
    /// the target), and the parent directories may not exist yet.
    Write,
    /// Rename's source or Delete's target: the entry itself, never what a link points to.
    Entry,
    /// Rename's destination, which must not exist yet.
    Create,
}

/// The allowed roots: the daemon's projects and the roots the front end opened.
#[derive(Debug, Default)]
pub struct AllowedRoots {
    inner: Mutex<Sets>,
}

#[derive(Debug, Default)]
struct Sets {
    daemon: Vec<PathBuf>,
    opened: Vec<PathBuf>,
    /// The person's skills folder, canonical.
    skills: Option<PathBuf>,
}

/// The app's roots, shared by the file commands, subscriptions and watchers.
pub fn global() -> &'static AllowedRoots {
    static ROOTS: OnceLock<AllowedRoots> = OnceLock::new();
    ROOTS.get_or_init(AllowedRoots::default)
}

fn denied(path: &Path, why: &str) -> FsError {
    FsError::Io(format!("{} cannot be used: {why}", path.display()))
}

/// Components compared as Windows compares names: case-insensitively.
fn key(component: &std::ffi::OsStr) -> String {
    let text = component.to_string_lossy();
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text.into_owned()
    }
}

/// `path` is `root` or under it, component by component.
pub fn is_within(path: &Path, root: &Path) -> bool {
    let mut path = path.components();
    for part in root.components() {
        match path.next() {
            Some(other) if key(other.as_os_str()) == key(part.as_os_str()) => {}
            _ => return false,
        }
    }
    true
}

fn same(a: &Path, b: &Path) -> bool {
    is_within(a, b) && is_within(b, a)
}

/// The canonical form of `path`, which need not exist: the deepest existing ancestor is
/// canonicalized and the missing names appended. A `..` among the missing names is refused,
/// since it cannot be resolved against the disk.
pub fn canonical_lenient(path: &Path) -> Result<PathBuf, FsError> {
    if !path.is_absolute() {
        return Err(denied(path, "the path is not absolute."));
    }
    let mut existing = path.to_path_buf();
    let mut missing: Vec<OsString> = Vec::new();
    loop {
        match pu_core::canon::canonicalize(&existing) {
            Ok(mut canonical) => {
                for name in missing.iter().rev() {
                    canonical.push(name);
                }
                return Ok(canonical);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(FsError::Io(format!("{}: {error}", path.display()))),
        }
        match existing.components().next_back() {
            Some(Component::Normal(name)) => missing.push(name.to_os_string()),
            Some(Component::CurDir) => {}
            _ => return Err(denied(path, "the path cannot be resolved.")),
        }
        if !existing.pop() {
            return Err(denied(path, "the path cannot be resolved."));
        }
    }
}

/// The entry itself: its canonical parent joined with its own name, so a link is not followed.
fn canonical_entry(path: &Path) -> Result<PathBuf, FsError> {
    let Some(Component::Normal(name)) = path.components().next_back() else {
        return Err(denied(path, "the path names no file or folder."));
    };
    let parent = path
        .parent()
        .ok_or_else(|| denied(path, "the path names no file or folder."))?;
    Ok(canonical_lenient(parent)?.join(name))
}

/// The entry at `path` is a reparse point (a symbolic link, junction or mount point).
pub fn is_reparse_point(path: &Path) -> bool {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

/// Folders that could hold every project: a drive or share root, the user profile and its
/// ancestors.
fn too_broad(root: &Path) -> bool {
    if root.parent().is_none() || root.components().count() <= 1 {
        return true;
    }
    if let Some(Component::Prefix(_)) = root.components().next()
        && root.components().count() <= 2
    {
        return true;
    }
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));
    home.and_then(|home| pu_core::canon::canonicalize(home).ok())
        .is_some_and(|home| is_within(&home, root))
}

fn root_form(root: &Path) -> Option<PathBuf> {
    if !root.is_absolute() {
        return None;
    }
    let canonical =
        pu_core::canon::canonicalize(root).unwrap_or_else(|_| pu_core::canon::normalize(root));
    (!too_broad(&canonical)).then_some(canonical)
}

/// `path` is in a dot-folder of the profile `home` (`.ssh`, `.aws`, …).
fn in_hidden_home_dir(path: &Path, home: &Path) -> bool {
    is_within(path, home)
        && path
            .components()
            .nth(home.components().count())
            .is_some_and(|name| name.as_os_str().to_string_lossy().starts_with('.'))
}

/// The skills folder and the folders its skills link to (a skill can be a link to the person's
/// own checkout). A link target counts only when it is a skill, does not overlap the folder, is
/// not too broad and is not in a dot-folder of the profile.
fn skill_roots(skills: &Path, home: Option<&Path>) -> Vec<PathBuf> {
    let mut found = vec![skills.to_path_buf()];
    let Ok(entries) = std::fs::read_dir(skills) else {
        return found;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let Ok(target) = pu_core::canon::canonicalize(entry.path()) else {
            continue;
        };
        if pu_core::skills::is_skill_dir(&target)
            && !is_within(&target, skills)
            && !is_within(skills, &target)
            && !too_broad(&target)
            && !home.is_some_and(|home| in_hidden_home_dir(&target, home))
        {
            found.push(target);
        }
    }
    found
}

/// The built-in skill folder `path` is in: a folder of the skills folder PurePoint manages.
fn builtin_skill_of(path: &Path, skills: &Path) -> Option<PathBuf> {
    if !is_within(path, skills) {
        return None;
    }
    let name = path.components().nth(skills.components().count())?;
    let dir = skills.join(name);
    pu_core::skills::builtin::is_managed(&dir).then_some(dir)
}

fn profile_home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .and_then(|home| pu_core::canon::canonicalize(home).ok())
}

/// The worktree folder `path` is in, when it is a worktree of one of `roots`' projects: a
/// direct child of that project's worktree home, not a hidden one such as `.trash`.
fn worktree_of_allowed_project(path: &Path, roots: &[PathBuf]) -> Option<PathBuf> {
    let project = pu_core::worktree_layout::project_for_worktree(path)?;
    let project = pu_core::canon::canonicalize(&project).ok()?;
    if !roots.iter().any(|root| same(root, &project)) {
        return None;
    }
    let layout = pu_core::worktree_layout::WorktreeLayout::for_project(&project).ok()?;
    let home = layout.canonical_home()?;
    if !is_within(path, &home) {
        return None;
    }
    let name = path.components().nth(home.components().count())?;
    if name.as_os_str().to_string_lossy().starts_with('.') {
        return None;
    }
    let worktree = home.join(name);
    (!too_broad(&worktree)).then_some(worktree)
}

impl AllowedRoots {
    fn sets(&self) -> std::sync::MutexGuard<'_, Sets> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Allows `root` (a project or worktree the front end opened). False when it is refused
    /// as too broad or not absolute.
    pub fn add(&self, root: impl AsRef<Path>) -> bool {
        let Some(root) = root_form(root.as_ref()) else {
            return false;
        };
        let mut sets = self.sets();
        if !sets.opened.iter().any(|r| same(r, &root)) {
            sets.opened.push(root);
        }
        true
    }

    /// Allows the person's skills folder (startup): see the module comment.
    pub fn set_skills_folder(&self, skills: impl AsRef<Path>) {
        let skills = skills.as_ref();
        let canonical = pu_core::canon::canonicalize(skills)
            .unwrap_or_else(|_| pu_core::canon::normalize(skills));
        self.sets().skills = (skills.is_absolute() && !too_broad(&canonical)).then_some(canonical);
    }

    /// Replaces the daemon's registered projects (each `projects_changed` reply).
    pub fn set_daemon_projects<S: AsRef<Path>>(&self, roots: &[S]) {
        let roots: Vec<PathBuf> = roots.iter().filter_map(|r| root_form(r.as_ref())).collect();
        self.sets().daemon = roots;
    }

    /// Forgets every root (tests).
    pub fn clear(&self) {
        *self.sets() = Sets::default();
    }

    fn roots(&self) -> Vec<PathBuf> {
        let (mut roots, skills) = {
            let sets = self.sets();
            let roots: Vec<PathBuf> = sets.daemon.iter().chain(&sets.opened).cloned().collect();
            (roots, sets.skills.clone())
        };
        if let Some(skills) = skills {
            roots.extend(skill_roots(&skills, profile_home().as_deref()));
        }
        roots
    }

    fn skills_folder(&self) -> Option<PathBuf> {
        self.sets().skills.clone()
    }

    /// The resolved path to act on, or an error when `path` is outside every root (or, for a
    /// mutation, crosses a reparse point or targets a root).
    pub fn check(&self, path: &Path, access: Access) -> Result<PathBuf, FsError> {
        let resolved = match access {
            Access::Read => canonical_lenient(path)?,
            Access::Entry | Access::Create => canonical_entry(path)?,
            Access::Write => {
                let entry = canonical_entry(path)?;
                if is_reparse_point(&entry) {
                    // A link to a file: save into its target, which must be inside a root too.
                    pu_core::canon::canonicalize(&entry)
                        .map_err(|e| FsError::Io(format!("{}: {e}", path.display())))?
                } else {
                    canonical_lenient(&entry)?
                }
            }
        };
        let mut roots = self.roots();
        let root = match roots
            .iter()
            .filter(|root| is_within(&resolved, root))
            .max_by_key(|root| root.components().count())
        {
            Some(root) => root.clone(),
            None => {
                let worktree = worktree_of_allowed_project(&resolved, &roots)
                    .ok_or_else(|| denied(path, "it is outside the open projects."))?;
                roots.push(worktree.clone());
                worktree
            }
        };
        if access == Access::Read {
            return Ok(resolved);
        }
        if let Some(skills) = self.skills_folder()
            && let Some(dir) = builtin_skill_of(&resolved, &skills)
        {
            let what = if same(&dir, &resolved) {
                "it is one of PurePoint's built-in skills"
            } else {
                "it is in one of PurePoint's built-in skills"
            };
            return Err(denied(
                path,
                &format!("{what}, which only an update of the app changes."),
            ));
        }
        if access == Access::Write {
            pu_core::private_fs::validate_workspace_layout_destination(path)
                .map_err(|error| denied(path, &error.to_string()))?;
        }
        if access == Access::Entry && roots.iter().any(|r| same(r, &resolved)) {
            return Err(denied(path, "it is a project root."));
        }
        // Every existing folder between the root and the target (and the target itself, for
        // Rename and Delete) must be a plain folder: a junction swapped in after the check
        // could otherwise redirect the change outside the project.
        let below: Vec<Component<'_>> = resolved
            .components()
            .skip(root.components().count())
            .collect();
        let mut current = root.clone();
        for (index, part) in below.iter().enumerate() {
            current.push(part);
            let last = index + 1 == below.len();
            if last && access != Access::Entry {
                break;
            }
            if is_reparse_point(&current) {
                return Err(denied(path, "it crosses a link or junction."));
            }
        }
        Ok(resolved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        outside: PathBuf,
        roots: AllowedRoots,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let base = pu_core::canon::canonicalize(dir.path()).unwrap();
        let root = base.join("Project");
        let outside = base.join("Outside");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(root.join("src").join("a.txt"), "a").unwrap();
        std::fs::write(outside.join("secret.txt"), "s").unwrap();
        let roots = AllowedRoots::default();
        assert!(roots.add(&root));
        Fixture {
            _dir: dir,
            root,
            outside,
            roots,
        }
    }

    #[cfg(windows)]
    fn junction(link: &Path, target: &Path) -> bool {
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    /// A worktree home for `f.root` at `<base>\trees` (`worktrees.dir`), holding `wt-1`.
    fn worktree_home(f: &Fixture) -> PathBuf {
        let home = f.root.parent().unwrap().join("trees");
        std::fs::create_dir_all(f.root.join(".pu")).unwrap();
        std::fs::write(
            pu_core::paths::config_path(&f.root),
            format!("worktrees:\n  dir: {:?}\n", home.to_string_lossy()),
        )
        .unwrap();
        pu_core::worktree_layout::WorktreeLayout::for_project(&f.root)
            .unwrap()
            .ensure_home()
            .unwrap();
        std::fs::create_dir_all(home.join("wt-1").join("src")).unwrap();
        std::fs::write(home.join("wt-1").join("src").join("b.txt"), "b").unwrap();
        std::fs::create_dir_all(home.join(".trash").join("wt-0")).unwrap();
        pu_core::canon::canonicalize(&home).unwrap()
    }

    #[test]
    fn given_a_worktree_of_an_open_project_should_allow_it_as_its_own_root() {
        let f = fixture();
        let home = worktree_home(&f);
        let wt = home.join("wt-1");
        let file = wt.join("src").join("b.txt");
        assert_eq!(f.roots.check(&file, Access::Read).unwrap(), file);
        assert_eq!(f.roots.check(&file, Access::Write).unwrap(), file);
        assert!(
            f.roots
                .check(&wt.join("src").join("new.txt"), Access::Create)
                .is_ok()
        );
        assert!(f.roots.check(&wt, Access::Read).is_ok());
        assert!(
            f.roots.check(&wt, Access::Entry).is_err(),
            "the worktree itself"
        );
        assert!(f.roots.check(&home, Access::Read).is_err(), "the home");
        assert!(
            f.roots
                .check(&home.join(".trash").join("wt-0"), Access::Read)
                .is_err(),
            "the trash"
        );
    }

    #[test]
    fn given_a_worktree_of_a_project_that_is_not_open_should_refuse_it() {
        let f = fixture();
        let home = worktree_home(&f);
        let others = AllowedRoots::default();
        assert!(others.add(&f.outside));
        assert!(
            others
                .check(&home.join("wt-1").join("src"), Access::Read)
                .is_err()
        );
    }

    #[test]
    fn given_paths_inside_a_root_should_allow_them() {
        let f = fixture();
        let file = f.root.join("src").join("a.txt");
        assert_eq!(f.roots.check(&file, Access::Read).unwrap(), file);
        assert_eq!(f.roots.check(&file, Access::Write).unwrap(), file);
        let layout = f.root.join(".pu").join("workspaces.json");
        assert_eq!(f.roots.check(&layout, Access::Write).unwrap(), layout);
        assert_eq!(f.roots.check(&layout, Access::Read).unwrap(), layout);
        assert!(f.roots.check(&f.root, Access::Read).is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn given_other_casing_should_match_the_root() {
        let f = fixture();
        let upper = PathBuf::from(f.root.to_string_lossy().to_uppercase()).join("src");
        assert!(f.roots.check(&upper, Access::Read).is_ok());
    }

    #[test]
    fn given_traversal_should_refuse_it() {
        let f = fixture();
        let escape = f
            .root
            .join("src")
            .join("..")
            .join("..")
            .join("Outside")
            .join("secret.txt");
        for access in [Access::Read, Access::Write, Access::Entry, Access::Create] {
            assert!(f.roots.check(&escape, access).is_err(), "{access:?}");
        }
        let missing = f
            .root
            .join("new")
            .join("..")
            .join("..")
            .join("Outside")
            .join("x");
        assert!(f.roots.check(&missing, Access::Write).is_err());
    }

    #[test]
    fn given_absolute_outside_or_relative_paths_should_refuse_them() {
        let f = fixture();
        assert!(
            f.roots
                .check(&f.outside.join("secret.txt"), Access::Read)
                .is_err()
        );
        assert!(f.roots.check(&f.outside, Access::Entry).is_err());
        assert!(f.roots.check(Path::new("src/a.txt"), Access::Read).is_err());
        let sibling = PathBuf::from(format!("{}-other", f.root.display()));
        std::fs::create_dir_all(&sibling).unwrap();
        assert!(f.roots.check(&sibling, Access::Read).is_err());
        assert!(
            AllowedRoots::default()
                .check(&f.root, Access::Read)
                .is_err()
        );
    }

    #[test]
    fn given_a_root_should_refuse_to_delete_it() {
        let f = fixture();
        assert!(f.roots.check(&f.root, Access::Entry).is_err());
        assert!(f.roots.check(&f.root.join("src"), Access::Entry).is_ok());
    }

    #[test]
    fn given_too_broad_roots_should_refuse_to_add_them() {
        let roots = AllowedRoots::default();
        if cfg!(windows) {
            assert!(!roots.add(r"C:\"));
        } else {
            assert!(!roots.add("/"));
        }
        if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
            assert!(!roots.add(&home));
            assert!(!roots.add(Path::new(&home).parent().unwrap()));
        }
        assert!(!roots.add("relative"));
    }

    #[test]
    fn given_daemon_projects_should_replace_them() {
        let f = fixture();
        let roots = AllowedRoots::default();
        roots.set_daemon_projects(&[&f.root]);
        assert!(roots.check(&f.root.join("src"), Access::Read).is_ok());
        roots.set_daemon_projects::<&Path>(&[]);
        assert!(roots.check(&f.root.join("src"), Access::Read).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn given_a_junction_out_of_the_root_should_refuse_it() {
        let f = fixture();
        let link = f.root.join("escape");
        if !junction(&link, &f.outside) {
            return; // mklink is unavailable here
        }
        let through = link.join("secret.txt");
        for access in [Access::Read, Access::Write] {
            assert!(f.roots.check(&through, access).is_err(), "{access:?}");
        }
        assert!(
            f.roots
                .check(&link.join("new.txt"), Access::Create)
                .is_err()
        );
        // The junction entry itself is inside but is a reparse point: no Delete or Rename.
        assert!(f.roots.check(&link, Access::Entry).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn given_a_junction_inside_the_root_should_refuse_mutations_through_it() {
        let f = fixture();
        let link = f.root.join("alias");
        if !junction(&link, &f.root.join("src")) {
            return;
        }
        // Reads resolve through it; the resolved path is a plain folder.
        assert!(f.roots.check(&link.join("a.txt"), Access::Read).is_ok());
        assert!(f.roots.check(&link, Access::Entry).is_err());
    }

    fn skill(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "---\nname: x\n---\n").unwrap();
    }

    #[test]
    fn given_the_skills_folder_should_allow_its_skills_and_keep_built_ins_read_only() {
        let f = fixture();
        let skills = f.outside.join("skills");
        skill(&skills.join("mine"));
        skill(&skills.join("pu"));
        std::fs::write(
            skills.join("pu").join(pu_core::skills::MANAGED_MARKER),
            "digest",
        )
        .unwrap();
        let mine = skills.join("mine").join("SKILL.md");
        let builtin = skills.join("pu").join("SKILL.md");
        // Not a root until the app says where the skills folder is.
        assert!(f.roots.check(&mine, Access::Read).is_err());

        f.roots.set_skills_folder(&skills);
        assert!(f.roots.check(&mine, Access::Read).is_ok());
        assert!(f.roots.check(&mine, Access::Write).is_ok());
        assert!(f.roots.check(&skills.join("mine"), Access::Entry).is_ok());
        assert!(f.roots.check(&builtin, Access::Read).is_ok());
        for (path, access) in [
            (builtin.clone(), Access::Write),
            (builtin.clone(), Access::Entry),
            (skills.join("pu").join("new.md"), Access::Create),
            (skills.join("pu"), Access::Entry),
        ] {
            let error = f.roots.check(&path, access).unwrap_err();
            assert!(
                format!("{error:?}").contains("built-in"),
                "{access:?} {error:?}"
            );
        }
        // Only the skills folder: its sibling stays outside.
        assert!(
            f.roots
                .check(&f.outside.join("secret.txt"), Access::Read)
                .is_err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn given_skill_links_should_open_only_skill_folders_outside_dot_folders() {
        let f = fixture();
        let base = f.outside.clone();
        let skills = base.join("skills");
        std::fs::create_dir_all(&skills).unwrap();
        skill(&base.join("checkout"));
        std::fs::create_dir_all(base.join("notes")).unwrap();
        skill(&base.join(".ssh").join("keys"));
        for (name, target) in [
            ("linked", base.join("checkout")),
            ("notes", base.join("notes")),
            ("keys", base.join(".ssh").join("keys")),
        ] {
            std::os::unix::fs::symlink(&target, skills.join(name)).unwrap();
        }
        let roots = skill_roots(&skills, Some(&base));
        assert!(roots.contains(&skills));
        assert!(roots.contains(&base.join("checkout")));
        assert!(!roots.contains(&base.join("notes")), "not a skill");
        assert!(
            !roots.contains(&base.join(".ssh").join("keys")),
            "in a dot-folder"
        );
        assert_eq!(roots.len(), 2);
    }
}
