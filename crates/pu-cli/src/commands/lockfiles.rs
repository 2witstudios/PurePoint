//! Lockfiles above a checkout. Next.js (`next/dist/lib/find-root.js`) walks
//! up from the app and takes the highest folder holding one of
//! [`NEXT_ROOT_LOCKFILES`] as its root, and Turbopack then watches that whole
//! tree: a stray `~/pnpm-lock.yaml` makes a dev server index the home folder.
//! Worktrees live in the project's worktree home, outside the checkout, so
//! only a home set inside the checkout (`worktrees.dir`) puts the main
//! checkout's own lockfile above a worktree.
//!
//! [`candidates_above`] lists the paths to look at and [`findings`] judges the
//! ones that exist; both are pure, so the rules are tested without touching
//! the real home folder.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use owo_colors::OwoColorize;
use serde::Serialize;

pub const NEXT_ROOT_LOCKFILES: [&str; 5] = [
    "pnpm-lock.yaml",
    "package-lock.json",
    "yarn.lock",
    "bun.lock",
    "bun.lockb",
];

const CHECK: &str = "lockfile above";
const FIX: &str = "remove the stray lockfile, or pin `turbopack.root` (and `outputFileTracingRoot`) to the app folder in next.config";
const LAYOUT_FIX: &str = "set `worktrees.dir` in .pu/config.yaml to a folder outside the checkout (or remove it for ~/.pu/worktrees), or pin `turbopack.root` (and `outputFileTracingRoot`) to the app folder in each Next.js app's next.config";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Ok,
    Warn,
    /// Worth knowing, but nothing to fix on its own.
    Note,
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Warn => "warn",
            Status::Note => "note",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub check: String,
    pub status: Status,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

impl Finding {
    fn new(check: &str, status: Status, detail: impl Into<String>) -> Self {
        Finding {
            check: check.to_string(),
            status,
            detail: detail.into(),
            fix: None,
        }
    }

    fn ok(check: &str, detail: impl Into<String>) -> Self {
        Self::new(check, Status::Ok, detail)
    }

    fn warn(check: &str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Finding {
            fix: Some(fix.into()),
            ..Self::new(check, Status::Warn, detail)
        }
    }
}

/// Every lockfile path in a folder above `checkout`, nearest first. A lockfile
/// in the checkout itself is not one of them.
pub fn candidates_above(checkout: &Path) -> Vec<PathBuf> {
    checkout
        .ancestors()
        .skip(1)
        .flat_map(|folder| NEXT_ROOT_LOCKFILES.iter().map(|name| folder.join(name)))
        .collect()
}

/// Judge the lockfiles found (`present`) above the project root and its
/// worktrees. A lockfile above the project is reported once, not again for
/// every worktree; one in a checkout that holds worktrees is one note about
/// the layout.
pub fn findings(
    project_root: &Path,
    worktrees: &[PathBuf],
    present: &BTreeSet<PathBuf>,
) -> Vec<Finding> {
    let checkouts: Vec<&Path> = std::iter::once(project_root)
        .chain(worktrees.iter().map(PathBuf::as_path))
        .collect();
    let mut seen = BTreeSet::new();
    let mut warnings = Vec::new();
    // Checkout folder → its lockfiles and the worktrees beneath it.
    let mut layout: BTreeMap<&Path, (Vec<String>, usize)> = BTreeMap::new();
    for checkout in &checkouts {
        let mut holders = BTreeSet::new();
        for candidate in candidates_above(checkout) {
            if !present.contains(&candidate) {
                continue;
            }
            let (Some(folder), Some(name)) = (candidate.parent(), candidate.file_name()) else {
                continue;
            };
            let name = name.to_string_lossy();
            if let Some(holder) = checkouts.iter().find(|c| **c == folder) {
                holders.insert(*holder);
                if seen.insert(candidate.clone()) {
                    layout.entry(*holder).or_default().0.push(name.into_owned());
                }
            } else if seen.insert(candidate.clone()) {
                warnings.push(Finding::warn(
                    CHECK,
                    format!(
                        "{name} in {} is above {}: Next.js takes that folder as its root and Turbopack watches all of it",
                        folder.display(),
                        checkout.display()
                    ),
                    FIX,
                ));
            }
        }
        for holder in holders {
            layout.entry(holder).or_default().1 += 1;
        }
    }
    let notes = layout.into_iter().map(|(folder, (names, below))| Finding {
        fix: Some(LAYOUT_FIX.into()),
        ..Finding::new(
            "worktree layout",
            Status::Note,
            format!(
                "{} in {} is above {below} {}: worktrees.dir puts worktrees inside the checkout, so a Next.js app in a worktree takes {} as its root unless it pins one",
                names.join(", "),
                folder.display(),
                if below == 1 { "worktree" } else { "worktrees" },
                folder.display()
            ),
        )
    });
    warnings.extend(notes);
    if warnings.is_empty() {
        let count = worktrees.len();
        warnings.push(Finding::ok(
            CHECK,
            format!(
                "none above the project or its {count} {}",
                if count == 1 { "worktree" } else { "worktrees" }
            ),
        ));
    }
    warnings
}

