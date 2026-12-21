use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::*;

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    home: SkillHome,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = crate::canon::canonicalize(temp.path()).unwrap();
        let home = SkillHome::under(&root.join("home"), None);
        Self {
            _temp: temp,
            root,
            home,
        }
    }
}

/// A skill folder at `dir` whose files were last modified `age_secs` ago.
fn skill(dir: &Path, name: &str, body: &str, age_secs: u64) {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join("SKILL.md");
    std::fs::write(
        &path,
        format!("---\nname: {name}\ndescription: {body}\n---\n\n{body}\n"),
    )
    .unwrap();
    let time = SystemTime::now() - Duration::from_secs(age_secs);
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(time)
        .unwrap();
}

fn body(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("SKILL.md")).unwrap()
}

#[cfg(unix)]
fn symlink(target: &Path, link: &Path) {
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[test]
fn given_identical_copies_should_collapse_into_one_and_link_it_for_claude() {
    let f = Fixture::new();
    skill(&f.home.agents.join("review"), "review", "Review PRs", 100);
    skill(&f.home.claude.join("review"), "review", "Review PRs", 10);
    skill(&f.home.codex.join("review"), "review", "Review PRs", 5);

    sync_global(&f.home).unwrap();

    assert!(body(&f.home.agents.join("review")).contains("Review PRs"));
    assert!(tree::is_link(&f.home.claude.join("review")));
    assert!(f.home.codex.join("review").symlink_metadata().is_err());
    assert!(conflicts(&f.home, None).is_empty());
    assert!(!f.home.conflicts().exists());
}

#[test]
fn given_differing_copies_should_keep_the_newest_and_park_the_rest() {
    let f = Fixture::new();
    skill(&f.home.agents.join("review"), "review", "old shared", 300);
    skill(&f.home.claude.join("review"), "review", "newest claude", 10);
    skill(&f.home.codex.join("review"), "review", "codex", 200);

    sync_global(&f.home).unwrap();

    assert!(body(&f.home.agents.join("review")).contains("newest claude"));
    assert!(tree::is_link(&f.home.claude.join("review")));
    let parked = f.home.conflicts().join("review");
    assert!(body(&parked.join("agents")).contains("old shared"));
    assert!(body(&parked.join("codex")).contains("codex"));

    let found = conflicts(&f.home, None);
    assert_eq!(found.len(), 1);
    let conflict = &found[0];
    assert_eq!(conflict.id, "review");
    assert!(!conflict.builtin);
    assert_eq!(conflict.current.description, "newest claude");
    let mut sources: Vec<_> = conflict.parked.iter().map(|c| c.source.as_str()).collect();
    sources.sort_unstable();
    assert_eq!(sources, ["agents", "codex"]);

    // The person picks the copy that was in ~/.agents/skills.
    resolve_conflict(&f.home, "review", "agents").unwrap();
    assert!(body(&f.home.agents.join("review")).contains("old shared"));
    assert!(!parked.exists());
    assert!(conflicts(&f.home, None).is_empty());
    assert!(body(&f.home.claude.join("review")).contains("old shared"));
}

#[test]
fn given_a_conflict_kept_as_is_should_delete_the_parked_copies() {
    let f = Fixture::new();
    skill(&f.home.agents.join("review"), "review", "shared", 10);
    skill(&f.home.claude.join("review"), "review", "claude", 300);
    sync_global(&f.home).unwrap();
    assert!(body(&f.home.agents.join("review")).contains("shared"));

    resolve_conflict(&f.home, "review", SKILL_CURRENT).unwrap();
    assert!(body(&f.home.agents.join("review")).contains("shared"));
    assert!(!f.home.conflicts().join("review").exists());
    assert!(resolve_conflict(&f.home, "review", SKILL_CURRENT).is_err());
}

#[test]
#[cfg(unix)]
fn given_claude_already_links_the_shared_skill_should_leave_it() {
    let f = Fixture::new();
    skill(&f.home.agents.join("review"), "review", "Review PRs", 100);
    symlink(&f.home.agents.join("review"), &f.home.claude.join("review"));

    let notes = sync_global(&f.home).unwrap();

    assert!(tree::is_link(&f.home.claude.join("review")));
    assert!(body(&f.home.agents.join("review")).contains("Review PRs"));
    assert!(conflicts(&f.home, None).is_empty());
    assert!(
        !notes.iter().any(|note| note.contains("\"review\"")),
        "{notes:?}"
    );
}

#[test]
#[cfg(unix)]
fn given_a_skill_that_is_the_persons_own_link_should_move_the_link_not_its_target() {
    let f = Fixture::new();
    let repo = f.root.join("repo/skills/handoff");
    skill(&repo, "handoff", "Hand off a PR", 50);
    // A relative link: moving it as is would break it.
    std::fs::create_dir_all(&f.home.claude).unwrap();
    std::os::unix::fs::symlink(
        Path::new("../../../repo/skills/handoff"),
        f.home.claude.join("handoff"),
    )
    .unwrap();
    assert!(is_skill_dir(&f.home.claude.join("handoff")));

    sync_global(&f.home).unwrap();

    let moved = f.home.agents.join("handoff");
    assert!(tree::is_link(&moved));
    assert!(body(&moved).contains("Hand off a PR"));
    assert!(body(&f.home.claude.join("handoff")).contains("Hand off a PR"));
    assert!(repo.join("SKILL.md").is_file());

    // Deleting it removes the person's link, never their repository's folder.
    delete(&f.home, "handoff", None).unwrap();
    assert!(repo.join("SKILL.md").is_file());
    assert!(f.home.claude.join("handoff").symlink_metadata().is_err());
}

#[test]
#[cfg(unix)]
fn given_broken_links_should_leave_the_persons_and_replace_or_drop_ours() {
    let f = Fixture::new();
    // The person's broken link to somewhere else: not a skill, never moved.
    symlink(&f.root.join("gone"), &f.home.claude.join("old"));
    // A stale link of ours to a shared skill that was deleted.
    symlink(
        &f.home.agents.join("deleted"),
        &f.home.claude.join("deleted"),
    );
    // A broken link where a shared skill now has the name.
    skill(&f.home.agents.join("review"), "review", "Review PRs", 10);
    symlink(&f.root.join("nowhere"), &f.home.claude.join("review"));

    sync_global(&f.home).unwrap();

    assert!(tree::is_link(&f.home.claude.join("old")));
    assert!(f.home.agents.join("old").symlink_metadata().is_err());
    assert!(f.home.claude.join("deleted").symlink_metadata().is_err());
    assert!(body(&f.home.claude.join("review")).contains("Review PRs"));
}

#[test]
fn given_a_claude_only_skill_after_the_merge_should_leave_it_alone() {
    let f = Fixture::new();
    skill(&f.home.agents.join("review"), "review", "Review PRs", 10);
    sync_global(&f.home).unwrap();
    assert!(State::load(&f.home).merged);

    // Added to Claude's folder afterwards: the person's Claude-only skill.
    skill(&f.home.claude.join("claude-only"), "claude-only", "Mine", 5);
    // And their own folder under a shared skill's name.
    skill(&f.home.agents.join("lint"), "lint", "Shared lint", 5);
    skill(&f.home.claude.join("lint"), "lint", "Claude lint", 5);

    sync_global(&f.home).unwrap();

    let claude_only = f.home.claude.join("claude-only");
    assert!(!tree::is_link(&claude_only));
    assert!(body(&claude_only).contains("Mine"));
    assert!(
        f.home
            .agents
            .join("claude-only")
            .symlink_metadata()
            .is_err()
    );
    assert!(!tree::is_link(&f.home.claude.join("lint")));
    assert!(body(&f.home.claude.join("lint")).contains("Claude lint"));
}

#[test]
fn given_codex_system_skills_and_non_skills_should_leave_them() {
    let f = Fixture::new();
    skill(
        &f.home.codex.join(".system/imagegen"),
        "imagegen",
        "Codex's",
        5,
    );
    skill(
        &f.home.codex.join("only-codex"),
        "only-codex",
        "Codex skill",
        5,
    );
    std::fs::create_dir_all(f.home.claude.join("notes")).unwrap();
    std::fs::write(f.home.claude.join("notes/README.md"), "not a skill").unwrap();

    sync_global(&f.home).unwrap();

    assert!(f.home.codex.join(".system/imagegen/SKILL.md").is_file());
    assert!(body(&f.home.agents.join("only-codex")).contains("Codex skill"));
    assert!(f.home.codex.join("only-codex").symlink_metadata().is_err());
    assert!(f.home.claude.join("notes/README.md").is_file());
    assert!(tree::is_link(&f.home.claude.join("only-codex")));
}

#[test]
fn given_a_start_should_install_the_builtins_read_only_and_update_only_managed_copies() {
    let f = Fixture::new();
    sync_global(&f.home).unwrap();

    let skills = list(&f.home, None);
    let names: Vec<_> = skills.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["pu", "orchestrate", "design"]);
    assert!(
        skills
            .iter()
            .all(|s| s.read_only && s.scope == SkillScope::Builtin)
    );
    assert!(!skills[0].description.is_empty());
    let pu = f.home.agents.join("pu");
    assert!(pu.join("reference.md").is_file());
    assert!(tree::is_link(&f.home.claude.join("pu")));
    assert!(is_in_builtin(&f.home, &pu.join("SKILL.md")));

    // An older build's copy is replaced.
    std::fs::write(pu.join("SKILL.md"), "stale").unwrap();
    std::fs::write(pu.join(MANAGED_MARKER), "older").unwrap();
    sync_global(&f.home).unwrap();
    assert_eq!(
        body(&pu),
        builtin::builtin("pu").unwrap().file("SKILL.md").unwrap()
    );

    assert!(delete(&f.home, "pu", None).is_err());
}

