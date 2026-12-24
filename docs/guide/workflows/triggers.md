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

`--on` also accepts pull request events (`checks-failed`, `checks-passed`, `review`, `conflict`, `closed`), but the daemon refuses them for now with `EVENT_UNAVAILABLE`.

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

When a turn finishes, the chat's triggers run from the top of the list, one at a time. The next one waits until the turn started by the one before is over, and a loop holds the ones below it until it ends or pauses. So "simplify, then tests, then review" is three triggers in that order.

Your own messages go first, and a trigger never interrupts a turn. Triggers wait while the agent has a question or needs an approval.

## Checks

A check runs in the chat's folder and passes when it exits with 0. If it fails, the chat gets the end of its output. Add `--on-fail-prompt <name>` to send a saved prompt above it. A check has 10 minutes unless you set `--timeout` (`90s`, `15m`, `1h`). Running out of time counts as a failure.

## Loops

Every message a loop sends tells the agent how to end it. The agent runs one of these in its own chat:

```sh
pu trigger done                      # the work is finished
pu trigger stuck "no API key here"   # it can't go on: pauses the loop and notifies you
```

A loop pauses when it reaches its limit, when the agent is stuck, when you press Stop, or when a turn fails.

## Pause, resume and remove

```sh
pu trigger list ag-abc12345          # what it has, and why one is paused
pu trigger pause ag-abc12345 tr-1a2b3c4d
pu trigger resume ag-abc12345 tr-1a2b3c4d
pu trigger remove ag-abc12345 tr-1a2b3c4d
```

`list` without an agent shows your own chat's when an agent runs it. For a chat on another machine, add `--machine <name>`. That machine needs to have granted yours sending messages, and `spawn` for a trigger that runs a command.

A trigger also pauses when its check can't start, or when PurePoint can't tell whether its message arrived. PurePoint doesn't send that message again: look at the chat, then resume.

Triggers survive a daemon restart. A suspended chat keeps its triggers and carries on when you resume it.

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
