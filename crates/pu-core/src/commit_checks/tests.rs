use CommitCheckPhase::{BeforeCommit, BeforePush};
use tempfile::TempDir;

use super::*;

struct Project {
    dir: TempDir,
}

impl Project {
    fn new(config: &str) -> Self {
        let dir = TempDir::new().unwrap();
        std::fs::create_dir_all(paths::triggers_dir(dir.path())).unwrap();
        let project = Self { dir };
        project.write(config);
        project
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn write(&self, config: &str) {
        std::fs::write(paths::config_path(self.root()), config).unwrap();
    }

    fn config(&self) -> String {
        std::fs::read_to_string(paths::config_path(self.root())).unwrap()
    }

    fn switches(&self) -> PathBuf {
        self.root().join("commit-checks.json")
    }

    fn list(&self) -> Vec<CommitCheck> {
        list(self.root(), &self.switches()).unwrap()
    }

    fn set(&self, phase: CommitCheckPhase, command: &str, on: bool) -> Result<(), PuError> {
        set(self.root(), &self.switches(), phase, command, on)
    }

    /// Move the old triggers on a machine where Git ran `enforced`'s checks.
    fn migrate(&self, enforced: &[CommitCheckPhase]) -> Migration {
        migrate_triggers(self.root(), &self.switches(), enforced).unwrap()
    }

    fn on(&self) -> Vec<bool> {
        self.list().iter().map(|check| check.enabled).collect()
    }

    fn trigger(&self, name: &str, content: &str) -> PathBuf {
        let path = paths::triggers_dir(self.root()).join(format!("{name}.yaml"));
        std::fs::write(&path, content).unwrap();
        path
    }
}

fn check(phase: CommitCheckPhase, command: &str, timeout_secs: u64) -> CommitCheck {
    CommitCheck {
        phase,
        command: command.into(),
        timeout_secs,
        enabled: false,
        error: None,
    }
}

#[test]
fn given_checks_should_list_them_in_order_turned_off() {
    let project = Project::new(
        "commitChecks:\n  beforePush: [{ run: cargo clippy, timeout: 10m }]\n  beforeCommit: [\"cargo fmt --check\"]\n",
    );
    assert_eq!(
        project.list(),
        [
            check(BeforeCommit, "cargo fmt --check", 300),
            check(BeforePush, "cargo clippy", 600)
        ]
    );
    assert_eq!(
        time_limit(project.root(), BeforePush),
        Duration::from_secs(600)
    );
}

#[test]
fn given_no_checks_or_no_config_should_list_nothing() {
    let project = Project::new("defaultAgent: claude\ncommitChecks:\n");
    assert!(project.list().is_empty());
    std::fs::remove_file(paths::config_path(project.root())).unwrap();
    assert!(project.list().is_empty());
}

#[test]
fn given_an_entry_that_cannot_run_should_list_it_with_the_reason() {
    for (entry, command, reason) in [
        ("''", "", "the command is empty"),
        ("42", "", "`42` is not a command"),
        ("{ timeout: 1m }", "", "`run` must name a command"),
        (
            "{ run: a, timeout: 5 }",
            "a",
            "timeout: `5` is not a time like 90s, 10m or 1h",
        ),
        (
            "{ run: a, retries: 2 }",
            "a",
            "unknown field `retries`: use run and timeout",
        ),
    ] {
        let project = Project::new(&format!("commitChecks:\n  beforeCommit: [{entry}]\n"));
        let checks = project.list();
        assert_eq!(checks.len(), 1, "{entry}");
        assert_eq!(checks[0].command, command, "{entry}");
        assert_eq!(checks[0].error.as_deref(), Some(reason), "{entry}");
    }
}

#[test]
fn given_a_section_that_cannot_be_read_should_list_the_reason() {
    for (config, reason) in [
        ("commitChecks: [a]\n", "must hold a beforeCommit"),
        (
            "commitChecks:\n  beforeCommit: a\n",
            "`beforeCommit` must be a list",
        ),
        (
            "commitChecks:\n  beforeMerge: [a]\n",
            "unknown field `beforeMerge`",
        ),
        ("commitChecks: [\n", "not valid YAML"),
        ("commitChecks:\n  beforeCommit: [a, a]\n", "listed twice"),
    ] {
        let checks = Project::new(config).list();
        assert!(
            checks
                .iter()
                .any(|check| check.error.as_deref().is_some_and(|e| e.contains(reason))),
            "{config}: {checks:?}"
        );
    }
}

#[test]
fn given_a_check_turned_on_should_stay_on_only_for_that_phase_and_exact_command() {
    let project = Project::new("commitChecks:\n  beforeCommit: [make]\n  beforePush: [make]\n");
    project.set(BeforeCommit, "make", true).unwrap();
    let on = |project: &Project| -> Vec<bool> {
        project.list().iter().map(|check| check.enabled).collect()
    };
    assert_eq!(on(&project), [true, false]);

    project.write("commitChecks:\n  beforeCommit: [make all]\n");
    assert_eq!(on(&project), [false]);

    project.write("commitChecks:\n  beforeCommit: [make]\n");
    project.set(BeforeCommit, "make", false).unwrap();
    assert_eq!(on(&project), [false]);
}

#[test]
fn given_two_projects_should_switch_each_on_its_own() {
    let config = "commitChecks:\n  beforeCommit: [make]\n";
    let (one, two) = (Project::new(config), Project::new(config));
    set(one.root(), &one.switches(), BeforeCommit, "make", true).unwrap();
    assert!(!list(two.root(), &one.switches()).unwrap()[0].enabled);
}

#[test]
fn given_a_check_that_cannot_run_should_not_turn_it_on() {
    let project = Project::new("commitChecks:\n  beforeCommit: [{ run: make, timeout: soon }]\n");
    for (command, reason) in [("make", "timeout"), ("other", "is not in beforeCommit")] {
        let error = project.set(BeforeCommit, command, true).unwrap_err();
        assert!(error.to_string().contains(reason), "{error}");
    }
    assert!(!project.list()[0].enabled);
}

#[test]
fn given_a_config_broken_after_a_check_was_turned_on_should_keep_it_on_and_invalid() {
    let project = Project::new("commitChecks:\n  beforeCommit: [make]\n");
    project.set(BeforeCommit, "make", true).unwrap();
    for config in ["commitChecks: [\n", "commitChecks:\n  beforeCommit: make\n"] {
        project.write(config);
        let first = project.list().remove(0);
        assert_eq!((first.command.as_str(), first.enabled), ("make", true));
        assert!(first.error.is_some());
    }
    // It can still be turned off.
    project.set(BeforeCommit, "make", false).unwrap();
    assert!(!project.list()[0].enabled);
}

#[test]
fn given_a_damaged_switch_file_should_fail_and_not_replace_it() {
    let project = Project::new("commitChecks:\n  beforeCommit: [make]\n");
    std::fs::write(project.switches(), "not json").unwrap();
    assert!(list(project.root(), &project.switches()).is_err());
    assert!(project.set(BeforeCommit, "make", true).is_err());
    assert_eq!(
        std::fs::read_to_string(project.switches()).unwrap(),
        "not json"
    );
}

const FORMAT: &str = "name: format\non: pre_commit\nsequence:\n  - gate: { run: cargo fmt --check }\n  - gate: { run: 'echo {{WHO}}: \"hi\"' }\n    max_retries: 2\nvariables: { WHO: me }\n";
const PUSH: &str = "name: push\n'on': pre_push\nsequence:\n- gate:\n    run: |\n      make test\n";

#[test]
fn given_old_hook_triggers_should_become_checks_turned_off_and_be_deleted() {
    let config = "# ours\ndefaultAgent: claude # the best\n\nenvFiles:\n- .env\n";
    let project = Project::new(config);
    let old = [
        project.trigger("format", FORMAT),
        project.trigger("push", PUSH),
    ];
    let idle = project.trigger(
        "idle",
        "name: idle\non: agent_idle\nsequence:\n  - inject: hi\n",
    );

    let migration = project.migrate(&[]);

    assert_eq!(migration.converted, old);
    assert!(migration.left.is_empty());
    assert!(old.iter().all(|path| !path.exists()));
    assert!(idle.exists());
    assert_eq!(
        project.list(),
        [
            check(BeforeCommit, "cargo fmt --check", 300),
            check(BeforeCommit, "echo me: \"hi\"", 300),
            check(BeforePush, "make test", 300),
        ]
    );
    let migrated = project.config();
    assert!(migrated.starts_with(config), "{migrated}");

    // Nothing is left to do the next time.
    assert!(project.migrate(&[]).converted.is_empty());
    assert_eq!(project.config(), migrated);
}

#[test]
fn given_checks_already_in_the_config_should_add_the_others_and_keep_every_line() {
    for config in [
        "",
        "{}\n",
        "commitChecks:\n",
        "commitChecks:\n  beforePush:\n",
        "commitChecks:\n  beforeCommit: []\n",
        "commitChecks:\n    # quick\n    beforeCommit: [ls, { run: pwd }] # both\nsetup: make\n",
        "commitChecks:\n  beforeCommit:\n  # first\n  - ls # list\n\n  - run: pwd\n    timeout: 1m\n# end\nsetup: make\n",
        "setup: make\r\ncommitChecks:\r\n  beforePush:\r\n    - ls\r\n",
    ] {
        let project = Project::new(config);
        project.trigger("format", FORMAT);
        project.trigger("push", PUSH);

        let migration = project.migrate(&[]);

        assert_eq!(migration.converted.len(), 2, "{config}: {migration:?}");
        let migrated = project.config();
        for part in [
            "# quick",
            "# both",
            "# first",
            "ls # list",
            "timeout: 1m",
            "# end",
            "setup: make",
        ] {
            assert_eq!(config.contains(part), migrated.contains(part), "{migrated}");
        }
        let checks = project.list();
        assert!(checks.iter().all(|check| check.error.is_none()));
        assert_eq!(checks[0].command, "cargo fmt --check");
        assert_eq!(checks[1].command, "echo me: \"hi\"");
        for command in ["ls", "pwd"].iter().filter(|c| config.contains(**c)) {
            assert!(checks.iter().any(|check| check.command == *command));
        }
    }
}

#[test]
fn given_checks_another_machine_already_moved_should_only_delete_the_files() {
    let config = "commitChecks:\n  beforePush: [{ run: make test, timeout: 1h }]\n";
    let project = Project::new(config);
    let old = project.trigger("push", PUSH);
    project.migrate(&[]);
    assert!(!old.exists());
    assert_eq!(project.config(), config);
}

#[test]
fn given_a_hook_trigger_that_cannot_be_a_check_should_leave_it_as_it_is() {
    let project = Project::new("defaultAgent: claude\n");
    let steps = [
        "[{ gate: cargo test }]",
        "[{ spawn: { template: review } }]",
        "[{ inject: /review }]",
        "[{ gate: { run: make }, inject: /review }]",
        "[{ gate: { run: make, expect_exit: 2 } }]",
        "[{ gate: { run: ' ' } }]",
        "[]",
    ];
    for (index, steps) in steps.iter().enumerate() {
        project.trigger(
            &index.to_string(),
            &format!("name: x\non: pre_commit\nsequence: {steps}\n"),
        );
    }
    let migration = project.migrate(&[]);
    assert!(migration.converted.is_empty());
    assert_eq!(migration.left.len(), steps.len());
    assert!(migration.left.iter().all(|(path, _)| path.exists()));
    assert_eq!(project.config(), "defaultAgent: claude\n");
}

#[test]
fn given_a_config_that_cannot_be_added_to_should_leave_it_and_the_files() {
    for config in ["{ defaultAgent: claude }\n", "commitChecks: [\n", "- a\n"] {
        let project = Project::new(config);
        let old = project.trigger("push", PUSH);
        let migration = project.migrate(&[]);
        assert_eq!(migration.left.len(), 1, "{config}");
        assert!(old.exists());
        assert_eq!(project.config(), config);
    }
}

#[test]
fn given_checks_git_was_running_should_turn_only_those_on() {
    let project = Project::new("commitChecks:\n  beforeCommit: [make]\n");
    project.trigger("format", FORMAT);
    project.trigger("push", PUSH);
    let migration = project.migrate(&[BeforeCommit]);
    assert_eq!(migration.turned_on, 2);
    // A check that was in the config already never ran here.
    assert_eq!(project.on(), [true, true, false, false]);
}

#[test]
fn given_a_file_that_comes_back_later_should_leave_its_checks_off() {
    for first in [Some(FORMAT), None] {
        let project = Project::new("");
        if let Some(first) = first {
            project.trigger("format", first);
        }
        project.migrate(&[BeforeCommit]);
        for check in project.list() {
            project.set(check.phase, &check.command, false).unwrap();
        }
        let old = project.trigger("format", FORMAT);
        assert_eq!(project.migrate(&[BeforeCommit]).turned_on, 0);
        assert!(!old.exists());
        assert_eq!(project.on(), [false, false]);
    }
}

/// Every point the daemon can be stopped at: after the switches, and after
/// the config, with the old files still there.
#[test]
fn given_a_migration_cut_short_should_still_turn_its_checks_on() {
    let project = Project::new("");
    let old = project.trigger("format", FORMAT);
    project.migrate(&[BeforeCommit]);
    let (config, switches) = (project.config(), project.switches());
    for (config, seen) in [("", true), (&config, true), (&config, false)] {
        project.write(config);
        project.trigger("format", FORMAT);
        if !seen {
            std::fs::remove_file(&switches).unwrap();
        }
        // The hooks may be gone by now, once the switches are written.
        let enforced: &[_] = if seen { &[] } else { &[BeforeCommit] };
        project.migrate(enforced);
        assert_eq!(project.on(), [true, true]);
        assert!(!old.exists());
    }
}

#[test]
fn given_a_config_that_cannot_be_added_to_should_turn_the_check_on_once_it_can() {
    let project = Project::new("{ defaultAgent: claude }\n");
    let old = project.trigger("push", PUSH);
    assert_eq!(project.migrate(&[BeforePush]).left.len(), 1);
    assert!(old.exists() && project.list().is_empty());
    project.write("defaultAgent: claude\n");
    project.migrate(&[]);
    assert_eq!(project.on(), [true]);
    assert!(!old.exists());
}

#[test]
fn given_switches_that_cannot_be_read_should_leave_everything_as_it_is() {
    let project = Project::new("");
    let old = project.trigger("push", PUSH);
    std::fs::write(project.switches(), "not json").unwrap();
    assert!(migrate_triggers(project.root(), &project.switches(), &[BeforePush]).is_err());
    assert!(old.exists());
    assert_eq!(project.config(), "");
}

#[test]
fn given_a_file_that_cannot_be_read_should_still_move_the_others() {
    let project = Project::new("");
    let bad = paths::triggers_dir(project.root()).join("bad.yaml");
    std::fs::write(&bad, b"name: \xff\n").unwrap();
    let old = project.trigger("push", PUSH);
    let migration = project.migrate(&[]);
    assert_eq!(migration.converted, [old]);
    assert_eq!(migration.left.len(), 1);
    assert_eq!(migration.left[0].0, bad);
    assert!(bad.exists());
}