#[test]
fn given_the_persons_skill_holds_a_builtins_name_should_keep_it_and_ask() {
    let f = Fixture::new();
    skill(
        &f.home.codex.join("orchestrate"),
        "orchestrate",
        "My orchestrate",
        5,
    );

    sync_global(&f.home).unwrap();

    let dir = f.home.agents.join("orchestrate");
    assert!(body(&dir).contains("My orchestrate"));
    assert!(!builtin::is_managed(&dir));
    let found = conflicts(&f.home, None);
    assert_eq!(found.len(), 1);
    assert!(found[0].builtin);
    assert_eq!(found[0].id, "orchestrate");
    let user = list(&f.home, None)
        .into_iter()
        .find(|s| s.name == "orchestrate")
        .unwrap();
    assert_eq!(user.scope, SkillScope::User);

    // Keeping theirs settles it; PurePoint's stays off.
    resolve_conflict(&f.home, "orchestrate", SKILL_CURRENT).unwrap();
    assert!(conflicts(&f.home, None).is_empty());
    sync_global(&f.home).unwrap();
    assert!(body(&dir).contains("My orchestrate"));
}

#[test]
fn given_a_builtin_conflict_resolved_for_purepoint_should_install_the_builtin() {
    let f = Fixture::new();
    skill(&f.home.agents.join("design"), "design", "My design", 5);
    sync_global(&f.home).unwrap();

    resolve_conflict(&f.home, "design", SKILL_BUILTIN).unwrap();

    let dir = f.home.agents.join("design");
    assert!(builtin::is_managed(&dir));
    assert_eq!(
        body(&dir),
        builtin::builtin("design")
            .unwrap()
            .file("SKILL.md")
            .unwrap()
    );
    assert!(conflicts(&f.home, None).is_empty());
}

