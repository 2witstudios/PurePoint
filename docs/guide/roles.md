# Roles

A role limits what one agent may do. Give a reviewer the role `reviewer`, and it can read the code and comment on the pull request, but it can't edit, push or start agents. Without a role an agent may do everything you can do with PurePoint, as before. That is the role `full`.

```sh
pu spawn "review PR 42" --role reviewer
```

In the Mac, Windows and iPad apps, give a [saved agent](workflows/templates-and-definitions.md#agent-defs) a role under Agents & skills. Once you have written a role of your own, the command palette also asks which one an agent starts in; until then it doesn't mention them. A chat shows its role beside its name.

An agent keeps the role it was started in, as it was then. To change it, start another agent. Only one thing reaches agents that already run: a lower level for [the apps on your computer](#the-apps-on-your-computer), chosen in Settings › Computer use.

## The roles that are there

| Role | What it allows |
|---|---|
| `full` | Everything. What an agent has unless you choose another role |
| `reviewer` | Read, message other agents, a list of Git and GitHub commands that only read, and commenting on a pull request. Claude Code only |

`pu role list` shows these and your own, and `pu role show <name>` what one allows.

## Make your own

Write `.pu/roles/<name>.yaml` in the project, or `~/.pu/roles/<name>.yaml` for every project on this machine. The project's counts if both exist. The file is read from the project's main folder, not from a worktree.

```yaml
# .pu/roles/fixer.yaml
description: Fixes a bug and tests it, but can't push
permissions: [read, message, files]
commands:
  - cargo test
  - git status
  - git add
  - git commit
  - run: git diff
    without: [--output]
    here: true
tools: [linear]
```

Then approve it with `pu role approve fixer`, or in the app when you choose it. **A role has to be approved again each time its file changes**, and you are shown what changed. Only you can approve one: no agent can, nor another machine or phone. While [Never ask me](your-tools.md#never-be-asked) is on, an agent that has no role itself can do it for you. Settings › Computer use › Roles then says which one and when, and which level you had set if the role allows more now. In the terminal, run it outside PurePoint, because an agent could type into a terminal inside it. On a Mac or a Windows PC, only the app can approve one. If nobody sits at it, open the app there over Screen Sharing or Remote Desktop.

| Field | What it does |
|---|---|
| `description` | Shown where you choose the role |
| `permissions` | What the agent may do through PurePoint, from the list below |
| `commands` | The only shell commands it may run, by their first words. Left out, its shell isn't limited |
| `tools` | Which of [your own tools](your-tools.md) and your harness's MCP servers it has, as `name` or `name/tool`. Needs `commands` |
| `computer` | How much it may do with [the apps on your computer](your-tools.md#apps-on-your-computer): a `level` (`off`, `ask` or `full`), `rules` or both, [below](#the-apps-on-your-computer). Left out, what the computer allows, which is also the most a role can give |
| `may_start` | The roles it may start agents in. Left out, only its own. Needs `start` |

A command can also be written as `run`, with `without` (arguments that begin with one of these are refused) and `here: true` (no path outside its folder).

### The apps on your computer

```yaml
computer:
  level: ask
  rules:
    - {what: delete, answer: never}
    - {app: {mac: com.apple.dt.Xcode}, answer: allow}
    - {app: "*", answer: never}
```

Each rule has an `answer` (`allow`, `ask` or `never`) and says what it is about: `what` a step does, an `app` or a `site`, or a step there. This role may use Xcode and no other app, and delete nothing. An app goes by its ID on each system, and `*` is every app without a rule of its own. The stricter of two rules counts, and a role can't allow what your computer doesn't. Without a `level`, the role has the computer's. At `off` the rules stay in the file and count again once you choose another level. No rule can allow every `upload`: one that does is left out, and Settings and `pu role show` say on which line it is. When an agent asks to give a website a file, answer **Always** to allow that folder for that website. A `site` holds in the browsers thirdhand knows, though a `never` for one [hasn't been tried in a real browser yet](your-tools.md#rules-of-your-own). [All fields](../reference/computer-trust.md#a-rule).

You can also choose the level in the Mac or Windows app, in **Settings › Computer use › Roles**. It shows what comes out for each role on that computer, and its rules. The app writes the level into the role's file and approves that change; a file that changed otherwise has to be approved first. Choosing less counts at once, also for agents that run, and stops what they are doing in your apps. Choosing more counts for agents started from then on. An agent that runs on another computer keeps the level it started with for the apps there: lower that computer's own level to stop it.

### Permissions

| Permission | Allows |
|---|---|
| `read` | See agents, chats, worktrees, files and machines |
| `message` | Message an agent, also one that may do more: that one decides what it does with it. A message that starts with `/` or `!` runs as a command there¹ |
| `start` | Start agents and create worktrees |
| `control` | Stop, end and rename agents, and undo or compact their chats |
| `configure` | [Comes with a shell, so it is no real limit](#configure-comes-with-a-shell). Change a chat's model, mode¹ and settings¹, saved agents and swarms², and the project's skills |
| `approve` | Answer another agent's questions and requests for approval, and approve its plan¹ |
| `terminal_input` | Open terminals and type into them¹, which runs any command |
| `files` | Edit files. Without `commands`, only what it does through PurePoint is limited |
| `delete` | Delete worktrees and their branches |
| `workspace` | Arrange panes and tabs |
| `browser` | Use the browser, with your sign-ins |
| `browser_script` | Run code in its pages |
| `simulator` | Use simulators |
| `automate` | Set up triggers and loops¹ |
| `admin` | Change projects, machines, the mesh and the daemon. It could also publish a chat as a web page, which anyone with the link may be able to read; no agent type offers that yet. Letting a phone or machine into the mesh and giving one more access stay yours, and so do how agents are started, which app updates PurePoint, and choosing the version of an update: it may update to the latest³ |

¹ Only on an agent that may do no more than the one with the role: it would act with that agent's rights. So also not in a terminal that you opened. The refusal tells the agent to leave it to you, or to ask an agent that may do as much.

² Only in this project, and only agents in a role that may do no more than its own, in the new one and in the one it replaces. The terminal that a swarm can open is empty and belongs to whoever starts the swarm. Prompts, trigger presets, your tools, your own skills and commit checks stay with you: they are used by agents that may do more. It may still turn a tool off, and remove any of these, except an agent or a swarm of this project where one of the same name for every project would take its place and may do more.

³ An older version may not hold agents to their roles.

### `configure` comes with a shell

**If an agent must not change what your other agents get, leave `configure` out and give its role `commands`.** The two can't go together, so an agent with `configure` always has a shell of its own. PurePoint refuses it what ² leaves to you, but in that shell it can still write the files behind it.

## With `commands` and without

**Without `commands`**, a role limits what the agent does through PurePoint: its tools and the `pu` command. Its own shell and file tools work as always. That suits an agent you trust with the code but not with starting ten others.

**With `commands`**, PurePoint also checks everything the agent does itself, before it happens:

- It runs only the commands on the list. Each part of a line is checked, and a line PurePoint can't read for certain is refused: `$(…)`, variables, unquoted wildcards, writing to a file with `>`. The refusal says what to write instead.
- It edits files only with `files`, only in its own folder, and never what sets up Git, PurePoint or the agents (`.git`, `.pu`, `.claude`, `.mcp.json` and the like).
- It gets [your own tools](your-tools.md) and MCP servers only if `tools` names them, also on another machine. The branch's Claude settings, hooks, skills and MCP servers aren't loaded, so a branch can't change the rules. Yours are.
- Git runs hooks only from the repository's own hooks folder. If the project keeps its hooks elsewhere, as Husky does, they don't run for this agent.
- It isn't opened in a terminal, and its mode and launch options can't be changed.
- `configure`, `terminal_input`, `simulator` and `admin` can't go with it, because each runs any command.

Only Claude Code, 2.1.358 or later, can be held to `commands`. PurePoint refuses to start another agent in such a role.

## What an agent starts

An agent never starts one that may do more than itself. A new agent gets the role you or the agent names, cut down to what the one that started it has, also over several steps and on another machine. An agent without `start` starts none.

## On another machine

The machine the agent runs on has the role: a project's role comes from the project there. You approve it at that machine, unless this machine has the same file and you approved it here. A machine whose PurePoint is too old for roles refuses, and never starts the agent without its limits.

An agent with a role can't start one in another project on this machine. On another machine, what that machine [grants this one](cli-reference.md#mesh) decides that.

## What a role doesn't stop

A role is held by PurePoint's checks, not by a sandbox. Your agents still run as you.

- **A command that runs the project's code does whatever that code does.** With `cargo test` on the list, a test the agent wrote can push. So leave test commands off the list of an agent that must not.
- **An agent that can read and comment can publish what it read.**
- **An agent with a role can ask one without to do something for it.** `pu audit` shows each such message. Leave `message` out if that matters.
- **Without `commands`, the agent's shell can do anything you can.**

## When something is refused

The refusal names the role and what was missing, and the agent sees it too. `pu audit` lists them.

| Code | What it means |
|---|---|
| `ROLE_REFUSED` | The role doesn't allow it, or the agent can't be held to the role |
| `ROLE_NOT_APPROVED` | You haven't approved the role as its file is now |
| `ROLE_CHANGED` | The file changed while you were looking at it. Look again |
| `ROLE_INVALID` | The file has a mistake, which the message names |