/// The project a path belongs to: a worktree (or a folder inside one)
/// resolves to the project its worktree home's marker names; any other path
/// is its own.
pub fn project_of(path: &Path) -> PathBuf {
    pu_core::worktree_layout::project_for_worktree(path).unwrap_or_else(|| path.to_path_buf())
}

/// The section `pu doctor` prints after the agents.
pub fn render(findings: &[Finding], color: bool) -> String {
    format!(
        "Lockfiles above the project (Next.js takes the highest folder with one as its root):\n{}",
        render_findings(findings, color)
    )
}

/// One finding per line, its fix beneath it.
fn render_findings(findings: &[Finding], color: bool) -> String {
    let mut out = String::new();
    let width = findings.iter().map(|f| f.check.len()).max().unwrap_or(0);
    for finding in findings {
        let label = format!("{:<4}", finding.status.label());
        let label = if color {
            match finding.status {
                Status::Ok => label.green().to_string(),
                Status::Warn => label.yellow().to_string(),
                Status::Note => label.cyan().to_string(),
            }
        } else {
            label
        };
        out.push_str(&format!(
            "  {label}  {:<width$}  {}\n",
            finding.check, finding.detail
        ));
        if let Some(fix) = &finding.fix {
            out.push_str(&format!("        {:<width$}  fix: {fix}\n", ""));
        }
    }
    out
}

