# Unified Conversation Epic

**Status**: IN PROGRESS (2026-11-29). Built on `claude/clever-sagan-p9yd0d`: the canonical model, the Claude, Codex and ACP drivers, the session host, conversation IPC, the CLI commands, answerable requests, and chat panes for macOS, iPad and Windows. Decisions are recorded in `docs/product/conversation.md`, which also lists what has been run and what has not. Still open: the observer feed, the default flip, observer retirement, the Point Guard decision, and proof on a signed-in Codex and in the built apps.
**Goal**: Every supported agent runs behind one conversation model that the daemon owns, on the user's existing agent login, with the terminal as the fallback.

## Overview

Users want to direct agents through rich chat and a dependable CLI without ever reading a terminal UI, and without giving up the subscriptions their agents are already signed into. Today the engine watches each agent from outside, which leaves sends unconfirmed, turn completion guessed and agent questions unanswerable. This epic moves the daemon to owning each agent's structured session, one agent at a time, on a single long-lived branch `pu/conversation`. Background and audit: `unified-conversation-adapter.md`. The whole epic runs in supervised mode until the conversation spec reaches SPECIFIED.

---

## Feature branch

Create `pu/conversation` from `main` and keep it releasable for the life of the epic.

**Requirements**:
- Given the branch exists, should hold an open draft pull request to `main` so the Rust, macOS, Windows and security workflows run on every push (they only run on pull requests and `main`).
- Given new commits on `main`, should merge `main` into the branch at least weekly, by merge and never by rebase, so task branches cut from it stay valid.
- Given any task, should land through its own `pu/conversation-{task}` branch reviewed into `pu/conversation`.
- Given any commit on the branch, should leave every agent launching in terminal mode by default with today's behaviour, until its default flip task.
- Given `PROTOCOL_VERSION` changes on `main` during the epic, should keep conversation requests additive and take one version number above `main` at each merge.
- Given macOS app changes, should be built and tested by the owner in Xcode, never from an agent session.
- Given a task, should state where its proof runs: a Linux agent session (Rust crates, replayed frame logs), the owner's Mac (a signed-in agent, the macOS app), or Windows CI.
- Given a driver, should be developed against frame logs captured once on the owner's signed-in machine and committed as fixtures, so a session with no agent installed can still test it.
- Given work that was only proven by replay, should be reported as unproven against a live agent until the owner's machine confirms it.

---

## Conversation spec

Write `docs/product/conversation.md` and advance it one maturity level at a time.

**Requirements**:
- Given the open questions in the research note, should record each as a `?` with researched options: owned mode for workers, daemon or app ownership, persisted or rebuilt event log.
- Given the lifecycle spec says adapters do not take session ownership, should propose the amendment to AL-001 and AGENT-001 for the owner's decision rather than editing them silently.
- Given the spec is below DECIDED, should block every task after "CLI on the model".

---

## Canonical model

Add the conversation types and a pure reducer to `pu-core`.

**Requirements**:
- Given two events for the same native item, should produce one item whose ID is derived from the native ID.
- Given an unknown native tool or item type, should produce a generic tool item, never an error.
- Given an agent kind, should expose a capability set, and no consumer should branch on the agent's name.
- Given the Windows and Swift clients, should export the types the same way the existing protocol types are exported.

---

## Observer feed

Project today's transcript reads and signal snapshots into the canonical model.

**Requirements**:
- Given a running terminal agent, should yield the same records `pu read` returns today, as canonical items.
- Given an unavailable or stale signal, should report unknown turn state, never a guessed one.
- Given this feed, should declare low capabilities: no text streaming, no answerable requests, unconfirmed send except Claude.

---

## Conversation IPC

Add subscribe, send, interrupt and respond requests to the daemon protocol.

**Requirements**:
- Given a subscriber that reconnects, should receive a full snapshot before live events.
- Given a request the agent's capabilities do not include, should return a specific unsupported error.
- Given an older client, should keep every existing request working unchanged.

---

## CLI on the model

Move `pu read`, `pu status` and triggers onto the model and add the commands it enables.

**Requirements**:
- Given `pu read --follow`, should print new items as they arrive until interrupted.
- Given `pu wait AGENT`, should block until the turn ends and exit with a code that distinguishes completed, failed and interrupted.
- Given an agent with authoritative turn state, should fire idle triggers on turn completion, and should keep the 30-second silence rule only where no such state exists.
- Given existing `--json` output, should stay compatible for current fields.

---

## Checkpoint: observer phase

Owner review before any change to how agents run.

