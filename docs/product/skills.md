# Skills

One set of skills reaches every agent, whichever harness runs it (Claude Code, Codex, OpenCode). A skill is a folder with a `SKILL.md` (the [Agent Skills](https://agentskills.io) format): a `name` and `description` in its frontmatter, instructions below, and any files it refers to beside it.

## Where skills live

| Folder | What | Who reads it |
|---|---|---|
| `~/.agents/skills/<name>/` | the person's skills, and PurePoint's built-ins | Codex, OpenCode; Claude through a link |
| `<repo>/.agents/skills/<name>/` | a project's skills, committed with it | Codex, OpenCode; Claude through a link |
| `~/.claude/skills/<name>`, `<repo>/.claude/skills/<name>` | one link per shared skill | Claude Code |

Claude Code reads only its own `.claude/skills` folders, so the daemon links each shared skill there: one symlink per skill (on Windows a symlink, else a directory junction, else a marked copy it keeps current). Anything else in Claude's folder, such as a Claude-only skill the person keeps there, is left alone. A project's links are relative (`../../.agents/skills/<name>`), so they work in every checkout; they show up as ordinary working-tree changes for the person to commit.

There is no per-harness switch: every skill reaches every agent.

## Built-in skills

PurePoint installs three skills into `~/.agents/skills` and updates them with the app:

- **pu**: the `pu` CLI and how to show the person your work (`reference.md` beside it has the full CLI reference).
- **orchestrate**: the Point Guard orchestration manual.
- **design**: designing an interface and showing it in PurePoint.

Their text is in `crates/pu-core/assets/skills/`. Each installed copy carries a `.pu-managed` file with a digest of what PurePoint wrote; the daemon replaces only folders that carry it, so a skill of the person's own is never overwritten. Built-ins are read-only in the Agents hub and to the daemon's file requests; **Duplicate** makes an editable copy under a new name.

If the person's own skill already holds a built-in's name, theirs stays and the built-in is not installed; the hub asks which to keep (`pu skills conflicts`).

These skills replace the Claude plugin earlier versions installed (`pu@purepoint`, from `~/.pu/marketplace`, and `~/.claude/plugins/purepoint` before that). The daemon unregisters it with Claude Code and deletes those folders when it starts.

## The one-time merge

The first time the daemon (on the default socket) starts with skills, it merges the skills found in `~/.claude/skills`, `$CODEX_HOME/skills` (by default `~/.codex/skills`; Codex still reads it) and `~/.agents/skills` into `~/.agents/skills`, by name:

- A skill in one place moves to `~/.agents/skills`. One moved out of Claude's folder comes back as a link; one moved out of Codex's does not, since Codex reads the shared folder (it would otherwise see the skill twice).
- Identical copies collapse into one.
- When copies differ, the most recently modified (by its newest file) stays in `~/.agents/skills` and the others are parked under `~/.pu/skill-conflicts/<name>/<source>/` (`source` is `agents`, `claude` or `codex`) with a `conflict.json`. Nothing is chosen silently: the hub, or `pu skills conflicts` and `pu skills resolve <id> <current|source>`, asks the person which to keep, and the others are deleted.
- A skill that is the person's own link (to a checkout of theirs, say) moves as a link to the same place; deleting it later removes only the link.
- Hidden entries (Codex's `.system`), broken links and folders without a `SKILL.md` stay where they are.

A project's `.claude/skills` merges into its `.agents/skills` the same way, once, when the daemon opens the project. Its conflicts are parked under `~/.pu/skill-conflicts/<name>@<project key>/`. The moves are left in the working tree for the person to commit.

`~/.pu/skills.json` records that the merge ran (and for which projects), so a skill added to Claude's folder afterwards stays Claude's.

## Protocol and CLI

`skills_list` (with an optional `project_root`) answers `skill_list`: the skills, grouped as built-in, the person's and the project's, and the conflicts waiting. `skill_read`, `skill_create` and `skill_duplicate` answer `skill_detail` (the skill, its `SKILL.md` and its files); `skill_delete` and `skill_resolve_conflict` answer `ok`. They are local requests only. The hub edits a skill's files with the ordinary file requests: `~/.agents/skills` (and the folder each skill in it links to) is a root for them, and writes into a built-in are refused (`read_only`).

```bash
pu skills                 # the skills every agent gets, grouped
pu skills conflicts       # copies that differed when the folders were merged
pu skills resolve review claude
```

Code: `crates/pu-core/src/skills/`, `crates/pu-engine/src/engine/skills.rs`, `crates/pu-cli/src/commands/skills.rs`.