#[test]
#[cfg(unix)]
fn given_a_project_should_merge_its_claude_skills_and_link_them_relatively() {
    let f = Fixture::new();
    let project = f.root.join("project");
    let (shared, claude) = project_dirs(&project);
    skill(&claude.join("task"), "task", "Plan a slice", 10);
    skill(&shared.join("handoff"), "handoff", "Hand off", 300);
    skill(&claude.join("handoff"), "handoff", "Hand off, newer", 10);

    sync_project(&f.home, &project).unwrap();

    assert!(body(&shared.join("task")).contains("Plan a slice"));
    assert_eq!(
        std::fs::read_link(claude.join("task")).unwrap(),
        Path::new("../../.agents/skills/task")
    );
    assert!(body(&claude.join("task")).contains("Plan a slice"));
    assert!(body(&shared.join("handoff")).contains("newer"));

    // The project's conflict shows with that project only.
    let found = conflicts(&f.home, Some(&project));
    assert_eq!(found.len(), 1);
    assert!(found[0].id.starts_with("handoff@"));
    assert_eq!(
        found[0].project_root.as_deref(),
        Some(project.to_str().unwrap())
    );
    assert!(conflicts(&f.home, None).is_empty());
    assert!(conflicts(&f.home, Some(&f.root.join("other"))).is_empty());

    let skills = list(&f.home, Some(&project));
    let project_skills: Vec<_> = skills
        .iter()
        .filter(|s| s.scope == SkillScope::Project)
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(project_skills, ["handoff", "task"]);

    // Once merged, a project's new Claude-only skill stays.
    skill(&claude.join("mine"), "mine", "Mine", 5);
    sync_project(&f.home, &project).unwrap();
    assert!(!tree::is_link(&claude.join("mine")));
}

