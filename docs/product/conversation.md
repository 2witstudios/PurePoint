# Chat Agents and the Conversation Model

**Maturity: DECIDED** | ID Prefix: CONV | Dependencies: `architecture/agent-execution.md`, `architecture/ipc-api.md`, `product/agent-lifecycle.md`, `product/agent-read.md`

## Purpose

Let any supported coding agent be the backend of one rich conversation, with no terminal UI, while it keeps the login and plan the person already has. The daemon runs the agent's own program in its structured mode and turns what it says into one canonical model. Every client renders that model.

Research and the comparison with T3 Code: `docs/research/unified-conversation-adapter.md`.

## Conceptual Model

```
agent's own program (claude, codex, opencode, …), signed in as usual
   ↕  newline-delimited JSON over stdin/stdout
driver  (pure state machine, pu-core/src/conversation/{claude,codex,acp}.rs)
   →  Event  →  Conversation reducer  →  Snapshot
chat host  (pu-engine/src/chat.rs): process, pipes, persistence
   →  conversation_get / conversation_subscribe  →  CLI and apps
```

An agent has a **mode**: `terminal` (a PTY, as before) or `chat` (this spec). A chat agent is an ordinary manifest agent with `mode: chat`. It has no PTY. Its process is disposable: it is started on the first message, stopped after 15 idle minutes, and reopened from the agent's own session ID on the next message.

A conversation is a list of **items** (user message, assistant message, reasoning, command, file change, tool, plan, notice), at most one current **turn**, and the **requests** the agent is waiting on (approvals and questions). Each change is one **event**. The same item ID replaces the earlier copy.

## Decisions

- ! [CONV-001] The daemon owns chat sessions and drives each agent through the agent's own structured protocol — never by scraping a terminal. Process liveness and turn state stay separate, as in AL-001; for a chat agent the turn state is authoritative because the daemon holds the session.
- ! [CONV-002] Three drivers cover the supported agents: Claude Code over `stream-json` with its control channel, Codex over `codex app-server`, and one generic Agent Client Protocol (ACP) driver for OpenCode, Gemini, Cursor and any agent a user adds — one driver per protocol, not per agent.
- ! [CONV-003] Drivers are pure state machines with no I/O — a recorded session replays through a driver in tests with no agent installed, and the engine has one process host for all of them because all three protocols are newline-delimited JSON.
- ! [CONV-004] The agent runs under its own command with its own login — PurePoint never handles the agent's credentials, so subscriptions keep working exactly as they do in the terminal.
- ! [CONV-005] Capabilities are reported per driver and nothing is emulated — a client shows only what the agent supports, and the agent's own option IDs are sent back unchanged.
- ! [CONV-006] Unknown native items become a generic tool item; unknown event and item types are ignored by clients — a newer agent or daemon never breaks an older client.
- ! [CONV-007] Messages are queued one turn at a time in the driver — behaviour is the same whether or not an agent accepts input mid-turn.
- ! [CONV-008] The daemon saves each conversation to `.pu/conversations/<agent>.json` and reopens the agent's session by its native ID — a daemon restart loses no conversation. If the agent cannot reopen that session, the next message starts a new one and the conversation says so.
- ! [CONV-009] A chat agent reports its turn state through the existing signal snapshot — clients that already show working, waiting and finished need no change to show them for chat agents.
- ! [CONV-010] Terminal-era commands keep working where they have a meaning: `pu send` submits a message and `pu read` returns the conversation. `pu attach`, `pu logs` and raw key input return `NOT_A_TERMINAL`.
- ! [CONV-011] The daemon's default mode stays `terminal`. A client asks for `chat` only when it can render one — an older or unported client never receives an agent it cannot show.

## Open Questions

- ? [CONV-012] When should the daemon's own default become `chat` for an agent type? Blocked on every client rendering conversations and on each driver being proven against a signed-in agent.
- ? [CONV-013] Should triggers and swarms run on chat agents? Chat agents are spawned with no trigger today. Turn completion is now a real event, which is what idle triggers were approximating.
- ? [CONV-014] Should Point Guard's Pi bridge move behind this model, or stay app-owned (PGSET-002)?
- ? [CONV-015] Images and other attachments in a message. The model carries text only.
- ? [CONV-016] A conversation stream for the Windows shell. The Windows app polls `conversation_get`.

## Interfaces

### Configuration

`.pu/config.yaml`, per agent:

```yaml
agents:
  claude:
    name: claude
    mode: chat          # open as a chat when a spawn does not say
  myagent:
    name: myagent
    command: myagent acp   # a command that starts the agent's ACP server
    driver: acp            # claude | codex | acp
    mode: chat
```

Built-in agents: `claude` → claude driver; `codex` → codex driver (`codex app-server`); `opencode` → acp driver (`opencode acp`). An agent a user names `gemini` or `cursor` also defaults to the acp driver (`<command> --experimental-acp` and `<command> acp`); neither has been run. Claude keeps its configured launch args in chat mode; Codex and ACP servers take different flags and get none of them.

### IPC (protocol 15)

| Request | Reply |
|---|---|
| `spawn` with `mode: "chat"` | `spawn_result` |
| `conversation_get {agent_id}` | `conversation {snapshot}` |
| `conversation_subscribe {agent_id}` | `conversation_subscribed {snapshot}`, then `conversation_update {agent_id, revision, event}` per change. Sent again in full if the subscriber falls behind. Any later request ends the stream. |
| `conversation_send {agent_id, text}` | `conversation_sent {agent_id, turn_id}` |
| `conversation_interrupt {agent_id}` | `ok` |
| `conversation_respond {agent_id, request_id, decision}` | `ok` |

