# Triggers

A trigger makes a chat act by itself when something happens: when its turn finishes, send this message or run this check. Triggers belong to one chat. For commands that must pass before every commit or push in a project, use [commit checks](commit-checks.md).

Triggers work with any agent that runs as a [chat](../chat-agents.md), not with one in a terminal.

## Add a trigger

In the app, open **Triggers** in the chat's header. From a terminal:

```sh
# Tidy up once, when this turn finishes
pu trigger add ag-abc12345 --on turn-finished --send "/simplify"

# Run the tests after each turn until they pass
pu trigger add ag-abc12345 --on turn-finished --run "cargo test" --repeat until-passes --limit 5

# Keep going with a saved prompt until the agent says it is done
pu trigger add ag-abc12345 --on turn-finished --prompt goal-loop --var GOAL="ship the login page" --repeat until-done
```

`--on` also takes the [pull request events](#pull-request-events).

A saved prompt is copied when you add it. Editing it later doesn't change the trigger.

When you add or clone a project on a computer, any triggers it brings along start switched off. Switch on the ones you want.

## How often

| `--repeat` | What it does |
|---|---|
| `once` (default) | Fires, then switches off |
| `every` | Fires after every turn, except turns a trigger started |
| `until-passes` | With `--run`. Checks after each turn and sends the output back until the check passes. 3 rounds unless you set `--limit` |
| `until-done` | With `--send` or `--prompt`. Sends the message after each turn until the agent says it is done. 20 rounds unless you set `--limit` |

The last two are loops. Added to an idle chat, a loop starts at once.

Use `until-passes` whenever a command can prove the work. The agent can't end that kind of loop by saying it is finished.

## Order

When a turn finishes, the chat's triggers run from the top of the list, one at a time. The next one waits until the turn started by the one before is over, and a loop holds the ones below it until it ends. So "simplify, then tests, then review" is three triggers in that order.

If a trigger pauses before it has done its work (a check used up its rounds, a turn failed, PurePoint stopped in the middle), the ones below it wait, however many turns you have in between: nothing is pushed because a check gave up. Resume it to try again, or press Retry on the failed turn: if that works, the trigger goes on. Or turn it off or remove it: the ones below then run after the next finished turn, not at once. One that you paused or stopped yourself holds nothing, and [pull request events](#pull-request-events) are never held.

Your own messages go first, and a trigger never interrupts a turn. Triggers wait while the agent has a question or needs an approval.

## Checks

A check runs in the chat's folder and passes when it exits with 0. If it fails, the chat gets the end of its output. Add `--on-fail-prompt <name>` to send a saved prompt above it. A check has 10 minutes unless you set `--timeout` (`90s`, `15m`, `1h`). Running out of time counts as a failure.

## Loops

Every message a loop sends tells the agent how to end it. The agent runs one of these in its own chat:

```sh
pu trigger done                      # the work is finished
pu trigger stuck "no API key here"   # it can't go on: pauses the loop and notifies you
```

A loop pauses when it reaches its limit, when the agent is stuck, when you press Stop, or when a turn fails. Unless it was you, the triggers below it wait.

## Pause, resume and remove

```sh
pu trigger list ag-abc12345          # what it has, and why one is paused
pu trigger pause ag-abc12345 tr-1a2b3c4d
pu trigger resume ag-abc12345 tr-1a2b3c4d
pu trigger remove ag-abc12345 tr-1a2b3c4d
```

`list` without an agent shows your own chat's when an agent runs it. For a chat on another machine, add `--machine <name>`. That machine needs to have granted yours sending messages, and `spawn` for a trigger that runs a command.

A trigger also pauses when its check can't start, or when PurePoint can't tell whether its message arrived. PurePoint doesn't send that message again by itself: look at the chat, then resume to send it, or turn the trigger off.

Triggers survive a daemon restart. A loop goes on with its next round; any other trigger whose turn was cut short pauses. A suspended chat keeps its triggers and carries on when you resume it.

## Pull request events

A chat in a worktree can follow the pull request of its branch:

| `--on` | Fires when |
|---|---|
| `checks-failed` | A check fails on the latest commit: once per check and commit, with its name and link |
| `checks-passed` | Every required check passed on the latest commit (every check, if none is required) |
| `review` | Someone else who can write to the repository, or a bot, reviews or comments |
| `conflict` | The pull request can no longer merge cleanly |
| `closed` | It is merged or closed. Its triggers then stop |

When a chat opens a pull request, it offers **Subscribe to PR events** once, above the composer. Accepting makes sure Checks fail, Review or comment and Merge conflict each have a trigger that is on: one you switched off is switched back on, and missing ones are added, each every time. Your chat then hears what is already true, such as a check that has failed. Nothing is added unless you accept. From a terminal:

```sh
pu trigger list ag-abc12345          # the pull request heads the list
pu trigger subscribe ag-abc12345     # accept the offer
pu trigger dismiss ag-abc12345       # don't offer it again
```

PurePoint finds the pull request when a turn ends, then reads it through `gh` about every 2 minutes while a trigger needs it. Run `gh auth login` on the machine that owns the chat; if `gh` is missing or signed out, the chat's pull request triggers pause and say so. Events that arrive while the chat is busy go in one message when its turn ends: up to the 20 newest, with a note of how many earlier ones were left out. Text from GitHub arrives fenced and marked as written by others. A suspended chat keeps no events; when it resumes, it hears what is true then.

Reviews and comments wake the chat when their author can write to the repository, and their text is quoted. Bots wake it too, but arrive as the author and a link. Anyone else's are left out. If you can't write to the repository yourself, GitHub doesn't say who can, so its owners, members and collaborators wake the chat, unquoted. To quote a review bot as well, name it in `~/.pu/agent-settings.yaml`:

```yaml
reviewBots: [coderabbitai]
```

The chat's pull request triggers pause after its pull request has woken it ten times in a row with no message from you, after eight failed reads of GitHub, or when `gh` is missing or signed out. Resume them once that's fixed.

## A project that arrives with triggers

Triggers are kept in `.pu/manifest-v2.json`, which belongs to this computer. If that file is in Git, anyone who can change the repository could set a trigger, so the chat's triggers pause instead of acting. Take it out with `git rm --cached .pu/manifest-v2.json`, [ignore it](../configuration.md#sharing-the-config), and resume them. While that file, or a chat's own file in `.pu/conversations/`, is in Git, the chat isn't reopened by itself either, and messages waiting in it aren't sent when PurePoint restarts.

## Presets

A preset is a list of triggers you can add in one step, to a chat or to a new one:

```sh
pu trigger add ag-abc12345 --preset ship-it
pu spawn "Build the login page" --chat --trigger ship-it
```

Each is a file in `.pu/triggers/` (this project) or `~/.pu/triggers/` (every project), named after the preset:

```yaml
# .pu/triggers/ship-it.yaml
name: ship-it
description: Tidy, then prove it
triggers:
  - on: turn_finished
    send: { text: "/simplify" }
  - on: turn_finished
    run: "cargo test"
    timeout: 15m
    on_fail: { prompt: fix, variables: { BUG: "the failing tests" } }
    repeat: until_passes
    limit: 5
```

| Field | |
|---|---|
| `on` | The event |
| `send` or `run` | Exactly one. `send` takes `text`, or a saved `prompt` with its `variables` |
| `expect_exit` | With `run`: the exit code that passes, if not 0 |
| `timeout`, `on_fail` | With `run`: its time limit, and a message to put above the output |
| `repeat`, `limit` | `once` (default), `every`, `until_passes` or `until_done`, and the most rounds of a loop |

```sh
pu trigger preset list
pu trigger preset show ship-it
pu trigger preset create tidy --on turn-finished --send "/simplify"
pu trigger preset delete tidy
```

A file with a mistake is listed with the reason, and can't be added. Read a preset's commands before you add one that came with a project.

## From older versions

Old `agent_idle` files become presets when the daemon starts, with one trigger for each step, or two for a step with both a gate and a message. `{{VARIABLES}}` are filled in. A chat part way through a sequence keeps the steps it had left. A file that can't be converted stays where it is and is listed with the reason. `pu trigger assign` and `pu spawn --no-trigger` are gone.
