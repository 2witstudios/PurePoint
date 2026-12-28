# macOS App

PurePoint's macOS app provides a graphical workspace for managing agents.

## Opening a project

Launch PurePoint from Applications. Add a project directory. The app reads `.pu/manifest-v2.json` to discover existing worktrees and agents.

Multiple projects can be open simultaneously, each with its own agents and worktrees.

## Sidebar

Each workspace has one row. Its leading glyph shows the agent state.

- A rotating arc means Working.
- An accent dot with Permission or Question means the agent is waiting for you. A red × with Error means the agent reported an error.
- A check means Finished, a hollow circle means Idle, pause bars mean Suspended, and a hollow square means Stopped.
- A small solid dot means the process is Running and has no current signal. A red × without a word means the process broke. A document icon marks a file-only workspace.

Hover over a workspace for the full status and any details. If a collapsed project, worktree, or machine contains an agent waiting for you or reporting an error, it shows **Needs you**. Open the row to find the agent.

On Mac, hover over a row with children to reveal its disclosure chevron. The **+** appears on hover or selection for projects and worktrees. Use Left and Right Arrow to collapse and expand with the keyboard. On iPad, disclosure and add controls stay visible for touch.

## Command palette

Open with `Cmd+N`. Gives instant access to:

- Built-in agent types (Claude, Codex, OpenCode, Terminal)
- Your custom agent defs
- Saved swarms

Pick one, name the worktree, enter a prompt, and spawn. Fuzzy search narrows the list.

**Worktree** creates a top-level checkout from anywhere. To create a child, select a worktree or one of its agent workspace rows, or press `Cmd+N` inside its workspace, and choose **Child Worktree**. The row names the branch it starts from. Agent and Terminal commands still use the selected worktree or workspace. See [Nested worktrees and pull requests](nested-worktrees.md) for migration and review.

In an empty pane, after **New Tab** or after splitting a pane, the create dialog also offers **Files** and **Browser**. Browser opens immediately in that tab and runs on the project's machine. The iPad app uses the same pane dialog.

## Pane grid

Split your workspace into panes:

| Action | Shortcut |
|---|---|
| Split Right | `Shift+Cmd+D` |
| Split Below | `Cmd+D` |
| Close Pane | `Shift+Cmd+W` |
| Focus Up / Down / Left / Right | `Option+Cmd+Arrow` |

Drag dividers to resize. Layouts persist across sessions.

## Tabs

Every pane holds a stack of tabs for agents, shells, files and browsers. Background tabs keep running. A blue dot marks a tab whose terminal printed output since you last looked at it.

| Action | Shortcut |
|---|---|
| New Tab (opens the palette) | `Cmd+T` |
| Close Tab | `Cmd+W` |
| Next / Previous Tab | `Shift+Cmd+]` / `Shift+Cmd+[` |
| Go to Tab 1–8 | `Cmd+1` … `Cmd+8` |
| Go to Last Tab | `Cmd+9` |
| Move Tab to New Pane | `Option+Cmd+D` |

Drag a tab to reorder it, or drop it on another pane's strip to move it there. Closing a pane's last tab closes the pane. All shortcuts can be changed in Settings → Hotkeys.

From the CLI, `pu workspace` lists your workspace's panes and tabs with who opened each, `pu tab open --agent <id>` opens an agent in a new tab, and `pu browser show <url>` puts a page beside your chat. Agents use the same commands; they act on the agent's own workspace and never move your focus. See [workspace, pane, tab](../cli-reference.md#workspace-pane-tab).

## Diff viewer

Review agent work without leaving PurePoint:

- Unstaged changes per worktree
- PR diffs via `gh` CLI integration
- Syntax-highlighted inline diffs
- Modified files list with change indicators

## Agents & skills

Click the book button beside the Settings gear, at the bottom of the sidebar, or press `Ctrl+2`. The page takes the place of your workspaces; choose anything in the sidebar, or click the button again, to go back to them. Its list has:

- **Skills**: the skills your agents share
- **Prompts**: texts to start an agent with
- **Agents**: an agent type with its own or a saved prompt
- **Swarms**: several agents started together, in worktrees of their own
- **Trigger presets**: triggers to add to a chat in one step

**New** makes one, and Find narrows the list. Choose an item to see and edit it. **Spawn** starts an agent from a prompt or an agent, and **Run** starts a swarm. What you type stays with its item, marked with a dot, until you save it. PurePoint's own skills are read-only: **Duplicate to edit** makes a copy you can change.

An agent that uses a saved prompt always starts with that prompt, not with text of its own.

## Settings

Access via the settings panel:

- **General**: Restore projects on launch, launch at login, command palette order. PurePoint has to be open for you to reach this Mac’s agents from your phone and other computers, so turn on **Launch at login** on a Mac you use from elsewhere. After a restart, a power cut or a macOS update, PurePoint opens only once you log in to this account; somebody else who logs in to theirs doesn’t open it. Agents in your projects that it paused when it quit then go on by themselves; resume those outside a project yourself. If PurePoint crashes, it opens again by itself within a few seconds, and agents in your projects go on as after a quit; what an agent was doing at that moment is cut off, and it waits for you to go on. Terminals end; open them again. **Force Quit** counts as a crash, so use **Quit** to keep PurePoint closed. After the third crash in ten minutes it stays closed. If agents or terminals run when you quit, also outside a project, PurePoint asks first; you can turn that question off in it. Use the up/down arrows to reorder built-in agents and custom commands from the Agents & skills page in `Cmd+N`. The first entry is selected by default. Changes persist across launches; Reset restores the default order.
- **Agents**: Every agent is a command line. Each row has two text fields: **Launch command** (`claude`, `codex`, `opencode`, or anything else, such as `scripts/agent-launch.sh codex`) and **Arguments** (everything after it). The terminal runs the command followed by the arguments. Agents launch with the bare command (no permission flags) unless you add arguments. Fields save when you press Return or leave the row.
  - **Agents — All Projects** applies to every project on this Mac that doesn't set its own, e.g. `--dangerously-skip-permissions` for Claude if you want auto mode everywhere. Stored in `~/.pu/agent-settings.yaml`.
  - **Agents — This Project** overrides the All Projects values for the open project. An empty field uses the All Projects value, which it shows in grey: the grey text is exactly what runs.
  - **Add agent** adds a row for any other CLI, at either level. The agent is named after the program it runs (`npx aider` → `aider`) and appears wherever you start a new agent. Agents you added can be removed with ✕.
  - For Codex full access with no command approvals, put `--dangerously-bypass-approvals-and-sandbox` in its launch args.
  - See [Configuration](../configuration.md#customizing-launch-args) for the format and precedence.
- **Computer use**: Choose [how much agents may do with the apps on this Mac](../your-tools.md#apps-on-your-computer), take back your rules, and choose the level of each [role](../roles.md#the-apps-on-your-computer)
- **Commit checks**: Turn each project's [commit checks](commit-checks.md) on or off on this Mac
- **Hotkeys**: Rebind all keyboard shortcuts with live key recording and conflict detection
- **Display**: Appearance preferences, terminal font size, grid gap
- **About**: Version and updates (auto-update via Sparkle)

## Triggers

**Triggers** in a chat's header lists what that chat does by itself when its turn finishes, and why one is paused. Add, edit, pause or remove them there. See [Triggers](triggers.md).

## Keyboard shortcuts

All actions are rebindable in Settings > Hotkeys.