**Requirements**:
- Given the tasks above are merged into `pu/conversation`, should demonstrate `pu read --follow` and `pu wait` on Claude, Codex and OpenCode terminal agents.
- Given the review, should get an explicit decision to proceed, and a decision on whether this phase merges to `main` early.

---

## Session host

Add a second process host to `pu-engine` for agents driven over stdio or a local socket.

**Requirements**:
- Given an owned agent, should supervise it as a process group and report exit the way the PTY host does.
- Given any native frame in or out, should append it to a per-agent log, excluding text deltas.
- Given a recorded frame log, should replay it through a driver in tests with no agent installed.
- Given a daemon shutdown, should stop owned agents with the same grace sequence as PTY agents.

---

## Codex driver

Drive Codex through its app-server, first as a spike under `spikes/`, then in the engine.

**Requirements**:
- Given a machine signed into Codex with ChatGPT, should open a thread, send a turn and observe completion with no API key.
- Given a command approval request, should surface it and deliver the owner's decision back.
- Given a daemon restart, should resume the same native thread.
- Given a Codex version without the needed protocol, should fall back to terminal mode with a stated reason.

---

## Claude access check

Confirm how Claude Code can be driven before building its driver.

**Requirements**:
- Given the three candidate routes (the CLI's structured mode, a Node sidecar, an ACP wrapper), should test which keep a subscription login working and which can answer permission prompts.
- Given Anthropic's terms for third-party apps driving Claude Code on a subscription, should record what they permit and stop for the owner's decision if unclear.

---

## Claude driver

Drive Claude Code by the route the access check selects.

**Requirements**:
- Given a signed-in Claude Code, should open, send, stream, interrupt and resume a session.
- Given a tool permission prompt or a question from the agent, should surface it as a request and deliver the answer.
- Given no route passed the access check, should leave Claude on the observer feed and record why.

---

## ACP driver

Add one generic Agent Client Protocol driver for every other agent.

**Requirements**:
- Given any agent launched by a configured ACP command, should work with no agent-specific code.
- Given an agent's own permission option IDs, should pass them through unchanged.
- Given a capability the agent does not advertise, should report it unsupported, never emulate it.

---

## OpenCode driver

Drive OpenCode through its server, or through ACP if that proves equivalent.

**Requirements**:
- Given the ACP driver exists, should first measure what OpenCode loses over ACP before writing a native driver.
- Given a served session, should test whether a terminal UI can attach to the same session, and record the result.

---

## Answerable requests

Let the owner answer agents from the CLI and from clients.

**Requirements**:
- Given a pending request on an owned session, should mark it actionable and accept `pu approve` or `pu answer` for that exact request ID.
- Given a request that no longer exists, should refuse the answer with a specific error.
- Given a phone with view-only grants, should show the request and refuse the answer.

---

## Chat panes

Render the canonical model in the macOS, Windows and mobile apps.

**Requirements**:
- Given an owned agent, should open as a chat pane showing messages, commands, diffs, plans and requests.
- Given a terminal agent, should open as a terminal exactly as today.
- Given the agent's capability set, should show only controls that agent supports.
- Given the account an agent is signed into, should show it and the route to sign in, without PurePoint handling credentials.

---

## Checkpoint: owned phase

Owner review before any default changes.

**Requirements**:
- Given each driver, should demonstrate a full task on the owner's own subscription login.
- Given the review, should get a per-agent decision on flipping the default.

---

## Default flip

Make chat the default for each approved agent.

**Requirements**:
- Given an approved agent, should launch owned by default and keep terminal mode as a per-agent setting.
- Given an agent version that fails the driver's probe, should launch in terminal mode and say why.

---

## Observer retirement

Remove the outside-in code for agents whose default has flipped.

**Requirements**:
- Given a flipped agent launched in terminal mode, should run as a plain terminal with labeled terminal text and no native signals.
- Given that change has shipped for an agent, should delete its signal observer and transcript parser with their tests and fixtures.
- Given sessions created before the flip, should stay readable or be refused with an explicit message, never silently empty.

---

## Point Guard decision

Decide whether the Pi bridge moves behind the daemon's driver interface.

**Requirements**:
- Given the phone trust and device grant rules in PGSET, should show they hold under daemon ownership before proposing a move.
- Given the owner keeps the bridge app-owned, should record the decision and close the task with no code change.

---

## Merge to main

Land `pu/conversation`.

**Requirements**:
- Given the branch, should pass the full Rust workflow and the owner-run macOS and Windows app suites at the exact merge head.
- Given the merge, should update the CLI spec, the IPC spec, the cross-reference matrix and the changelog in the same change.
