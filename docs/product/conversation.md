# Chat Agents and the Conversation Model

**Maturity: CONVERGING** | ID Prefix: CONV | Dependencies: `architecture/agent-execution.md`, `architecture/ipc-api.md`, `product/agent-lifecycle.md`, `product/agent-read.md`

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
   →  conversation_get / conversation_subscribe / conversation_poll  →  CLI and apps
```

An agent has a **mode**: `terminal` (a PTY, as before) or `chat` (this spec). A chat agent is an ordinary manifest agent with `mode: chat`. It has no PTY. Its process is disposable: it is started on the first message and reopened from the agent's own session ID on the next message after it stops. The daemon checks once a minute and stops a process that has been idle for 15 minutes, but only when its driver can resume a session and nothing is waiting on the person; any other process runs until the agent exits, is stopped or is killed.

A conversation is a list of **items** (user message, assistant message, reasoning, command, file change, tool, plan, notice), at most one current **turn**, and the **requests** the agent is waiting on (approvals and questions). Each change is one **event**. The same item ID replaces the earlier copy.

A turn is **starting** from the moment its message is submitted until the agent shows it has taken it (`acknowledged`), then **working** until it ends as completed, failed or interrupted. A failed turn carries a `failure` kind: `usage_limit` (with `retry_at_ms` when the agent says when it resets), `auth` (not signed in) or `other`. A turn can also start with no message from the person, when the agent speaks on its own (a background task reporting back); it is shown as a turn of its own.

## Research Notes

**Researched: 2026-11-29, updated 2026-12-01.** Background, the audit of the outside-in observers and the comparison with T3 Code are in `docs/research/unified-conversation-adapter.md`. Findings for each open question:

- *Default to chat (CONV-012).* Claude Code and OpenCode have been run live through the daemon; Codex has been run only to a failed sign-in, and Gemini and Cursor not at all (Verification Status). The macOS app has now been built and its model tests run in CI; the Windows app is unit-tested but not run on Windows; the iPhone app opens chat agents as terminals. Clients already ask for chat with `prefer_chat`, so a daemon default only changes what the CLI and older clients get.
- *Triggers and swarms (CONV-013).* Idle triggers fire after 30 seconds of output silence (`trigger_executor.rs`), the one place the engine still treats silence as completion (AL-001). A chat agent reports turn completion as an event (`TurnEnded`), so a trigger could fire on it exactly. Chat agents are spawned with `no_trigger` today, and swarm and schedule definitions spawn terminal agents unless an agent's `mode` is `chat`.
- *Point Guard (CONV-014).* The Pi bridge is this adapter in miniature: an app-owned Node bridge to Pi's RPC with `send`, `stop`, `new`, `resume`, `answer` and `history` (PGSET). Under daemon ownership it would survive the app quitting and be reachable from the phone and CLI like any chat agent; the phone's device trust and grants (PGSET) are written against the app-owned bridge and would have to be shown to hold first.
- *Attachments (CONV-015).* Claude's `stream-json` input and ACP's prompt content both accept image parts (OpenCode advertises `promptCapabilities.image`); the canonical message is text only, and the CLI has no way to send a file.
- *Windows stream (CONV-016).* The macOS app subscribes (`conversation_subscribe`); the Windows shell's Tauri backend has no subscription transport for conversations, so it polls `conversation_poll`, which returns only the events since the revision it holds.

## Decisions

- ! [CONV-001] The daemon owns chat sessions and drives each agent through the agent's own structured protocol — never by scraping a terminal. Process liveness and turn state stay separate, as in AL-001; for a chat agent the turn state is authoritative because the daemon holds the session.
- ! [CONV-002] Three drivers cover the supported agents: Claude Code over `stream-json` with its control channel, Codex over `codex app-server`, and one generic Agent Client Protocol (ACP) driver for OpenCode, Gemini, Cursor and any agent a user adds — one driver per protocol, not per agent.
- ! [CONV-003] Drivers are pure state machines with no I/O — a recorded session replays through a driver in tests with no agent installed, and the engine has one process host for all of them because all three protocols are newline-delimited JSON.
- ! [CONV-004] The agent runs under its own command with its own login — PurePoint never handles the agent's credentials, so subscriptions keep working exactly as they do in the terminal.
- ! [CONV-005] Capabilities are reported per driver and nothing is emulated — a client shows only what the agent supports, and the agent's own option IDs are sent back unchanged.
- ! [CONV-006] Unknown native items become a generic tool item; unknown event and item types are ignored by clients — a newer agent, or a newer daemon on the same protocol version, never breaks an older client. A protocol version change is separate: a client refuses a daemon on another version before it reads any conversation (IPC versioning).
- ! [CONV-007] Messages are queued one turn at a time in the driver — behaviour is the same whether or not an agent accepts input mid-turn.
- ! [CONV-008] The daemon saves each conversation to `.pu/conversations/<agent>.json` and reopens the agent's session by its native ID — a daemon restart loses no conversation. If the agent cannot reopen that session, the next message starts a new one and the conversation says so.
- ! [CONV-009] A chat agent reports its turn state through the existing signal snapshot — clients that already show working, waiting and finished need no change to show them for chat agents.
- ! [CONV-010] Terminal-era commands keep working where they have a meaning: `pu send` submits a message and `pu read` returns the conversation. `pu attach`, `pu logs` and raw key input return `NOT_A_TERMINAL`.
- ! [CONV-011] The daemon's default mode stays `terminal`. A client that can render a chat sends `prefer_chat` with a spawn and the daemon decides — no client keeps a list of which agents can chat. A spawn's mode is, in order: the `mode` the request names, else the agent's configured `mode`, else chat when the request sends `prefer_chat` and the agent can be one, else terminal. So an older or unported client that names no mode gets a chat only for an agent configured with `mode: chat`, and can then list an agent it cannot show.
- ! [CONV-017] Every ID the daemon hands out for something the agent named (items, requests, turns it started itself) carries a prefix unique to that process of the agent — agents reuse counters such as `1` after a restart, and a saved conversation must never have a new item replace an old one. IDs PurePoint makes itself are UUIDs.
- ! [CONV-018] A stop is held until the agent has taken the message, then sent; if the turn has not ended ten seconds after the person asked, the daemon stops the agent's process and ends the turn as interrupted — stopping before the agent has the message can be ignored or strand the session, and Stop must always work. The session reopens on the next message.
- ! [CONV-019] Every approval can be declined. When an ACP agent offers only ways to allow, the daemon adds a decline option and answers the agent with the protocol's `cancelled` outcome — a person is never left with only "yes".
- ! [CONV-020] The daemon checks an agent's program only with quick, passive commands (`--version`, `--help`, the agent's own sign-in status command), never by opening a session — a health check must not spend the person's plan or leave a session behind. Results are cached for five minutes. A command set by the project's own config is never run by a health check, only looked up on `PATH` (or reported from a probe an explicit spawn already made): a repository must not get a program run because someone opened a settings page.
- ! [CONV-021] Every frame to and from a chat agent is kept in `.pu/conversations/<agent>.frames.ndjson` (streamed text deltas left out, rotated at 8 MiB, deleted with the agent) — when a turn goes wrong on someone's machine there is a record of what the agent actually sent.
- ! [CONV-022] Replay fixtures hold both directions of a real session, and a replay fails if a driver sends a frame the recorded client did not, omits one, or sends it at a different point — a fixture that only feeds input proves nothing about what PurePoint sends.
- ! [CONV-023] One event stream (`crates/pu-core/tests/fixtures/conversation/shared-stream.json`, built from the recordings by the daemon's tests) is replayed by the Rust reducer, the Swift model and the TypeScript model, and each must reach the same final snapshot — three folds of one model cannot be allowed to drift.

## Open Questions

The decisions above are firm. These questions are narrowed to the options below and wait on the owner (the epic's checkpoints); the spec reaches DECIDED when each is answered.

- ? [CONV-012] When should the daemon's own default become `chat` for an agent type? (a) Per agent, at the owned-phase checkpoint, once every client renders conversations and that driver is proven against a signed-in agent; the terminal stays a per-agent setting. (b) Never as a daemon default: keep CONV-011 and let each client ask with `prefer_chat`. (a) gives CLI-only users chat without flags; (b) keeps an older client from meeting an agent it cannot show, except for an agent configured with `mode: chat` in `.pu/config.yaml` when the client names no mode (the iPhone app then lists a chat agent it opens as a terminal).
- ? [CONV-013] Should triggers and swarms run on chat agents? (a) Yes, firing idle triggers on the real turn-ended event instead of 30 seconds of silence. (b) Not yet: chat agents spawn with no trigger until the observer phase lands. (a) is more accurate; (b) avoids two trigger paths while terminal agents still use the silence rule.
- ? [CONV-014] Should Point Guard's Pi bridge move behind this model, or stay app-owned (PGSET-002)? (a) Move it, once the phone trust and device-grant rules are shown to hold under daemon ownership. (b) Keep it app-owned and record that. (a) gives Point Guard one model with every other agent, survival across app restarts and CLI access, at the cost of re-proving the phone's trust rules against a daemon-owned session; (b) keeps those rules as proven and leaves two chat paths to maintain.
- ? [CONV-015] Images and other attachments in a message. (a) Add attachment parts to the message and pass them to drivers whose protocol carries them (Claude, ACP), reported per capability. (b) Text only, with files referenced by path. (a) matches the terminal experience; (b) keeps the model and every client simpler.
- ? [CONV-016] A conversation stream for the Windows shell. (a) A Tauri-side subscription, as macOS has. (b) Keep polling `conversation_poll` on a timer. (a) is instant and lighter on the daemon; (b) already works and needs no new transport.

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

A spawn that names no mode uses the agent's `mode`; with none, `prefer_chat` from the client; otherwise a terminal. With `prefer_chat`, an agent whose installed program is too old for its chat mode opens as a terminal; asked for explicitly (`mode: chat` or `--chat`), the spawn is refused with the reason.

Built-in agents: `claude` → claude driver; `codex` → codex driver (`codex app-server`); `opencode` → acp driver (`opencode acp`). An agent a user names `gemini` or `cursor` also defaults to the acp driver (`<command> --experimental-acp` and `<command> acp`); neither has been run. Claude keeps its configured launch args in chat mode; Codex and ACP servers take different flags and get none of them.

### IPC (protocol 16)

| Request | Reply |
|---|---|
| `spawn` with `mode: "chat"`, or `prefer_chat: true` | `spawn_result` |
| `conversation_get {agent_id, limit?}` | `conversation {snapshot}`. With `limit`, only the newest that many items; `snapshot.omitted_items` counts the rest. |
| `conversation_subscribe {agent_id, limit?}` | `conversation_subscribed {snapshot}`, then `conversation_update {agent_id, revision, event}` per change. Sent again in full if the subscriber falls behind. Ends with `CONVERSATION_CLOSED` when the agent is killed. Any later request ends the stream. |
| `conversation_poll {agent_id, after_revision, limit?}` | `conversation_updates {agent_id, revision, events}`: the changes after that revision (none if nothing changed). `conversation {snapshot}` instead when the daemon no longer holds that far back (it keeps the last 2048 changes) or the revision is not one it issued. |
| `conversation_send {agent_id, text}` | `conversation_sent {agent_id, turn_id}` |
| `conversation_interrupt {agent_id}` | `ok` |
| `conversation_respond {agent_id, request_id, decision}` | `ok` |
| `agent_health {project_root}` | `agent_health_report {agents}`: per configured agent, `installed`, `version`, `signed_in` (absent when the agent has no quick way to tell), `chat` (`supported`, `unsupported`, `unknown`, `none`) and `tested_version` when the installed program is older than the one chats were tested with. |

Events: `thread`, `turn_started`, `turn_acknowledged`, `turn_ended {status, error?, failure?, retry_at_ms?}`, `capabilities`, `item`, `text_delta`, `request`.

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
| `pu doctor` | Each configured agent: installed, version, signed in, usable as a chat |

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
- REQ-CONV-013: Given a message the agent has not shown it took, should report the turn as starting, not working.
- REQ-CONV-014: Given a stop before the agent took the message, should hold the stop until it has, and should end the turn as interrupted even if the agent never answers.
- REQ-CONV-015: Given two processes of one agent, should never hand out the same ID for different things.
- REQ-CONV-016: Given output from the agent with no message from the person, should show it as a running turn of its own.
- REQ-CONV-017: Given a turn refused for a usage limit or a missing sign-in, should say which, and when a limit resets if the agent said.
- REQ-CONV-018: Given a client that prefers chats and an agent that cannot be one here, should open a terminal; given an explicit request for a chat, should refuse and say why.
- REQ-CONV-019: Given a permission request with no way to refuse, should offer one.
- REQ-CONV-020: Given a revision a client holds, should serve only the changes since, or the whole conversation when it cannot.
- REQ-CONV-021: Given a recorded session, should send exactly the frames the recorded client sent, at the same points.

## Verification Status

What has been run, and against what, as of 2026-12-01:

| Path | Evidence |
|---|---|
| Claude Code 2.1.333 | Live through the daemon and CLI: turn, file-edit approval, question, a stop sent the instant after the message (held, then honoured), follow-up, resume after daemon restart. Three replay fixtures with both directions: approval, question, stop. |
| OpenCode 1.19.6 (ACP) | Live through the daemon and CLI: turn with a command and an edit, follow-up, resume after restart. Replay fixture with both directions. |
| Codex 0.172.0 | Live handshake, thread start and a turn that fails for lack of a login (reported as `auth`). The fixture is that session, both directions. **A signed-in turn, approvals and resume are written from the published schema and not yet run.** |
| Gemini, Cursor | Through the generic ACP driver. Not run. |
| Usage limits | Claude's and Codex's limit signals are handled from their published shapes and tested with hand-written frames. **No real limit was hit.** |
| Agent speaking unprompted | Tested with a hand-written frame after a recorded session. **Not seen live.** |
| Guaranteed stop | Tested against a stand-in agent that ignores the stop request. |
| `pu doctor` / `agent_health` | Live: Claude Code reported installed, signed in and chat-capable; OpenCode installed and chat-capable; a missing Codex reported not installed. A too-old program is tested with a stand-in. |
| macOS app | Built with Xcode in CI (macOS Build & Test and the universal release archive), and its tests pass, `ConversationModelTests` included: the model folds the shared stream to the daemon's final state. **The chat pane has not been used by a person against a live agent.** |
| iPad app | Shares the macOS model and chat view. **Not built for iPad in CI or run on an iPad.** |
| Windows app | Type-checked, linted and unit-tested; its fold replays the shared stream. **Not run on Windows.** The Windows process launch for `.cmd` agent shims is unrun. |

To capture a session from a signed-in machine as a fixture, start the daemon with `PU_CONVERSATION_LOG_DIR=<dir>`; every frame to and from each chat agent (text deltas included) is appended to `<dir>/<agent>.ndjson`. Remove machine paths and account details, add a `{"call":…}` line before each frame the client sent because the person did something, and replay it as the tests in `crates/pu-core/src/conversation/replay.rs` do.

### Still to verify on a signed-in machine

1. Spawn a Claude Code agent from the app. It should open as a chat pane; send a message, approve an edit, answer a question, stop a turn, quit and relaunch, and send again.
2. Run `pu doctor` and check it matches the machine. Then spawn a Codex agent as a chat with `PU_CONVERSATION_LOG_DIR` set, run a turn that executes a command and edits a file, approve both, and resume after a daemon restart. Commit the captured frames as a fixture and add a replay test beside the existing ones in `crates/pu-core/src/conversation/replay.rs`.
3. On Windows, spawn a Claude Code or OpenCode chat agent and confirm the process starts (npm `.cmd` shims) and is gone after `pu kill`.

Known gaps: the iPhone app lists chat agents but opens them as terminals, which a chat agent does not have. Swarms and schedules spawn terminal agents unless an agent's `mode` is set to `chat` in `.pu/config.yaml`.

## Sum Sheet

ownSession ∧ agentsOwnLogin ∧ pureDrivers ∧ oneModel ∧ noEmulation ∧ savedAndResumable ∧ recoversFromLostSession ∧ terminalStillAvailable ∧ idsNeverCollide ∧ stopAlwaysWorks ∧ everyRequestDeclinable ∧ passiveHealth ∧ fixturesAssertOutbound ∧ oneStreamThreeFolds. DefaultToChat ⇒ everyClientRenders ∧ driverProvenSignedIn.