/// Look on disk: the project that holds `path`, its worktrees from the
/// manifest that still exist, and every lockfile above any of them.
pub fn check(path: &Path) -> Vec<Finding> {
    let project_root = project_of(path);
    let worktrees: Vec<PathBuf> = pu_core::manifest::read_manifest(&project_root)
        .map(|manifest| {
            manifest
                .worktrees
                .values()
                .map(|worktree| PathBuf::from(&worktree.path))
                .filter(|worktree| worktree.is_dir())
                .collect()
        })
        .unwrap_or_default();
    let present = std::iter::once(&project_root)
        .chain(&worktrees)
        .flat_map(|checkout| candidates_above(checkout))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|candidate| candidate.is_file())
        .collect();
    findings(&project_root, &worktrees, &present)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(paths: &[&str]) -> BTreeSet<PathBuf> {
        paths.iter().map(PathBuf::from).collect()
    }

    fn worktree(id: &str) -> PathBuf {
        PathBuf::from(format!("/Users/me/.pu/worktrees/app-1a2b3c4d/{id}"))
    }

    /// A worktree in a home `worktrees.dir` put inside the checkout.
    fn inside_worktree(id: &str) -> PathBuf {
        PathBuf::from(format!("/Users/me/code/app/trees/{id}"))
    }

    const ROOT: &str = "/Users/me/code/app";

    #[test]
    fn given_a_checkout_should_list_each_lockfile_name_in_every_folder_above_it() {
        // given
        let checkout = Path::new("/Users/me/app");

        // when
        let candidates = candidates_above(checkout);

        // then: three folders above, five names each, nearest folder first
        assert_eq!(candidates.len(), 15);
        assert_eq!(candidates[0], PathBuf::from("/Users/me/pnpm-lock.yaml"));
        assert_eq!(candidates[14], PathBuf::from("/bun.lockb"));
        assert!(
            !candidates.iter().any(|path| path.starts_with(checkout)),
            "{candidates:?}"
        );
    }

    #[test]
    fn given_a_lockfile_in_the_home_folder_should_warn_with_folder_file_and_fix() {
        // given
        let present = set(&["/Users/me/pnpm-lock.yaml"]);

        // when
        let found = findings(Path::new(ROOT), &[], &present);

        // then
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].status, Status::Warn);
        assert!(
            found[0].detail.contains("pnpm-lock.yaml in /Users/me"),
            "{found:#?}"
        );
        let fix = found[0].fix.as_deref().unwrap_or_default();
        assert!(fix.contains("remove"), "{fix}");
        assert!(fix.contains("turbopack.root"), "{fix}");
        assert!(fix.contains("outputFileTracingRoot"), "{fix}");
    }

    #[test]
    fn given_only_lockfiles_inside_the_checkouts_should_pass() {
        // given: the main checkout's own lockfile, and no worktrees
        let present = set(&["/Users/me/code/app/pnpm-lock.yaml"]);

        // when
        let found = findings(Path::new(ROOT), &[], &present);

        // then
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].status, Status::Ok);
    }

    #[test]
    fn given_a_lockfile_above_the_project_should_not_repeat_it_for_each_worktree() {
        // given
        let present = set(&["/Users/me/yarn.lock"]);
        let worktrees = [worktree("wt-a"), worktree("wt-b")];

        // when
        let found = findings(Path::new(ROOT), &worktrees, &present);

        // then
        assert_eq!(found.len(), 1, "{found:#?}");
        assert!(
            found[0].detail.contains("yarn.lock in /Users/me"),
            "{found:#?}"
        );
    }

    #[test]
    fn given_worktrees_outside_the_checkout_should_not_see_its_lockfile() {
        // given: the default home, ~/.pu/worktrees/<key>
        let present = set(&["/Users/me/code/app/pnpm-lock.yaml"]);
        let worktrees = [worktree("wt-a"), worktree("wt-b")];

        // when
        let found = findings(Path::new(ROOT), &worktrees, &present);

        // then
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].status, Status::Ok);
    }

    #[test]
    fn given_the_main_checkout_lockfile_above_worktrees_should_note_the_layout_once() {
        // given
        let present = set(&[
            "/Users/me/code/app/pnpm-lock.yaml",
            "/Users/me/code/app/bun.lock",
        ]);
        let worktrees = [
            inside_worktree("wt-a"),
            inside_worktree("wt-b"),
            inside_worktree("wt-c"),
        ];

        // when
        let found = findings(Path::new(ROOT), &worktrees, &present);

        // then: one note naming both files and the worktree layout
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].status, Status::Note);
        assert!(found[0].detail.contains("pnpm-lock.yaml"), "{found:#?}");
        assert!(found[0].detail.contains("bun.lock"), "{found:#?}");
        assert!(found[0].detail.contains("worktrees.dir"), "{found:#?}");
        assert!(found[0].detail.contains("3 worktrees"), "{found:#?}");
        let fix = found[0].fix.as_deref().unwrap_or_default();
        assert!(fix.contains("turbopack.root"), "{fix}");
    }

    #[test]
    fn given_a_lockfile_between_a_worktree_and_the_project_should_warn_once() {
        // given: a stray lockfile in the worktree home itself
        let present = set(&["/Users/me/.pu/worktrees/app-1a2b3c4d/package-lock.json"]);
        let worktrees = [worktree("wt-a"), worktree("wt-b")];

        // when
        let found = findings(Path::new(ROOT), &worktrees, &present);

        // then
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].status, Status::Warn);
        assert!(
            found[0]
                .detail
                .contains("package-lock.json in /Users/me/.pu/worktrees/app-1a2b3c4d"),
            "{found:#?}"
        );
    }

    #[test]
    fn given_lockfiles_above_project_and_in_main_checkout_should_report_both() {
        // given
        let present = set(&[
            "/Users/me/pnpm-lock.yaml",
            "/Users/me/code/app/pnpm-lock.yaml",
        ]);
        let worktrees = [inside_worktree("wt-a")];

        // when
        let found = findings(Path::new(ROOT), &worktrees, &present);

        // then
        let statuses: Vec<Status> = found.iter().map(|f| f.status).collect();
        assert_eq!(statuses, vec![Status::Warn, Status::Note], "{found:#?}");
    }

    #[test]
    fn given_a_worktree_path_should_resolve_the_project_that_holds_it() {
        // given: a project whose home (worktrees.dir, in the temp folder)
        // has its marker
        let temp = tempfile::tempdir().unwrap();
        let base = pu_core::canon::canonicalize(temp.path()).unwrap();
        let root = base.join("app");
        std::fs::create_dir_all(pu_core::paths::pu_dir(&root)).unwrap();
        std::fs::write(
            pu_core::paths::config_path(&root),
            format!(
                "worktrees:\n  dir: {:?}\n",
                base.join("trees").to_string_lossy()
            ),
        )
        .unwrap();
        let layout = pu_core::worktree_layout::WorktreeLayout::for_project(&root).unwrap();
        layout.ensure_home().unwrap();
        let inside = layout.new_path("wt-a").join("crates/x");
        std::fs::create_dir_all(&inside).unwrap();

        // when
        let project = project_of(&inside);

        // then
        assert_eq!(project, root);
        assert_eq!(project_of(&root), root);
    }

    #[test]
    fn given_findings_should_render_a_titled_section_with_fixes() {
        // given
        let found = findings(Path::new(ROOT), &[], &set(&["/Users/me/pnpm-lock.yaml"]));

        // when
        let text = render(&found, false);

        // then
        let lines: Vec<&str> = text.lines().collect();
        assert!(
            lines[0].starts_with("Lockfiles above the project"),
            "{text}"
        );
        assert!(
            lines[1].contains("warn") && lines[1].contains("pnpm-lock.yaml in /Users/me"),
            "{text}"
        );
        assert!(
            lines[2].contains("fix: remove the stray lockfile"),
            "{text}"
        );
    }
}
