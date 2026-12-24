# Skills

One set of skills reaches every agent, whichever harness runs it (Claude Code, Codex, OpenCode). A skill is a folder with a `SKILL.md` (the [Agent Skills](https://agentskills.io) format): a `name` and `description` in its frontmatter, instructions below, and any files it refers to beside it.

## Where skills live

| Folder | What | Who reads it |
|---|---|---|
| `~/.agents/skills/<name>/` | the person's skills, and PurePoint's built-ins | Codex, OpenCode; Claude through a link |
| `<repo>/.agents/skills/<name>/` | a project's skills, committed with it | Codex, OpenCode; Claude through a link |
| `~/.claude/skills/<name>`, `<repo>/.claude/skills/<name>` | one link per shared skill | Claude Code |

Claude Code reads only its own `.claude/skills` folders, so the daemon links each shared skill there: one symlink per skill (on Windows a symlink, else a directory junction, else a marked copy it keeps current). The copy's marker records the fingerprint of what was written. A copy edited since (by Claude Code, say) is never replaced: it is parked as a conflict with the shared skill, or kept as the person's own Claude skill when the shared skill is gone. Anything else in Claude's folder, such as a Claude-only skill the person keeps there, is left alone. A project's links are relative (`../../.agents/skills/<name>`), so they work in every checkout; they show up as ordinary working-tree changes for the person to commit.

There is no per-harness switch: every skill reaches every agent.

## Built-in skills

PurePoint installs three skills into `~/.agents/skills` and updates them with the app:

- **pu**: the `pu` CLI and how to show the person your work (`reference.md` beside it has the full CLI reference).
- **pu-orchestrate**: the Point Guard orchestration manual.
- **pu-design**: designing an interface and showing it in PurePoint.

The `pu-` prefix marks them as PurePoint's and keeps them clear of the generic names (`design`, `orchestrate`) people already use for skills of their own.

Their text is in `crates/pu-core/assets/skills/`. Each installed copy carries a `.pu-managed` file with a digest of what PurePoint wrote; the daemon replaces only folders that carry it, so a skill of the person's own is never overwritten. Built-ins are read-only on the Agents & skills page and to the daemon's file requests; **Duplicate** makes an editable copy under a new name.

If the person's own skill already holds a built-in's name (even a `pu-` one), theirs stays and the built-in is not installed; the page asks which to keep (`pu skills conflicts`).

These skills replace the Claude plugin earlier versions installed (`pu@purepoint`, from `~/.pu/marketplace`, and `~/.claude/plugins/purepoint` before that). The daemon unregisters it with Claude Code and deletes those folders when it starts.

## The one-time merge

The first time the daemon (on the default socket) starts with skills, it merges the skills found in `~/.claude/skills`, `$CODEX_HOME/skills` (by default `~/.codex/skills`; Codex still reads it) and `~/.agents/skills` into `~/.agents/skills`, by name:

- A skill in one place moves to `~/.agents/skills`. One moved out of Claude's folder comes back as a link; one moved out of Codex's does not, since Codex reads the shared folder (it would otherwise see the skill twice).
- Identical copies collapse into one.
- When copies differ, the most recently modified (by its newest file) stays in `~/.agents/skills` and the others are parked under `~/.pu/skill-conflicts/<name>/<source>/` (`source` is `agents`, `claude` or `codex`) with a `conflict.json`. Nothing is chosen silently: the page, or `pu skills conflicts` and `pu skills resolve <id> <current|source>`, asks the person which to keep, and the others are deleted.
- A skill that is the person's own link (to a checkout of theirs, say) moves as a link to the same place; deleting it later removes only the link.
- Hidden entries (Codex's `.system`), broken links and folders without a `SKILL.md` stay where they are.
- Folders are compared by where they resolve, not by their path. A harness folder that is a link (or a junction) to the shared folder or to another harness folder, or `CODEX_HOME=~/.agents`, is read once. Two entries that reach the same skill folder (a skill in `~/.agents/skills` linked into `~/.claude/skills`, say) are one copy: the real folder moves into the shared folder and only the link is removed. The merge never deletes a real folder that another copy still resolves into. A link in the shared folder under one name into a folder the merge moves in under another (`a -> ~/.codex/skills/z`) is re-pointed at the moved folder (`a -> z`) rather than left dangling.
- A name the merge could not finish (a move refused, say) is recorded in `~/.pu/skills.json` and retried alone at the next start, so a skill added to Claude's folder afterwards still stays Claude's.
- Settling a conflict with a parked copy moves the current copy aside first and deletes it only once the chosen copy is in place.

A project's `.claude/skills` merges into its `.agents/skills` the same way, once, when the daemon opens the project. Its conflicts are parked under `~/.pu/skill-conflicts/<name>@<project key>/`. The moves are left in the working tree for the person to commit.

`~/.pu/skills.json` records that the merge ran (and for which projects), so a skill added to Claude's folder afterwards stays Claude's.

## On the Agents & skills page

The page ([desktop-app.md](desktop-app.md), APP-094) has a **Skills** section, its first, on macOS, iPad and Windows. It lists every skill, grouped **PurePoint** (the built-ins, marked *built in*), **Yours** and one group per open project, by name and description. The selected skill's `SKILL.md` opens in the app's file editor, and its folder's other files are listed under it. The files have the file tree's menu: Rename and Delete on Windows, Reveal in Finder and the two Copy Path commands on the Mac, only the Copy Path commands on the iPad. A built-in opens read-only, its files offer no Rename or Delete, and **Duplicate to edit** copies it under a new name. A folder that becomes a built-in while it is open (a conflict settled in PurePoint's favour) turns read-only at once. A skill of the person's own or a project's can be duplicated or deleted.

- **New › Skill** writes a blank `SKILL.md`, for every agent or for one project's agents.
- The section says *Loading…* until the first load. Once a load has found no skill of the person's own (and not when loading failed), **Yours** shows the first-run card: **Write a skill**, or **Bring in existing skills**. Bringing skills in asks for a folder (one skill's, or a folder of them such as another harness's skills folder) and copies each skill whose name is free (`skill_import`). Taken names are skipped, never overwritten. A skill that cannot be copied leaves nothing behind and does not stop the rest; the notice names it.
- When the merge left conflicts, a banner above the list opens the prompt. It shows each conflicting skill's copies: where each was found, its description and when it last changed. **Show** reveals a copy in Finder or Explorer. **Keep this** asks first, naming each copy that is deleted, then settles it (`skill_resolve_conflict`). Keeping a copy that deletes nothing (the person's own skill over a built-in with no parked copies) needs no confirmation.

On the iPad the section shows the skills of the machine named at the top of the page, through the mesh. **Import skills** is not offered there, and the first-run card has only **Write a skill**: importing takes a folder from the machine itself. A machine too old for this says *Update PurePoint on this machine to work with its skills.* When the iPad reaches it through another machine, the section says *To work with this machine's skills, update PurePoint on it and on the machine your iPad connects through.*

## Protocol and CLI

`skills_list` (with an optional `project_root`) answers `skill_list`: the skills, grouped as built-in, the person's and the project's, and the conflicts waiting. `skill_read`, `skill_create` and `skill_duplicate` answer `skill_detail` (the skill, its `SKILL.md` and its files); `skill_delete` and `skill_resolve_conflict` answer `ok`; `skill_import` (a folder's `path`, and an optional `project_root`) answers `skill_import_result` (the names imported, skipped and failed). `skill_import` is a local request only, since it takes a path on the machine; the others also answer other members of the mesh (below). The page edits a skill's files with the ordinary file requests: `~/.agents/skills` is a root for them, and so is the folder a skill in it links to, when that folder is a skill (it holds a `SKILL.md`) and is not `$HOME`, above it or in one of its dot-directories, and writes into a built-in are refused (`read_only`). The Windows app reads and saves skill files itself: its file commands take `~\.agents\skills` as a root from startup, with the same rule for linked folders, and refuse any write, rename or delete inside a built-in.

### From another machine

A member of the mesh uses the same requests on a machine it works on. They come with access the member already has, so nothing is signed again:

| What | Takes |
|---|---|
| List or read a project's skills | `spawn` on that project |
| List or read the person's own skills and the built-ins | `spawn` on the whole machine |
| Create, copy or edit a project's skill | `fs_write` on that project |
| Delete a project's skill, or settle its conflict (which deletes the copies not kept) | `fs_write` and `fs_delete` on that project |
| Create, copy, edit or delete the person's own skill, or settle its conflict | `machine_home`: every agent there follows these files, so changing them is as strong as a shell |
| Import | never: only on the machine itself |

- A copy takes the reading right where it comes from and the writing right where it goes.
- A local deny still holds, of the access or of the request by its own name (`skill_read`, `skill_delete`).
- A project's skill files are edited with the ordinary file requests, like its other files. For the person's folder the same requests follow the table instead of their own names (`fs_read` takes `spawn`, `fs_write` and `fs_delete` take `machine_home`, and `git_exec` takes `spawn` as well as itself), by whatever path or link they reach it, and also when an open project contains the folder.
- Built-ins are read-only: a write or delete answers `read_only` or `READ_ONLY`.
- A member never follows a link out of the folder. A skill that is a link to elsewhere, or whose `SKILL.md` is, is left out of its list, and reading it answers `path_not_allowed`; so does copying a skill that holds such a link. If the person's folder is itself a link, it is open to members unless it leads to `$HOME`, above it, or into another of its dot-directories.
- A member limited to one project gets that project's skills and conflicts in the list, without the person's.
- Listing for a member changes nothing on disk; the links for Claude are renewed by the next local list.

A refusal is `not_granted`, and its `detail.op` names the access that is missing (`spawn`, `fs_write`, `fs_delete` or `machine_home`), never the skills request. A daemon from before this refuses with the request's own name in `detail.op`, or with no `detail` when it only relays the call: that machine needs an update. One from before skills answers `PARSE_ERROR`.

```bash
pu skills                 # the skills every agent gets, grouped
pu skills conflicts       # copies that differed when the folders were merged
pu skills resolve review claude
```

Code: `crates/pu-core/src/skills/`, `crates/pu-engine/src/engine/skills.rs` (`skill_needs` has the rules for other machines), `crates/pu-cli/src/commands/skills.rs`.