#[test]
fn given_create_duplicate_and_delete_should_manage_the_persons_skills() {
    let f = Fixture::new();
    sync_global(&f.home).unwrap();

    let created = create(&f.home, "review", "Review a PR: post a verdict", None).unwrap();
    assert_eq!(created.scope, SkillScope::User);
    assert!(!created.read_only);
    let content = body(&f.home.agents.join("review"));
    assert_eq!(
        frontmatter(&content).description.as_deref(),
        Some("Review a PR: post a verdict")
    );
    assert!(f.home.claude.join("review/SKILL.md").is_file());

    assert!(create(&f.home, "review", "", None).is_err());
    assert!(create(&f.home, "pu", "", None).is_err());
    assert!(create(&f.home, "Bad Name", "", None).is_err());
    assert!(create(&f.home, "../escape", "", None).is_err());

    // Duplicate a built-in to edit it: the copy is theirs.
    let copy = duplicate(&f.home, "pu", None, "my-pu", None).unwrap();
    assert_eq!(copy.scope, SkillScope::User);
    let copied = f.home.agents.join("my-pu");
    assert!(!copied.join(MANAGED_MARKER).exists());
    assert!(copied.join("reference.md").is_file());
    assert_eq!(frontmatter(&body(&copied)).name.as_deref(), Some("my-pu"));

    // Into a project.
    let project = f.root.join("project");
    std::fs::create_dir_all(&project).unwrap();
    let project_copy = duplicate(&f.home, "review", None, "review", Some(&project)).unwrap();
    assert_eq!(project_copy.scope, SkillScope::Project);
    let (info, content, files) = read(&f.home, "review", Some(&project)).unwrap();
    assert_eq!(info.scope, SkillScope::Project);
    assert!(content.contains("name: review"));
    assert_eq!(files, ["SKILL.md"]);

    delete(&f.home, "review", None).unwrap();
    assert!(f.home.agents.join("review").symlink_metadata().is_err());
    assert!(f.home.claude.join("review").symlink_metadata().is_err());
    assert!(delete(&f.home, "review", None).is_err());
}

#[test]
fn given_frontmatter_should_read_folded_descriptions_and_rename() {
    let content = "---\nname: pu\ndescription: >\n  Use when the user\n  asks.\n---\n\n# Body\n";
    let parsed = frontmatter(content);
    assert_eq!(parsed.name.as_deref(), Some("pu"));
    assert_eq!(
        parsed.description.as_deref(),
        Some("Use when the user asks.")
    );
    let renamed = with_name(content, "my-pu");
    assert_eq!(frontmatter(&renamed).name.as_deref(), Some("my-pu"));
    assert!(renamed.ends_with("\n# Body\n"));
    assert_eq!(frontmatter("no frontmatter"), Frontmatter::default());
    assert_eq!(
        frontmatter(&with_name("# Plain\n", "plain"))
            .name
            .as_deref(),
        Some("plain")
    );
}

#[test]
fn given_the_builtins_should_each_declare_their_name_and_a_description() {
    for builtin in builtin::BUILTINS {
        let parsed = frontmatter(builtin.file("SKILL.md").unwrap());
        assert_eq!(parsed.name.as_deref(), Some(builtin.name));
        assert!(parsed.description.is_some_and(|d| !d.is_empty()));
    }
}

/// The `pu` skill and the workspace context note teach the same habits.
#[test]
fn given_the_pu_skill_should_carry_the_shared_workspace_guidance() {
    let skill = builtin::builtin("pu").unwrap().file("SKILL.md").unwrap();
    assert!(skill.contains(crate::guidance::WORKSPACE));
}

#[test]
#[cfg(unix)]
fn given_claude_and_shared_links_to_the_same_checkout_should_collapse_and_delete_both() {
    let f = Fixture::new();
    let repo = f.root.join("repo/brand");
    skill(&repo, "brand", "Brand rules", 50);
    symlink(&repo, &f.home.agents.join("brand"));
    symlink(&repo, &f.home.claude.join("brand"));

    sync_global(&f.home).unwrap();
    assert!(conflicts(&f.home, None).is_empty());
    assert!(body(&f.home.claude.join("brand")).contains("Brand rules"));

    delete(&f.home, "brand", None).unwrap();
    assert!(f.home.agents.join("brand").symlink_metadata().is_err());
    assert!(f.home.claude.join("brand").symlink_metadata().is_err());
    assert!(repo.join("SKILL.md").is_file());
}
