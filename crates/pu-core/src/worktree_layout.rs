//! Where a project's managed worktrees live on disk (WTLOC-1).
//!
//! This is the one place that knows the location. Every other part of
//! PurePoint asks it for a new worktree's path ([`WorktreeLayout::new_path`]),
//! the trash a worktree goes to, or the homes a manifest path may sit in;
//! nothing rebuilds `<root>/.pu/worktrees/<id>` by hand. An existing worktree
//! is found by its manifest `path`, checked with [`WorktreeLayout::locate`].
//!
//! Today every worktree lives in the legacy home, `<root>/.pu/worktrees`.
//! Moving new worktrees out of the project only changes [`WorktreeLayout::home`].
//! Hub mesh placement (MESH-PLACE) calls [`WorktreeLayout::new_path`] on the
//! daemon that hosts the worktree.

use std::path::{Path, PathBuf};

use crate::canon::{CanonicalPath, same_path};
use crate::paths::pu_dir;

/// One project's worktree locations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeLayout {
    project_root: PathBuf,
    home: PathBuf,
}

impl WorktreeLayout {
    /// The layout for `project_root` on this host.
    pub fn for_project(project_root: &Path) -> Self {
        Self {
            project_root: project_root.to_path_buf(),
            home: legacy_home(project_root),
        }
    }

    pub fn project_root(&self) -> &Path {
        &self.project_root
    }

    /// The folder new worktrees are created in.
    pub fn home(&self) -> &Path {
        &self.home
    }

    /// Every folder a managed worktree may live in: the current home first,
    /// then the legacy home when it differs.
    pub fn managed_homes(&self) -> Vec<PathBuf> {
        let mut homes = vec![self.home.clone()];
        let legacy = legacy_home(&self.project_root);
        if !same_path(&legacy, &self.home) {
            homes.push(legacy);
        }
        homes
    }

    /// The canonical form of each managed home that exists on disk.
    pub fn canonical_homes(&self) -> Vec<PathBuf> {
        self.managed_homes()
            .iter()
            .filter_map(|home| home.canonical().ok())
            .collect()
    }

    /// The path for a new worktree with this id.
    pub fn new_path(&self, worktree_id: &str) -> PathBuf {
        self.home.join(worktree_id)
    }

    /// Where the worktree `worktree_id` is: its recorded manifest path when
    /// that is a direct child of a managed home named after the id, otherwise
    /// the path a new worktree with this id would have. A manifest is
    /// client-writable, so a recorded path anywhere else is never used.
    pub fn locate(&self, worktree_id: &str, recorded: Option<&Path>) -> PathBuf {
        recorded
            .filter(|path| path.file_name().is_some_and(|name| name == worktree_id))
            .filter(|path| {
                path.parent().is_some_and(|parent| {
                    self.managed_homes()
                        .iter()
                        .any(|home| same_path(home, parent))
                })
            })
            .map_or_else(|| self.new_path(worktree_id), Path::to_path_buf)
    }

    /// The canonical managed home `path` is strictly inside, if any. `path`
    /// must exist.
    pub fn home_containing(&self, path: &Path) -> Option<PathBuf> {
        let canonical = path.canonical().ok()?;
        self.canonical_homes()
            .into_iter()
            .find(|home| canonical.starts_with(home) && &canonical != home)
    }

    /// The trash a removed worktree is renamed into: next to it, on the same
    /// volume.
    pub fn trash_for(&self, worktree: &Path) -> PathBuf {
        match worktree.parent() {
            Some(home) => self.trash_of_home(home),
            None => legacy_trash(&self.project_root),
        }
    }

    /// A home's trash. The legacy home's trash predates it, at
    /// `<root>/.pu/trash`; any other home keeps its own `.trash`.
    fn trash_of_home(&self, home: &Path) -> PathBuf {
        if same_path(home, legacy_home(&self.project_root)) {
            legacy_trash(&self.project_root)
        } else {
            home.join(".trash")
        }
    }

    /// Every trash the background sweep empties.
    pub fn trash_dirs(&self) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = self
            .managed_homes()
            .iter()
            .map(|home| self.trash_of_home(home))
            .collect();
        dirs.dedup();
        dirs
    }
}

/// `<root>/.pu/worktrees`, where every worktree lived before WTLOC.
pub fn legacy_home(project_root: &Path) -> PathBuf {
    pu_dir(project_root).join("worktrees")
}

/// `<root>/.pu/trash`, the legacy home's trash.
pub fn legacy_trash(project_root: &Path) -> PathBuf {
    pu_dir(project_root).join("trash")
}

/// Shorthand for `WorktreeLayout::for_project(root).new_path(id)`.
pub fn new_worktree_path(project_root: &Path, worktree_id: &str) -> PathBuf {
    WorktreeLayout::for_project(project_root).new_path(worktree_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout() -> WorktreeLayout {
        WorktreeLayout::for_project(Path::new("/projects/app"))
    }

    #[test]
    fn given_a_project_should_create_new_worktrees_in_the_legacy_home() {
        assert_eq!(
            layout().new_path("wt-xyz"),
            PathBuf::from("/projects/app/.pu/worktrees/wt-xyz")
        );
        assert_eq!(
            layout().managed_homes(),
            vec![PathBuf::from("/projects/app/.pu/worktrees")]
        );
    }

    #[test]
    fn given_a_recorded_path_in_a_managed_home_should_locate_it() {
        let recorded = Path::new("/projects/app/.pu/worktrees/wt-1");
        assert_eq!(layout().locate("wt-1", Some(recorded)), recorded);
    }

    #[test]
    fn given_a_recorded_path_outside_the_homes_should_use_the_layout_path() {
        let expected = PathBuf::from("/projects/app/.pu/worktrees/wt-1");
        for recorded in [
            "/elsewhere/wt-1",
            "/projects/app/.pu/worktrees/wt-2",
            "/projects/app/.pu/worktrees/nested/wt-1",
            "/projects/app",
        ] {
            assert_eq!(
                layout().locate("wt-1", Some(Path::new(recorded))),
                expected,
                "{recorded}"
            );
        }
        assert_eq!(layout().locate("wt-1", None), expected);
    }

    #[test]
    fn given_a_legacy_worktree_should_trash_it_in_the_project() {
        assert_eq!(
            layout().trash_for(Path::new("/projects/app/.pu/worktrees/wt-1")),
            PathBuf::from("/projects/app/.pu/trash")
        );
        assert_eq!(
            layout().trash_dirs(),
            vec![PathBuf::from("/projects/app/.pu/trash")]
        );
    }

    #[test]
    fn given_a_worktree_in_another_home_should_trash_it_beside_itself() {
        assert_eq!(
            layout().trash_for(Path::new("/home/u/.pu/worktrees/app-1/wt-1")),
            PathBuf::from("/home/u/.pu/worktrees/app-1/.trash")
        );
    }

    #[test]
    fn given_paths_on_disk_should_find_only_those_strictly_inside_a_home() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("app");
        let layout = WorktreeLayout::for_project(&root);
        let wt = layout.new_path("wt-1");
        std::fs::create_dir_all(wt.join("src")).unwrap();
        let home = layout.home().canonical().unwrap();
        assert_eq!(layout.home_containing(&wt), Some(home.clone()));
        assert_eq!(layout.home_containing(&wt.join("src")), Some(home));
        assert_eq!(layout.home_containing(layout.home()), None);
        assert_eq!(layout.home_containing(&root), None);
        assert_eq!(layout.home_containing(&root.join("missing")), None);
    }
}
