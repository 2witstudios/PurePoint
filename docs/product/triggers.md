# Triggers

**Maturity: SPECIFIED** | ID Prefix: TRIG | Dependencies: `product/conversation.md`, `product/agent-lifecycle.md`, `product/push-notifications.md`, `product/cli.md`, `architecture/ipc-api.md`

## Purpose

A chat reacts to events by itself: its turn ends, a check fails, a review arrives. The person sets this per chat, from its header or with `pu trigger`. Loops replace the Ralph Loop plugin for every agent that runs as a chat. How to use them is in the [guide](../guide/workflows/triggers.md). Commands that must pass before Git commits or pushes are [commit checks](../guide/workflows/commit-checks.md), which belong to a project, not to a chat.

## Conceptual Model

- **Trigger** = one event, one action and how often. A chat has an ordered list of them.
- **Event** = `turn_finished`, or a change to the chat's pull request: `checks_failed`, `checks_passed`, `review`, `conflict`, `closed`. Only `turn_finished` happens so far; adding a trigger on another event is refused with `EVENT_UNAVAILABLE`.
- **Action** = *send* a message, or *run* a command (a check) and send its output if it fails.
- **Repeat** = `once`, `every`, or a **loop**: `until_passes` (a check) or `until_done` (a message). A loop's **round** is one message it sent.
- **Pass** = one run through the turn-finished triggers, from the top of the list.
- **Preset** = a saved list of triggers, one YAML file in `.pu/triggers/` or `~/.pu/triggers/`.

```
source (a turn's end) ──occurrence──► the chat's list ──► executor, while the chat is idle
                                                            ├─ send ──► next turn ──► receipt
                                                            └─ run  ──► passed, or its output is sent
```

The types are in `pu-core/src/types/trigger.rs`. In the engine, `trigger_state.rs` decides what each thing that happens does to the list, and `trigger_executor.rs` reads the chat, sends and runs.

## Decisions

! [TRIG-001] The daemon that owns the chat stores its triggers on the agent's manifest entry and is the only one to evaluate them. Apps and the CLI edit and show them.

! [TRIG-002] Only a turn's authoritative end counts, never silence. The chat must be idle, with no approval or question waiting.

! [TRIG-003] A new pass starts when a turn that no trigger started completes. Triggers run in list order, one at a time. A message ends the step until its turn is over. An unfinished loop holds the triggers below it. `every` therefore never fires on a turn a trigger started.

! [TRIG-004] A loop always has a limit: 3 rounds for `until_passes`, 20 for `until_done`, 100 at most. Reaching it pauses the loop. A loop added to an idle chat, or resumed, starts at once.

! [TRIG-005] `pu trigger done` can't end an `until_passes` loop: the agent's opinion never replaces the check. Every loop message says how to end the loop or report being stuck.

! [TRIG-006] A trigger never does anything twice to be safe. The request ID is saved before its message is sent, and the receipt says what became of it. Without a receipt nothing was handed over, so the step is undone and tried again. A message that was handed over and not acknowledged may not have arrived. It is never resent: the trigger pauses. A check interrupted by a restart runs again.

! [TRIG-007] A person comes first. Their message goes before a trigger's, a turn is never interrupted, and Stop pauses the running loop and ends its check. Switching a trigger off or removing it ends its check too. A Stop that can't be saved is tried again, and nothing is sent until it is. A suspended chat keeps its triggers and does nothing. When it is resumed, messages the person had queued go first.

! [TRIG-008] Adding a preset or a saved prompt copies it, with its variables filled in. Later edits don't change chats that have it.

! [TRIG-009] Status and inventory carry only a summary (how many are on, how many paused, a revision). Messages and commands leave the daemon only in the answer to a request about that chat's triggers. A project added, initialized or cloned on a computer that didn't have it starts with every trigger switched off, and so does one whose old manifest is converted from an app or another machine: whoever wrote its manifest must not get a command run or a message sent until a person switches one on.

! [TRIG-010] Another machine may change a chat's triggers with the grant that lets it send that chat messages. A trigger that runs a command also needs `spawn` in that project, which already allows running one. Saving and deleting presets is local only.

! [TRIG-011] The formats from before (one `agent_idle` sequence per agent) are converted once, when the daemon starts or a project is opened, and nothing else reads them.

## Pauses

Each has a reason the apps and `pu trigger list` show, and can be resumed. Only a trigger that is on pauses, and a pause never replaces an earlier one. A `once` trigger whose message failed or may not have arrived stays on and paused. Resuming it waits for the next event and resends nothing.

| Reason | When |
|---|---|
| `limit` | A loop used all its rounds. Resuming starts the count again |
| `stuck` | The agent ran `pu trigger stuck`. It notifies like a question, with the reason, and the chat asks for attention until the loop is resumed, switched off or removed |
| `stopped` | The person pressed Stop |
| `turn_failed` | The turn ended in an error |
| `check_error` | The check couldn't start |
| `delivery_uncertain` | The message was handed over and not acknowledged, so it may not have arrived |

`comment_limit`, `github_failures` and `github_unavailable` are for pull request events.

## Requirements

- REQ-TRIG-001: Given several turn-finished triggers, should run them in list order, one turn at a time.
- REQ-TRIG-002: Given `every`, should fire on each completed turn except those a trigger started.
- REQ-TRIG-003: Given a check that fails or runs out of time, should send its saved prompt, if any, and the end of its output, up to the round limit. A check has 10 minutes unless it sets a `timeout`.
- REQ-TRIG-004: Given `until_done`, should send its message after each completed turn until `pu trigger done`.
- REQ-TRIG-005: Given a loop added to an idle chat, should start round 1 at once. Given one added with a new chat, should wait for the first turn to end.
- REQ-TRIG-006: Given a person's message mid-loop, should let it go first and keep the loop.
- REQ-TRIG-007: Given Stop, a failed turn, `pu trigger stuck` or the round limit, should pause the loop with that reason and send nothing more.
- REQ-TRIG-008: Given a daemon restart while a message is with the agent, should settle it from its receipt and not send it again. Given one during a check, should run the check again.
- REQ-TRIG-009: Given a preset file with an unknown field, an empty entry or an impossible combination, should list it as invalid with the reason.
- REQ-TRIG-010: Given a saved prompt with variables that are not filled in, should refuse to add it and name them.
- REQ-TRIG-011: Given a peer without `spawn`, should refuse to add, change or resume a trigger that runs a command.
- REQ-TRIG-012: Given an old `agent_idle` file, should turn it into a preset with one trigger per step, two for a step with both a check and a message. Given one it can't convert, should leave it in place, listed as invalid.
- REQ-TRIG-013: Given an agent part way through an old sequence, should drop its finished steps and keep the receipt of a message in flight.
- REQ-TRIG-021: Given a daemon that ended before the chat took a message, should send it once. Given one that ended after the agent acknowledged it, should treat the turn as cut short and go on.
- REQ-TRIG-022: Given a switch to an earlier session, should not take that session's last turn as a finished turn.
- REQ-TRIG-023: Given a message that starts with `/new`, `/clear` or `/resume`, should refuse the trigger: the chat takes these for itself.