`decision` is `{option_id?, answers?, text?}`: an approval names one of the request's option IDs; a question maps each question ID to the chosen labels or typed text. Status reports and manifest entries carry `mode: "chat"`.

Errors: `NOT_A_CHAT` (conversation request on a terminal agent), `NOT_A_TERMINAL` (terminal request on a chat agent), `NOT_FOUND` (no such pending request), `INVALID_STATE` (no turn to interrupt), `SPAWN_FAILED` (the agent's program could not start).

### CLI

| Command | Does |
|---|---|
| `pu spawn --chat` / `--terminal` | Choose the mode for one spawn |
| `pu read <agent> --follow` | Print the conversation, then each item as it finishes |
| `pu chat <agent>` | The conversation and anything it is waiting on |
| `pu wait <agent> [--timeout s]` | Block until the turn ends or the agent needs a person. Exit: 0 finished, 1 failed, 2 stopped, 3 waiting on you, 124 timed out |
| `pu stop <agent>` | Stop the running turn; the agent stays |
| `pu approve <agent> [--session\|--always\|--option id]` | Allow a pending approval |
| `pu deny <agent> [--reason text]` | Refuse a pending approval |
| `pu answer <agent> <answer>…` | Answer a pending question, one answer per question |

## Requirements

- REQ-CONV-001: Given a chat agent and a message, should start the agent's own program in its structured mode, with the agent's own login, and run the message as one turn.
- REQ-CONV-002: Given two events for one native item, should hold one item with the latest content.
- REQ-CONV-003: Given an approval or question from the agent, should hold it by ID until it is answered, cancelled or its turn ends, and should deliver an answer to that exact request only.
- REQ-CONV-004: Given an answer for a request that does not exist, should refuse it.
- REQ-CONV-005: Given a stop during a turn, should end the turn as interrupted and keep the agent usable.
- REQ-CONV-006: Given an agent process that exits mid-turn, should fail the turn with the reason, including what the agent wrote to stderr, and never leave it running.
- REQ-CONV-007: Given a daemon restart, should show the saved conversation and reopen the agent's session on the next message.
- REQ-CONV-008: Given a session the agent cannot reopen, should say so and start a new session on the next message, never fail every message the same way.
- REQ-CONV-009: Given a subscriber, should deliver a snapshot and then every change with no gap, and a full snapshot again if it falls behind.
- REQ-CONV-010: Given a terminal-only request on a chat agent, should refuse it with a message naming the commands that work.
- REQ-CONV-011: Given an agent type with no chat driver, should refuse to spawn it as a chat and say how to add a driver.
- REQ-CONV-012: Given a killed chat agent, should stop its process and delete its saved conversation.

## Verification Status

What has been run, and against what, as of 2026-11-29:

| Path | Evidence |
|---|---|
| Claude Code 2.1.332 | Live through the daemon and CLI: turn, file-edit approval, question, stop mid-reply, follow-up, resume after daemon restart. Replay fixture from a real session. |
| OpenCode 1.19.6 (ACP) | Live through the daemon and CLI: turn with a command and an edit, follow-up, resume after restart. Replay fixture from a real session. |
| Codex 0.172.0 | Live handshake, thread start and a turn that fails for lack of a login. The fixture is that session. **A signed-in turn, approvals and resume are written from the published schema and not yet run.** |
| Gemini, Cursor | Through the generic ACP driver. Not run. |
| macOS and iPad app | Model and subscription type-checked with Swift 6.2 on Linux; the model replayed a live daemon stream to the daemon's own final state. **The app has not been built in Xcode.** |
| Windows app | Type-checked, linted and unit-tested; its event fold replays the same live stream. **Not run on Windows.** The Windows process launch for `.cmd` agent shims is unrun. |

To capture a session from a signed-in machine as a fixture, start the daemon with `PU_CONVERSATION_LOG_DIR=<dir>`; every frame to and from each chat agent is appended to `<dir>/<agent>.ndjson`.

### Still to verify on a signed-in machine

1. Build the macOS app in Xcode and run its tests (`ConversationModelTests` covers the new model). Fix any compile errors in `Views/Chat/AgentChatView.swift`, the one file that could not be type-checked against real SwiftUI.
2. Spawn a Claude Code agent from the app. It should open as a chat pane; send a message, approve an edit, answer a question, stop a turn, quit and relaunch, and send again.
3. Spawn a Codex agent as a chat with `PU_CONVERSATION_LOG_DIR` set, run a turn that executes a command and edits a file, approve both, and resume after a daemon restart. Commit the captured frames as a fixture and add a replay test beside the existing ones in `crates/pu-core/src/conversation/replay.rs`.
4. On Windows, spawn a Claude Code or OpenCode chat agent and confirm the process starts (npm `.cmd` shims) and is gone after `pu kill`.

Known gaps: the iPhone app lists chat agents but opens them as terminals, which a chat agent does not have. Swarms and schedules spawn terminal agents unless an agent's `mode` is set to `chat` in `.pu/config.yaml`.

## Sum Sheet

ownSession ∧ agentsOwnLogin ∧ pureDrivers ∧ oneModel ∧ noEmulation ∧ savedAndResumable ∧ recoversFromLostSession ∧ terminalStillAvailable. DefaultToChat ⇒ everyClientRenders ∧ driverProvenSignedIn.
