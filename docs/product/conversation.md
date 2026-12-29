# Chat Agents and the Conversation Model

**Maturity: SPECIFIED for the chat redesign scope (session info, controls, attachments, queue and steering, nesting: CONV-015, CONV-016, CONV-024 to CONV-034); CONV-012 and CONV-013 are decided** | ID Prefix: CONV | Dependencies: `architecture/agent-execution.md`, `architecture/ipc-api.md`, `product/agent-lifecycle.md`, `product/agent-read.md`, `product/chat-ui.md`

## Purpose

Let any supported coding agent be the backend of one rich conversation, with no terminal UI, while it keeps the login and plan the person already has. The daemon runs the agent's own program in its structured mode and turns what it says into one canonical model. Every client renders that model.

Research and the comparison with T3 Code: `docs/research/unified-conversation-adapter.md`.

## Conceptual Model

```
agent's own program (claude, codex, opencode, …), signed in as usual
   ↕  newline-delimited JSON over stdin/stdout
driver  (pure state machine from BYO Agent Kit, selected by pu-core)
   →  Event  →  Conversation reducer  →  Snapshot
chat host  (pu-engine/src/chat.rs): process, pipes, persistence
   →  conversation_get / conversation_subscribe / conversation_poll  →  CLI and apps
```

An agent has a **mode**: `terminal` (a PTY, as before) or `chat` (this spec). A chat agent is an ordinary manifest agent with `mode: chat`. It has no PTY. Creating a blank chat starts its agent in the background so the composer can show the controls it reports before the first message. The agent's process stays running between turns, for every chat driver, so background work the agent started keeps running. A project can set `chatIdleStopMinutes` in `.pu/config.yaml` to have the daemon (checking once a minute) stop a process idle that long when no work or request is pending, the session can be reopened or has never run a turn, and the process has no processes of its own still running. Saved controls remain available while the process is stopped.

A conversation is a list of **items** (user message, assistant message, reasoning, command, file change, tool, plan, notice), at most one current **turn**, and the **requests** the agent is waiting on (approvals and questions). Each change is one **event**. The same item ID replaces the earlier copy.

Beside the items, a conversation holds **session info**: what the agent says about the session as a whole (title, the commands and skills it offers, its models and modes and which is current, token usage against the context window, cost when the agent reports one, its usage limit, MCP servers and account). Session info comes from the agent. Codex model and mode selections also appear while they are staged for the next turn (CONV-029). A conversation also holds the **queue**: messages the person sent while a turn ran, waiting for the next turn, each of which can be removed or, where the agent allows, sent now. Items carry the time the daemon first and last saw them, and an item produced by a subagent names the item that started it, so clients can nest it.

A turn is **starting** from the moment its message is submitted until the agent shows it has taken it (`acknowledged`), then **working** until it ends as completed, failed or interrupted. A failed turn carries a `failure` kind: `usage_limit` (with `retry_at_ms` when the agent says when it resets), `auth` (not signed in) or `other`. A turn can also start with no message from the person, when the agent speaks on its own (a background task reporting back); it is shown as a turn of its own.

A tracked chat submission binds a client request ID, scoped to the receiving chat, to a message ID and a reserved turn ID. The daemon durably admits the message to its queue before dispatch. It saves the transition to starting before handing the prompt to the native driver. A duplicate request with the same payload reads the existing receipt. A conflicting payload is an error. A native steer may attach the message to an existing turn, which the receipt reports separately. The terminal receipt remains queryable when newer turns run.

The daemon restores inputs it still held, in queue order. An in-flight submission with no recorded result becomes uncertain when the daemon restarts. An agent process exit before acknowledgement can also leave uncertain delivery. The daemon never replays these submissions. A message that Claude said it queued, and never began by the end of all it wrote, has a known outcome instead: once its process is gone it is the daemon's again, in its place in the queue. Exact wait reports related approval or question requests, withdrawal, interruption, native failure or completion. ACP stop reasons are kept verbatim. Token and request limits end the turn without claiming completion.

Ordinary CLI text joins the same FIFO queue. The sender sees the receipt as observed when the daemon responds. A held message is queued, a dispatched message is awaiting agent acknowledgement, and an acknowledged message is accepted. Completion, failure, interruption, withdrawal and uncertainty are distinct outcomes. Older daemons can accept plain chat text through the legacy route, which gives the sender a turn ID without a tracked receipt.

Sender attribution for managed CLI agents comes from the receiving project's manifest. The message retains its original text independently of the sender record. Identified senders, CLI and desktop source labels, trigger provenance and unresolved identity are informational context. The native driver preserves command syntax and adds a separate context part where appropriate.

## Research Notes

**Researched: 2026-11-29, updated 2026-12-01.** Background, the audit of the outside-in observers and the comparison with T3 Code are in `docs/research/unified-conversation-adapter.md`. Findings for each open question:

- *Default to chat (CONV-012).* The daemon uses program capability to choose the host. Claude Code, Codex, and OpenCode have signed-in captures from CHAT-1.1. Configured drivers declare the protocol of custom commands.
- *Triggers and swarms (CONV-013).* What triggers do is in [triggers.md](triggers.md). Their messages keep their FIFO identity and delivery receipt.
- *Attachments (CONV-015).* Claude's `stream-json` input and ACP's prompt content both accept image parts (OpenCode advertises `promptCapabilities.image`); Codex takes `localImage` input items. All three were run live with an image (CHAT-1.1); OpenCode delivers the image to any model but only a vision model reads it. Files are already uploaded to the daemon by `attach_file`, which answers with a path.
- *Windows stream (CONV-016).* The macOS app subscribes (`conversation_subscribe`); the Windows shell's Tauri backend has no subscription transport for conversations, so it polls `conversation_poll`, which returns only the events since the revision it holds.
- *What each agent sends (chat redesign, CHAT-1.1, 2026-12-01).* Signed-in Claude Code 2.1.333, Codex 0.171.0 and OpenCode 2.1.3 were driven with the drivers' own launch through every element of the approved design; the sessions are fixtures in `crates/pu-core/tests/fixtures/conversation/live/`, and `docs/research/chat-parity-findings.md` records, for each element, the frame that proves it or its absence. In short: Claude reports commands, skills, models, account and MCP status at `initialize`/`system/init`, usage per call with the context window and cost per turn, subagents (`task_*`, `parent_tool_use_id`), compaction (`compact_boundary`), Edit hunks (`structuredPatch`), and takes `set_model`, `set_permission_mode`, image blocks, `@path` mentions and, for a message sent mid-turn, `priority: "now"` (interrupt, then run it); Codex reports models, skills, account, rate limits, MCP status, token usage with `modelContextWindow`, sub-agents, compaction items and unified diffs, takes per-turn model and policy, skill, mention and image inputs, and steers a running turn with `turn/steer`, and reports no cost; OpenCode reports commands, usage with cost, model, effort and mode config options and compaction metadata, takes `set_config_option`, `set_mode`, image and `resource_link` parts, and refuses a second prompt while one runs. No agent sent a session title.

## Decisions

- ! [CONV-001] The daemon owns chat sessions and drives each agent through the agent's own structured protocol — never by scraping a terminal. Process liveness and turn state stay separate, as in AL-001; for a chat agent the turn state is authoritative because the daemon holds the session.
- ! [CONV-002] Three drivers cover the supported agents: Claude Code over `stream-json` with its control channel, Codex over `codex app-server`, and one generic Agent Client Protocol (ACP) driver for OpenCode, Gemini, Cursor and any agent a user adds — one driver per protocol, not per agent.
- ! [CONV-003] Drivers are pure state machines with no I/O — a recorded session replays through a driver in tests with no agent installed, and the engine has one process host for all of them because all three protocols are newline-delimited JSON.
- ! [CONV-004] The agent runs under its own command with its own login — PurePoint never handles the agent's credentials, so subscriptions keep working exactly as they do in the terminal.
- ! [CONV-005] Capabilities are reported per driver and nothing is emulated — a client shows only what the agent supports, and the agent's own option IDs are sent back unchanged.
- ! [CONV-006] Unknown native items become a generic tool item; unknown event and item types are ignored by clients — a newer agent, or a newer daemon on the same protocol version, never breaks an older client. A protocol version change is separate: a client refuses a daemon on another version before it reads any conversation (IPC versioning).
- ! [CONV-007] The daemon holds all submissions in FIFO order and shows them in the snapshot's `queued` list. Ordinary interactive Send can offer the eligible front of the queue to a native follow-up transport bound to the turn the person saw. Ordinary `pu send` applies the same policy to the running turn at admission, including for managed-agent senders. **Queue for next turn**, `pu send --queue`, slash or shell commands, trigger injections, and unsupported adapters use the next available turn. A follow-up waits behind any earlier next-turn entry and while a human response is pending.
- ! [CONV-008] The daemon saves each conversation to `.pu/conversations/<agent>.json` and reopens it by native session ID. A conversation of 256 KB or more is saved as its changes: `<agent>.json` names a random ID under `changes`, and `<agent>.changes.ndjson` beside it starts with that ID, then has one line per save with what differs from the save before (the new number of items, the items that changed by index, the other fields that changed or are gone). It is written whole again at its first save after the daemon opened it, and once its changes would pass half of it (at least 1 MB) — so a long chat isn't rewritten whole at every change, and replacing the whole file is one atomic step: a changes file whose ID isn't the whole file's is never read. A save counts only once it is on disk (fsync, and of the folder for a new file). Before each line the daemon checks that `<agent>.json` is still the file it wrote (same identity, same length) and the changes file as long as it left it; if either was replaced, changed or removed under the open chat (a checkout, a restored backup, a person), or can't be opened, that save writes the whole file instead. A last line without its end, or one that isn't JSON, is a write that was cut off and is left out; any other line that can't be read or applied, and a first line that isn't the header (a changes file is made by a rename, so its first line is never cut off), makes the chat unreadable, like a whole file that can't be read: it is refused and both files stay, so no saved line after it is dropped by the next whole write. A save that failed is tried again after five seconds with nothing changed since. Removing a project waits for each chat's last save, at most ten seconds. A chat whose last save still runs after that can't be opened, nor its project added again, until it has finished: each waits up to five seconds, then is refused with a message to try again in a moment. So a chat opened anew never shares its files with an older writer. Killing that agent still removes both files, when its last save has ended. When a chat came with a checkout or a newly added project, nothing waiting in it is sent: both files are read, and one whole file is left. Killing the agent removes both. A private record of running processes survives crashes and shutdowns. Startup staggers recovery of running chats and chats with held messages. It skips suspended and killed chats and leaves other stopped chats alone. A restore with no work to send only reopens an existing native session. Held messages follow the normal queue once the process opens. An automatic reopen failure preserves the existing session for the next explicit attempt. If that explicit reopen fails, the conversation says that the following message will start a new session.
- ! [CONV-009] A chat agent reports its turn state through the existing signal snapshot — clients that already show working, waiting and finished need no change to show them for chat agents.
- ! [CONV-010] `pu send` submits a conversation message, and `pu send --keys C-c` interrupts the turn. `pu read` returns the conversation and `pu wait` waits for the turn or a pending request. `pu attach`, `pu logs`, and raw terminal input return `NOT_A_TERMINAL` for a chat agent.
- ! [CONV-011] The daemon resolves spawn mode centrally. Explicit request mode takes precedence over agent configuration, which takes precedence over the capability-based default in CONV-012. The legacy `prefer_chat` hint still requests the capability-based default.
- ! [CONV-012] The CLI, apps, swarms, and point guard tools default to chat when `AgentHealth.chat` is `supported`. Terminal is available through `pu spawn --terminal`, `mode: terminal` in agent configuration, and the desktop chat preference. Automatic selection uses a terminal for terminal agent types, command spawns, and agents with unsupported or unknown chat capability. An explicit chat request, including an agent configured with `mode: chat`, is refused with the reason when chat is unavailable. A command spawn takes precedence over a configured mode.
- ! [CONV-013] Chat agents can run in swarms and have [triggers](triggers.md). A trigger's message is a tracked submission: its request ID is saved before it is sent, it is admitted only while the chat is as idle as the trigger found it, and its receipt says what became of it. Without a receipt the chat never took it, and it is tried again. An uncertain receipt never causes a resend.
- ! [CONV-017] Every ID the daemon hands out for something the agent named (items, requests, turns it started itself) carries a prefix unique to that process of the agent — agents reuse counters such as `1` after a restart, and a saved conversation must never have a new item replace an old one. IDs PurePoint makes itself are UUIDs.
- ! [CONV-018] A stop is held until the agent has taken the message, then sent; if the turn has not ended ten seconds after the person asked, the daemon stops the agent's process and ends the turn as interrupted — stopping before the agent has the message can be ignored or strand the session, and Stop must always work. The session reopens on the next message.
- ! [CONV-019] Every approval can be declined. When an ACP agent offers only ways to allow, the daemon adds a decline option and answers the agent with the protocol's `cancelled` outcome — a person is never left with only "yes".
- ! [CONV-020] The daemon checks an agent's program only with quick, passive commands (`--version`, `--help`, the agent's own sign-in status command), never by opening a session — a health check must not spend the person's plan or leave a session behind. Results are cached for five minutes. A command set by the project's own config is never run by a health check, only looked up on `PATH` (or reported from a probe an explicit spawn already made): a repository must not get a program run because someone opened a settings page.
- ! [CONV-021] Every frame to and from a chat agent is kept in `.pu/conversations/<agent>.frames.ndjson` (streamed text deltas left out, rotated at 8 MiB, deleted with the agent) — when a turn goes wrong on someone's machine there is a record of what the agent actually sent.
- ! [CONV-022] Replay fixtures hold both directions of a real session, and a replay fails if a driver sends a frame the recorded client did not, omits one, or sends it at a different point — a fixture that only feeds input proves nothing about what PurePoint sends.
- ! [CONV-015] Messages carry attachment parts (images) and file mentions, passed to each driver in its protocol's own form and reported per capability (option a) — Claude, Codex and OpenCode all accepted images live, which matches the terminal experience; the files reach the daemon through the existing `attach_file` upload, so no client sends file bytes in a message.
- ! [CONV-016] The Windows shell keeps polling `conversation_poll` (option b) — it already works and returns only the changes since the revision held; a Tauri-side subscription is not needed for the redesign.
- ! [CONV-024] A conversation holds one `SessionInfo`, replaced field by field by `session_info` events from the driver; every field is optional and a client hides what is absent — the three agents report different subsets (CHAT-1.1), and a control without data must not be shown or faked (CONV-005).
- ! [CONV-025] Capabilities add `set_model`, `set_mode`, `attachments`, `steer`, `compact` and `cost`, each true only for a driver whose agent was proven to support it (CHAT-1.1) — Claude: all six; Codex: all but `cost`; ACP: `set_model`, `set_mode`, `compact` (when the agent lists a `compact` command), `cost`, and `attachments` when the agent advertises `promptCapabilities.image`.
- ! [CONV-026] The daemon stamps `started_at_ms` and `ended_at_ms` on every item, from when it first saw the item and when the item reached a final status — only Codex sends item times and Claude only some, and "Thought · 12s" and "0:14" must mean the same thing for every agent.
- ! [CONV-027] An item produced inside a subagent carries `parent_item_id`, the ID of the `subagent` item that started it — clients nest it under that card; drivers without subagents never set it.
- ! [CONV-028] Ordinary messages enter the daemon FIFO. An explicit steer can target a new durable submission or an existing queued message. Codex may join the running turn after a matching `turn/steer` acknowledgement. When Claude has negotiated both queue controls, **Interrupt and send next** sends `priority: "now"` and gets its outcome from the old turn boundary and the new command lifecycle. Only the person interrupts so: an explicit steer from an agent or from a terminal PurePoint runs, here or on another computer, is an ordinary follow-up on Claude, and neither can send a message that waits already (`PERSON_ONLY`). When an answer can't reach the agent, its process is stopped and what waits is sent to the next one, which the notice says. Generic ACP and a known refusal or stale turn preserve the original IDs and FIFO slot. Claude can finish a running tool call before it takes the message. While its turn runs with the message queued, the daemon waits and doesn't stop the process. A missing acknowledgement makes delivery uncertain, excludes the input from replay, and for Claude ends the process, which the daemon's log says. A turn that Claude reports as aborted ends as interrupted, not failed. Ordinary follow-ups use only non-interrupting transports: Codex app-server `turn/steer` and Claude Code 2.1.332 or later stream-json `priority: "next"` with native lifecycle and cancellation capabilities. Claude can start the input in the current turn at a tool boundary or as a later native turn. Its UUID lifecycle and request markers identify the actual receiving turn, including when a batch shares a turn. Negotiated OpenCode and supported Pi ACP adapters can offer follow-ups to their native inbox. An `injected` receipt confirms native ownership and leaves `accepted_turn_id` absent. A matching `promptRequired/noRunningTurn` reply preserves the daemon's FIFO slot. Other Claude builds and generic or older ACP adapters use the next-turn queue. Plain sends still held when a turn ends go in together: the first starts a turn, and those directly behind it are offered to that turn, each with its own ID, sender and receipt. `--queue` messages, commands, compactions and triggers are not offered to a turn, nor are held sends offered to a turn one of them started, and order never changes. A turn that refuses one is offered no more. After a stop, input Claude had queued runs in its next turn. If the process had to be ended, a steer or follow-up that Claude queued and never began goes to the next process, also when Claude says that it dropped it on the way out. Any other input is uncertain and is not sent again, and so is that one if any of what the process wrote was lost or cut off. If the process ends by itself, all that waits is reported as not sent.
- ! [CONV-029] Model and mode changes are sent through the agent's own control. Claude and ACP show the confirmed value. Codex shows the selection immediately and sends it on the next `turn/start`. The snapshot returns to the confirmed values if Codex refuses the change and there is no newer selection.
- ! [CONV-030] Usage is the agent's own numbers: context used is the last model call's input (including cache reads and writes) plus output, against the agent's reported window; cost is the agent's cumulative figure and is absent for an agent that reports none — PurePoint never estimates tokens or prices.
- ! [CONV-031] `conversation_compact` runs the agent's own compaction (Claude `/compact`, Codex `thread/compact/start`, ACP the `compact` command) and its result is a `compaction` item — a divider in every client, from the agent's own boundary.
- ! [CONV-032] `conversation_retry` sends the last failed or interrupted turn's message, attachments and mentions again as a new turn — the failed turn stays in the transcript as it was.
- ! [CONV-033] The iPhone reaches conversations over its mesh device session (DAEMON-020), and the daemon checks each request against the device's grants: View only may read (`conversation_get`, `conversation_poll`, and `conversation_attachment_read`); Terminals only and Full may read and act (send, respond, interrupt, set model, set mode, steer, unqueue, compact, retry, and attachment upload) — the same split as for terminals.
- ! [CONV-034] Saved prompts from `list_templates` join the agent's commands in the composer's `/` menu, sent as message text — they are PurePoint's own and work with every agent.
- ! [CONV-054] Reasoning effort is the agent's own choice list for the current model, reported in session info and changed only through the agent's own control — never estimated or invented (CONV-005, CONV-030). ACP lists the effort options from the agent's `thought_level` config option and changes them with `session/set_config_option`; Codex stages the effort with the next `turn/start` like a model selection (CONV-029). The list and the current value always come from the agent's last report: when a model change removes the list, the current effort is cleared and the control hides.
- ! [CONV-023] One event stream (`crates/pu-core/tests/fixtures/conversation/shared-stream.json`, built from the recordings by the daemon's tests) is replayed by the Rust reducer, the Swift model and the TypeScript model, and each must reach the same final snapshot — three folds of one model cannot be allowed to drift.

## Open Questions

The decisions above are firm. These questions are narrowed to the options below and wait on the owner (the epic's checkpoints); they do not affect the chat redesign scope, which is SPECIFIED.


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
    model: opencode-go/glm-5.3-flash   # chat agents start on this model
    permission: ask        # ask | accept_edits | auto; chat agents start in this mode
```

`model` and `permission` are read by the chat launch (CHAT-2.5): Claude gets `--model` and `--permission-mode` (unless its launch args already set them), Codex gets `model`, `approvalPolicy`, and the independently configured `sandbox` on `thread/start` or `thread/resume`. Codex chat keeps the configured sandbox on each turn and narrows it to read-only in Plan mode. ACP gets `session/set_config_option` for the model and mode after `session/new`. A model named in the agent's `command` or launch args wins over `model`; launch args win over the command; a blank value is unset; a terminal agent gets no flag for it. Unset, the agent's own default applies. `model` starts new conversations: an existing one keeps the model its person chose.

A spawn that names no mode uses the agent’s configured mode, then defaults to chat when `AgentHealth.chat` is `supported`. Automatic selection uses a terminal when chat support is unconfirmed. Explicit chat requests are refused if chat is unavailable. For a supported agent, `--terminal` and `--chat` override its configured mode. `--plan` selects native planning mode for a chat driver and retains the terminal agent’s plan launch behavior.

Built-in agents: `claude` → claude driver; `codex` → codex driver (`codex app-server`); `opencode` → acp driver (`opencode acp`). An agent a user names `gemini` or `cursor` also defaults to the acp driver (`<command> --experimental-acp` and `<command> acp`); neither has been run. Claude keeps its configured launch args in chat mode, except two flags that Claude Code 2.1.335 ignores in `-p` stream-json mode, checked live. `--remote-control [name]` / `--rc` start no bridge there, so they are taken off the command line and passed as `OpenOptions.remote_control` (`RemoteControl {name}`). The driver then sends Claude's `remote_control {enabled, name}` request after `initialize`, and the chat shows "Remote Control is on: {session link}". The connect link is never shown or kept. A refusal or a later `bridge_state` failure shows as a warning, and a lost sign-in reads "sign in to Claude Code again (/login)". `--chrome` adds no browser tools there, so it is taken off with a warning notice ("Claude Code ignores --chrome in chat mode, …"), shown once per chat. `--no-chrome` already holds and stays. Codex and ACP servers take different flags and get none of them. Every chat process is also given PurePoint's own tools as the MCP server `purepoint` (`OpenOptions::mcp_servers`, `pu-engine/src/chat_tools.rs`): the `pu` beside the daemon, with the chat's agent ID and project. Claude and pi read it from a private file under the daemon's state folder, which is written for each process and deleted when the process ends; Codex and ACP agents get it over the connection. A chat never fails to open over its tools: a warning notice says why it has none. A Claude chat is launched with `CLAUDE_CODE_ARTIFACT=1` (`driver_env` in `Engine::chat_launch`, Claude only). Claude Code 2.1.337's artifact gate answers `sdk_default_off` in `-p` stream-json mode unless the variable is set, so `/design` offered only consent and revoke and no `mcp__claude-artifacts__*` tools loaded. With it set, the first turn's `system/init` lists the `claude-artifacts` server as `pending`, and the next turn's lists its 41 tools (checked live, `claude-capture-scripts/live_artifacts.py`). A value the person set themselves wins, `0` included: in their login environment the daemon leaves it as it is, and in Claude's `settings.json` `env` Claude applies it over the process environment (checked live). The variable is undocumented, and a later Claude Code may rename it or change its default. `CLAUDE_CODE_ENTRYPOINT` is not used, because `-p` forces `sdk-cli` anyway. `CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS` is not set, because Claude Code 2.1.337 ignores it in `-p` mode. In the binary it waives one safety-check class in bypass mode, `dangerousRemoval`, the only removal check marked `waivableInBypass`. That class covers "Dangerous rm operation on …" (a command-substitution target, the working directory or a parent, `*`), "Claude Code can't be sure it read this command the way the shell will" (`unparsed_line`), and an unchecked `sh -c` script that runs `rm`. Checks marked bypass-immune keep asking even with the waiver: `removalCheckedWhenRun`, `unfinishedCheck` ("The permission check for this command did not finish"), `outsideReadsBlocked`, `restrictedMode`, `connectorFileSend` and `claudeChatsRead`. The waiver also does nothing while any of these hold: deny or ask rules on the Bash or edit tools, `blockReadsOutsideWorkingDirectories`, PermissionRequest hooks, hooks or organisation approvals still loading, managed settings that cannot be read, or a child session. Live, with the variable set, a bypass chat through the daemon still asked for `rm -rf "$(dirname …)"`, and plain `claude -p --dangerously-skip-permissions` denied the same command with or without it. So the daemon opens a Claude chat launched in bypass permissions (`--dangerously-skip-permissions` or `--permission-mode bypassPermissions`, not with `--plan`) with the kit's `OpenOptions::allow_safety_checks`. While Claude's current mode is `bypassPermissions`, the driver allows a `can_use_tool` whose `decision_reason_type` is `safetyCheck` at once, with its input unchanged, and raises no card. A warning notice records it: "Allowed in Bypass Permissions: {reason}", then the command or tool detail on the next line. Every other ask still asks: questions, plans, other reason types (`subcommandResults`, `rule`, …), and a safety check in any other mode, including after the person or an approved plan leaves bypass. Checked live with `live_safety_allow.py`.

### IPC (protocol 17)

| Request | Reply |
|---|---|
| `spawn` (optional `mode: "chat"` or `mode: "terminal"`) | `spawn_result` |
| `conversation_get {agent_id, limit?, before_item_id?}` | `conversation {snapshot}` with items strictly older than the cursor, or the most recent items when the cursor is absent. The limit selects the newest items in that range. `snapshot.omitted_items` counts entries older than the returned page. An unknown cursor returns `NOT_FOUND`. |
| `conversation_subscribe {agent_id, limit?}` | `conversation_subscribed {snapshot}`, then `conversation_update {agent_id, revision, event}` per change. Sent again in full if the subscriber falls behind. Ends with `CONVERSATION_CLOSED` when the agent is killed. Any later request ends the stream. |
| `conversation_poll {agent_id, after_revision, limit?}` | `conversation_updates {agent_id, revision, events}`: the changes after that revision (none if nothing changed). `conversation {snapshot}` instead when the daemon no longer holds that far back (it keeps the last 2048 changes) or the revision is not one it issued. |
| `conversation_send {agent_id, text}` | `conversation_sent {agent_id, turn_id}` |
| `conversation_attachment_read {agent_id, item_id, attachment_index, offset}` | `conversation_attachment_data {data_base64, done}`. Reads bytes from the daemon's private copy of the indexed attachment. The index and byte offset are zero-based. Older images are copied on their first preview if the original upload or project file still passes validation. An unknown item or index, or an unavailable copy, returns `NOT_FOUND`. |
| `conversation_plan {agent_id, request_id}` | `conversation_plan {request, plan, texts?}`: the question that a request whose ID begins with `person:plan:` stands in for, every line of its plan as plain text, and in `texts` the longer text behind some of them (`{line, text}`, `line` from 1). The request in the snapshot has none of it, so an app that doesn't know plans can't show the question without its plan. Who may read the chat (`conversation_get`) may ask for it. `NOT_FOUND` once it is answered. See [questions only the person can answer](../reference/person-only-questions.md#a-whole-plan). |
| `conversation_signed {agent_id, request_id}` | `conversation_signed {question, keys, entry, machine}`: the question that a request whose ID begins with `person:signed:` stands in for. `question` is what the tool wrote, in base64url and byte for byte, and `keys` are the IDs of the phones' keys that can answer. Show `entry` and `machine` apart from it: PurePoint says them. Who may read the chat may ask for it. `NOT_FOUND` once it is over. See [a question that a phone signs](../reference/person-only-questions.md#7-a-question-that-a-phone-signs). |
| `conversation_sign {agent_id, request_id, allow, key, signature}` | `ok` once the signed yes is on its way to the tool. `key` is the phone's public key and not its ID. `INVALID_STATE` if the signature isn't right for this question and this answer, or its key can't answer it: the question stays open. `NOT_FOUND` once it is over. A no is a `conversation_respond` with `no`. |
| `conversation_interrupt {agent_id}` | `ok` |
| `conversation_respond {agent_id, request_id, decision}` | `ok` |
| `conversation_send {agent_id, text, attachments?, mentions?}` (17) | `conversation_sent {agent_id, turn_id}`; queued (`snapshot.queued`) when a turn is running. `attachments` are `[{path, mime}]` with `path` from `attach_file` (or a file in the project; missing files and paths outside those roots are refused with `INVALID_STATE`); refused with `NOT_SUPPORTED` when the driver does not report `attachments`. `mentions` are `[{path}]` normally relative to the agent's working directory. The agent decides whether to read the named file. |
| `conversation_set_model {agent_id, model}` | `ok` once the change is handed to the agent's control (Codex: held for the next turn); the snapshot's `current_model` changes on confirmation, or immediately for a staged Codex choice (CONV-029); `NOT_SUPPORTED` without `set_model`; `INVALID_STATE` for a model the agent did not list. |
| `conversation_set_mode {agent_id, mode}` | `ok` once the change is handed to the agent's control (Codex: held for the next turn); `current_mode` changes only when the agent confirms; `NOT_SUPPORTED` without `set_mode`; `INVALID_STATE` for a mode the agent did not list. |
| `conversation_set_effort {agent_id, effort}` | `ok` once the change is handed to the agent's control (Codex: held for the next turn); `current_effort` changes only when the agent confirms, or immediately for a staged Codex choice; `NOT_SUPPORTED` without `set_effort`; `INVALID_STATE` for an effort the agent did not list. |
| `conversation_set_setting {agent_id, setting_id, value}` | `ok` once the driver hands the change to the agent. `value` is a choice ID, or `"true"`/`"false"` for a toggle. `current` changes when the agent confirms. Returns `NOT_SUPPORTED` when the agent lists no `settings`, and `INVALID_STATE` for an unknown setting or a value it does not take. |
| `conversation_action {agent_id, action}` | `conversation_action_result {agent_id, result}` (see Actions below). Returns `NOT_SUPPORTED` when the action's capability is off (or the action is unknown to this daemon), `TIMEOUT` when no answer arrives within 30 s, and `ACTION_FAILED` with the agent's own message when the agent or route refuses. The daemon never holds the reply longer than the timeout. When the process stops first, the reply is `ACTION_FAILED` at once. |
| `conversation_submit {agent_id, request_id, text, attachments?, mentions?, follow_up?, follow_up_turn_id?}` | Creates or looks up one durable `conversation_receipt`. A client can request non-interrupting follow-up and bind the observed turn when available. |
| `conversation_submit_steered {agent_id, request_id, text, attachments?, mentions?, expected_turn_id?}` | Uses the same receipt and queue rules with explicit steering. |
| `conversation_delivery {agent_id, request_id?, turn_id?}` | Looks up the receipt by request ID or reserved turn ID. |
| `conversation_steer {agent_id, queued_id}` | Legacy `ok` response after handling the request. Requires `steer`. |
| `conversation_steer_tracked {agent_id, queued_id, expected_turn_id?}` | Returns the original submission’s `conversation_receipt`, or creates a receipt around its existing IDs for legacy queued input. |
| `conversation_unqueue {agent_id, queued_id}` | `ok`: the queued message is removed and never sent. `NOT_FOUND` when it is no longer queued (it already started). |
| `conversation_compact {agent_id}` | `conversation_sent {agent_id, turn_id}`: compaction runs as a turn of its own (queued behind a running turn). `NOT_SUPPORTED` without `compact`. |
| `conversation_retry {agent_id}` | `conversation_sent {agent_id, turn_id}`: the last failed or interrupted turn's message again (CONV-032). `INVALID_STATE` when the last turn completed or there is none. |
| `agent_health {project_root}` | `agent_health_report {agents}`: per configured agent, `installed`, `version`, `signed_in` (absent when the agent has no quick way to tell), `chat` (`supported`, `unsupported`, `unknown`, `none`) and `tested_version` when the installed program is older than the one chats were tested with. |

Phone queue projection uses `queue_preview: true` on `conversation_get` and `conversation_poll`. It returns the oldest 64 rows at most, with no more than 512 UTF-8 text bytes per row before the truncation ellipsis and a 256 KiB serialized queue array budget. The snapshot's additive `queued_total` reports the full count, including rows outside the preview. Rows retain their daemon IDs and state. A projected poll that crosses a queue mutation returns a fresh projected snapshot, including newly exposed rows. Other polls can continue to return incremental changes. Previewing leaves the submitted payload and its durable receipt in the daemon.

The queue projection is authoritative for queue rows and actions. A tracked input can have a `queued` delivery receipt while the daemon saves it before dispatch, even when it can begin the next turn immediately. Its receipt advances to `starting` at the dispatch boundary. The first input can wait for the adapter handshake without appearing in the queue projection.

Conversation revisions are ordered integers within JavaScript's exact range. The daemon reserves a new range before startup, so polling a revision from an earlier daemon returns a full snapshot.

Events (CLI parity): `activity {activity?}` sets `session.activity`, or clears it when `activity` is absent. Every `turn_ended` also clears it.

`items_removed {item_ids}` takes items back out after a rewind or undo. It removes:

- the named items;
- every item nested under them, following the `parent_item_id` chain;
- requests whose `item_id` was removed.

Unknown IDs are ignored. A redo restores items by sending them again as `item` events. Clients count the removed top-level `user_message` and `assistant_message` items when they need to say how many messages were undone (one exchange reads "Undid 2 messages").

Events: `thread`, `turn_started`, `turn_acknowledged`, `turn_ended {status, error?, failure?, retry_at_ms?}`, `capabilities`, `item`, `text_delta`, `request`, and (17) `session_info {info}` (each field present replaces that field; an absent field leaves it as it was) and `queue {queued}` (the whole queue).

`decision` is `{option_id?, answers?, text?}`: an approval names one of the request's option IDs; a question maps each question ID to the chosen labels or typed text. Status reports and manifest entries carry `mode: "chat"`.

Errors (CLI parity): `TIMEOUT` (an action got no answer in time) and `ACTION_FAILED` (the agent or the route serving the action refused it, with its message).

Errors: `NOT_SUPPORTED` (the driver does not report the capability the request needs; protocol 17), `NOT_A_CHAT` (conversation request on a terminal agent), `NOT_A_TERMINAL` (terminal request on a chat agent), `NOT_FOUND` (no such pending request), `INVALID_STATE` (no turn to interrupt), `SPAWN_FAILED` (the agent's program could not start).

### Model additions (protocol 17)

`Snapshot` gains `session_info: SessionInfo` and `queued: [QueuedMessage]`. Field names are the wire names (snake_case); every `?` field is omitted when absent.

```text
SessionInfo {
  title?: string
  commands?: [Command { name, description?, argument_hint?, kind: "command" | "skill" | "agent" }]
  models?: [Choice { id, label, description? }]      current_model?: string
  modes?: [Choice { id, label, description? }]       current_mode?: string
  efforts?: [Choice { id, label, description? }]     current_effort?: string
  usage?: Usage { input, output, cache_read, cache_write, context_used?, context_window?, cost_usd? }
  rate_limit?: RateLimit { status: "allowed" | "warning" | "rejected", used_percent?, resets_at_ms? }
  mcp_servers?: [McpServer { name, status: "connected" | "pending" | "needs_auth" | "failed" | "disabled" }]
  account?: Account { label, plan? }                  // never an email
}
Capabilities += { set_model, set_mode, set_effort, attachments, steer, native_follow_up, compact, cost }   // bool, default false
Item += { started_at_ms?, ended_at_ms?, parent_item_id? }
ItemBody += web_search { query, results? }
          | compaction { pre_tokens?, post_tokens? }
          | subagent { title, agent?, duration_ms? }
FileChange (each change) += hunks?: [Hunk { old_start, old_lines, new_start, new_lines, lines: [string] }]   // "+…", "-…", " …"
QueuedMessage { id, text, attachments?: [Attachment { path, name, mime }], mentions?: [{ path }], queued_at_ms }
UserMessage += attachments?, mentions?
```

### Model additions (CLI parity)

All of these are additive and optional, and each action family is gated by a capability. There is no protocol bump: an older client decodes them as absent or `unknown`. The Rust source is byo-agent-kit's `src/conversation/{mod.rs,action.rs}` (the `cli-parity` branch), which pu-core re-exports.

```text
SessionInfo += {
  rate_limits?: [RateLimitWindow { id, label, status: ok|warning|limited, utilization? (0..1),
                                   resets_at_ms?, window_minutes? }]
      // ids: five_hour, weekly, opus_weekly, primary, secondary, or the agent's own.
      // A window without the agent's status is warning at utilization >= 0.8, limited at >= 1.
      // An update with rate_limits and no rate_limit mirrors the most constrained window
      // (worst status, then highest use, then soonest reset) into rate_limit for old clients.
  activity?: Activity { kind: retrying|compacting|overloaded|rate_limited|error|other, message,
                        attempt?, max_attempts?, next_retry_at_ms?, since_ms }
      // set and cleared by `activity` events; cleared at every turn end. A provider error
      // is also a notice item (level error), so it stays in the transcript.
  settings?: [SessionSetting { id, label, description?, kind: choice|toggle,
                               choices?: [{ id, label, description? }], current?,
                               applies: next_turn|immediately }]
      // ids: output_style, fast_mode, sandbox, service_tier, reasoning_summary, ...
  mode_cycle?: [mode id]          // what Shift+Tab steps through, in order; empty = nothing special
  rewind_options?: [RewindOption { id, label, description, restores_files, rewinds_conversation }]
  background_tasks?: [BackgroundTask { id, kind: shell|agent|other, description,
                                       status: running|completed|failed|stopped,
                                       started_at_ms?, command? }]
}
// EFF-D: when an update replaces efforts and current_effort is not among them, current_effort
// is cleared (daemon, macOS/iOS and Windows reducers alike).
Capabilities += { list_sessions, fork, rewind, redo, background_tasks, context_breakdown,
                  mcp_actions, review_targets, implement_plan, share, rename, stats,
                  saved_permissions }   // left out of the JSON when false
ItemBody += hook { event, name, output, exit_code?, outcome?: success|error|cancelled|other }
          | permission_denied { tool, reason?, input_summary? }
          | turn_diff { changes: [FileChange] }       // id "turn-diff:{turn_id}", replaced as it updates
          | generated_image { path?, prompt?, revised_prompt? }   // bytes: conversation_attachment_read index 0
          | plan_proposal { text }                    // approve with implement_plan {item_id}
          | question { title, server?, page?: bool, outcome: answered|declined|cancelled, summary? }
                                                      // id "question:{request id}": how a question ended
subagent += progress?: { tokens?, tool_uses?, last_tool?, summary? }, duration_ms?
reasoning += summary?: bool        // the agent's summary, not the raw reasoning
user_message += rewind?: [rewind option id]   // the options that can rewind to this message
user_message += review?: ReviewTarget   // the review this message asked for (Codex /review); its turn is that review
FileChange += diagnostics?: [Diagnostic { severity: error|warning|info|hint, message, line?, column?, source? }]
WebResult += snippet?
RuntimeRequest += server? (the MCP server asking, for an elicitation), url? (a URL elicitation to open)
Usage: total (session) and last (call) already existed; TokenCounts.reasoning_tokens already existed (OC-E).
```

A `generated_image` the agent sent inline (`data_base64`, Codex when it saved no file) is decoded and checked as a PNG or GIF. It is kept as the item's private copy, and the base64 is stripped as the frame arrives, so no snapshot, event or saved conversation carries it. One that cannot be kept is shown without its image. Otherwise a generated image's bytes are read through `conversation_attachment_read` at index 0 and copied privately on first read, so they outlive the agent's file. Only these locations are allowed:

- For Codex, the file must resolve, after links, to a regular `.png` or `.gif` whose bytes match its extension.
- It must sit under `$CODEX_HOME/generated_images/` (default `~/.codex`, with `CODEX_HOME` read from the agent's environment), or under `<cwd>/generated_images/`, where Codex saves when it has no home.
- No other agent names a directory, so their images are not read from disk. A driver without a saved path keeps the image inline.

#### Actions

`ConversationAction` is tagged by `type`. `ActionResult` is tagged by `type`, and an unknown result decodes as `unknown`.

| Action | Capability | Result |
|---|---|---|
| `list_sessions` | `list_sessions` | `sessions {sessions: [NativeSession {id, cwd, label, updated_at_ms?, created_at_ms?}]}`: this worktree's sessions, the same list `/resume` offers. The times are Unix milliseconds, present when the agent reports them (ACP `updatedAt`; Codex thread times; Claude Code's transcript modification time and first message) |
| `open_session {session_id}` | `list_sessions` | `spawned {agent_id}`: a new chat agent of the same type, in the same worktree, that resumes that native session |
| `fork {at_item_id?}` | `fork` | `spawned {agent_id}`: a new chat agent on a copy of this session |
| `rewind {item_id, option_id}` | `rewind` | `ok` |
| `redo` | `redo` | `ok` |
| `stop_task {task_id}` | `background_tasks` | `ok` |
| `context_breakdown` | `context_breakdown` | `context_breakdown {categories: [{name, tokens, color_hint?}], total, window?}` |
| `mcp_reconnect {server}` | `mcp_actions` | `ok` |
| `mcp_authenticate {server}` | `mcp_actions` | `ok` or `auth_url {url}` |
| `review {target: uncommitted \| base_branch {branch} \| commit {sha, title?} \| custom {instructions}}` | `review_targets` | `ok` (the review runs as a turn) |
| `implement_plan {item_id}` | `implement_plan` | `ok` |
| `share` / `unshare` | `share` | `share_url {url}` / `ok` |
| `rename {title}` | `rename` | `ok` (the new title arrives as `session_info.title`) |
| `stats` | `stats` | `stats {stats: {period?, sessions?, messages?, days?, tokens?, cost?, models: [{model, messages?, tokens?, cost?}], tools: [{name, calls, failures?}]}}` |
| `saved_permissions` | `saved_permissions` | `saved_permissions {rules: [{id, permission, pattern, action: allow\|deny\|ask\|other}]}` |
| `revoke_permission {id}` | `saved_permissions` | `ok` |

`conversation_review_sources {agent_id}` (protocol 20) answers `conversation_review_sources {agent_id, sources}` with what a review of the agent's folder can target, read from its git by the daemon, for clients that have no git of their own (the phone, Windows on a remote machine). `sources` is `{uncommitted: {files, added, removed}, base_branch?, branches, commits}`:

- `uncommitted`: changed files against `HEAD`, untracked ones included, and the lines added and removed in tracked files.
- `base_branch`: the branch the worktree was made from, when recorded and still present.
- `branches`: local branches (the checked-out one left out), then remote ones such as `origin/main`, each newest first; at most 100.
- `commits`: `[{sha, title, author, at_ms}]`, this branch's commits since `base_branch`, newest first, or the latest ones without a base; at most 50.

Each list feeds one `ReviewTarget`: `uncommitted`, `base_branch {branch}`, `commit {sha, title}`; `custom` needs nothing. The iPhone needs act access for it.

The daemon routes each action in this order:

1. `open_session` is the engine's own job. It needs no driver.
2. An `ActionRoute` registered for the agent type (`Engine::register_action_route`) serves actions the driver cannot reach, such as the OpenCode server API or Claude's on-disk session list. A route's `capabilities()` are unioned into every chat of that type. `ChatSession::extend_capabilities` adds ones that become known later. A route reaches the agent's own IDs through `context.session.native_item_id(item_id)` (`Driver::native_id`).

   - Its meaning is per agent. For example, OpenCode anchors a live user item on the first assistant message of its turn.
   - A route that changes the transcript, such as an OpenCode undo, applies `items_removed` and `item` events through the host.
3. `list_sessions` with no route uses the `/resume` listing. Claude's sessions are read from disk, and the host reports the capability. The others go through `Driver::list_sessions`, which ACP reports when the agent lists sessions and Codex always reports. A listing-only process is started when none runs.
4. Otherwise the driver gets `Driver::action(token, action)`. It answers with `Effect::ActionResult {token, result}`, either at once or from `handle` when the agent's reply frame arrives.

Every path is bounded by the 30-second timeout. A result of `ActionReply::Spawn(SessionOrigin)` makes the engine spawn a sibling chat agent, and the reply carries its ID. The origin is `open {session_id}` or `fork {session_id, native_at?}`. It is saved beside the conversation (`<agent>.origin.json`), so a restart reopens the session the same way. A fork's driver receives `OpenOptions.fork` with `resume` set to the source session until the fork has history of its own. An open-session chat always resumes its session.

### What each driver supplies

From the live captures (`docs/research/chat-parity-findings.md`). "—" means the field stays absent and its control is hidden.

| Field / control | Claude | Codex | ACP (OpenCode) |
|---|---|---|---|
| `title` | `system/session_title_changed` (also before the `initialize` reply); `generate_session_title {persist: true}` after a first turn with none; rename: `rename_session {title, source: "host"}` | `thread/name/updated` when sent | `session_info_update.title` when sent; OpenCode sends none, so its title is looked up with `session/list` after each turn, as the next message goes out and on reopening, until it is not the `New session - <time>` placeholder (lookups use their own `title-N` ids) |
| `commands` | `initialize.commands` (name, description, `argumentHint`); kind `skill` for names in `system/init.skills`, `agent` for `initialize.agents` | `skills/list` as kind `skill`, plus `compact` and `review` as commands | `available_commands_update`, all as commands: OpenCode 2.1.3 sends no skills over ACP (`opencode-skills`) |
| `models`, `current_model` | `initialize.models` (`value`, `displayName`, `description`); `system/init.model` | `model/list` (`id`, `displayName`, `description`, hidden ones left out); `thread/start` result | `configOptions` entry `model` |
| `modes`, `current_mode` | the `mode_cycle` modes, titled as Claude Code 2.1.335's own mode table: Manual (`default`), Accept edits, Plan, Bypass Permissions (`bypassPermissions`, only when launched with it) and Auto (`auto`, Claude's classifier mode, which still asks). Bypass Permissions and Auto are different modes. The current mode comes from `system/init.permissionMode`, `initialize.current_permission_mode`, a confirmed `set_permission_mode`, and `system/status.permissionMode`, which Claude sends for every change: an approved plan, Remote Control, or ours | PurePoint's Ask / Accept edits / Auto mapped to `approvalPolicy` | `configOptions` entry `mode` |
| `usage` | per call from `message_start`/`message_delta` usage; `context_window` from `result.modelUsage.<model>.contextWindow`; `cost_usd` from `result.total_cost_usd` | `thread/tokenUsage/updated`: `last` for `context_used`, `total` for the counters, `modelContextWindow`; no cost | `usage_update {used, size, cost}`; `PromptResponse.usage` for `last`, summed into `total` since the chat opened the session |
| `rate_limit` | `rate_limit_event.rate_limit_info {status, utilization, resetsAt}` | `account/rateLimits/read` and `/updated`: `primary {usedPercent, resetsAt}`, `rateLimitReachedType` | — |
| `mcp_servers` | `system/init.mcp_servers`, refreshed by `mcp_status` | `mcpServerStatus/list` and `mcpServer/startupStatus/updated` | — |
| `account` | `initialize.account.subscriptionType` | `account/read.account.planType` | — |
| set model | `control_request set_model` | `model` on the next `turn/start` | `session/set_config_option {configId: model}` |
| set mode | `control_request set_permission_mode` | `approvalPolicy` + `sandboxPolicy` on the next `turn/start` | `session/set_config_option {configId: mode}` |
| efforts, current_effort | `initialize.models[].supportedEffortLevels` for the current model, plus `default`; current from `get_settings.applied.effort`, read again after `initialize`, every change and every confirmed `set_model` (Claude lowers the level itself, for example xhigh to high on Opus 4.6) | `model/list.supportedReasoningEfforts`; per-turn `effort` on `turn/start` | `configOptions` entry `thought_level` |
| set effort | `apply_flag_settings {effortLevel}` (`null` for `default`), shown once read back | staged `effort` on the next `turn/start` | `session/set_config_option {configId: effort}` |
| attachments | `image` content blocks (base64 of the uploaded file) | `localImage {path}` input items | `image` prompt parts, when `promptCapabilities.image` |
| mentions | `@path` in the message text | `mention {name, path}` input items | `resource_link {uri, name}` prompt parts |
| steer | the queued message with `priority: "now"` | `turn/steer {expectedTurnId}` | — |
| native follow-up | Verified stream-json version: `priority: "next"` and UUID lifecycle | `turn/steer {expectedTurnId}` | OpenCode and known Pi ACP adapters with `_meta.steering.supported`: `_session/steering`; other ACP: next-turn queue |
| unqueue | Drop held input or cancel a native queued UUID | Drop held input | Drop held input |
| compact | `/compact` as the message | `thread/compact/start` | the `compact` command as the message |
| `compaction` item | `system/compact_boundary` | `contextCompaction` item | `compaction_update` and `compaction_summary_chunk` (2.1.3, with `session.compaction` declared); `session_info_update._meta["opencode/compaction"]` (1.19.6) |
| `subagent` item + `parent_item_id` | `system/task_started` / `task_notification` keyed by `tool_use_id`; child frames by `parent_tool_use_id` | `subAgentActivity` and the child thread's items (`agentThreadId`) | OpenCode: the `subagent` tool call; child-session frames (`opencode/session/child_update`, or `_meta["opencode/child-session"]` without the opt-in) nest under it, linked by title |
| `hunks` | Edit `tool_use_result.structuredPatch` | parsed from `fileChange.changes[].diff` | — (old/new text only) |
| `FileChange.diagnostics` (OC-C) | — | — | OpenCode 1.19.6: `rawOutput.metadata.diagnostics[<path>]` (LSP, made 1-based). 2.1.3 has no LSP client and sends none |
| item times | daemon-stamped | `startedAtMs`/`completedAtMs`, else daemon-stamped | daemon-stamped |
| `rate_limits` (VIS-A/B) | `rate_limit_event.rate_limit_info`: `unifiedWindows` and `rateLimitType` (`five_hour`, `seven_day`, `seven_day_opus`, `seven_day_sonnet`, …), merged by id | `account/rateLimits/updated` (and `/read`): `primary` (5 h) and `secondary` (weekly) windows, merged; each warns from 80% use | — |
| `activity` (VIS-C/D/E) | `system/api_retry` (overloaded on 529, rate limited on 429, else retrying; attempt, maximum and next retry time); `system/status compacting` until `status: null`. A `<synthetic>` API-error message is an error notice | `error {willRetry: true}` ("Reconnecting... n/m") is retrying until output resumes; a `contextCompaction` item is compacting while it runs | OpenCode: `retrying` from `session_info_update._meta["opencode/retry"]` (cleared by `null`), `compacting` from `compaction_update`. Provider errors end the turn with the provider's message; `provider.auth` → `auth`, `provider.quota`/`free-limit`/`rate-limit` → `usage_limit` |
| `settings` | `output_style` from `initialize.available_output_styles`; `fast_mode` on models with `supportsFastMode`, described by `fast_mode_disabled_reason`; both via `apply_flag_settings` and read back | `sandbox` (read-only / workspace-write / danger-full-access → `sandboxPolicy`), `service_tier` (`default` plus only the model's `model/list` `serviceTiers` → `serviceTier`), `reasoning_summary` (`auto`/`concise`/`detailed`/`none` → `summary`), all staged for the next `turn/start`; read back from `thread/settings/updated` | pending driver |
| `mode_cycle` (KEY-A) | `default`, `acceptEdits`, `plan`, then `bypassPermissions` only when launched with it, then `auto` when the model `supportsAutoMode` or Claude reports it (2.1.335's own cycle) | the working mode and `plan` (Codex's Shift+Tab); Plan cannot be entered or left while a turn runs | OpenCode: the `mode` option's values in listed order (the TUI's `agent.cycle`) |
| approval reason (`RuntimeRequest.reason`, `reason?: string`) | `can_use_tool.decision_reason` (escape codes stripped). The title stays the plain title ("Run a command"). A safety check (`classifier_approvable` set, or `decision_reason_type: safetyCheck`) asks even in bypass permissions, so its reason reads "Claude's safety check asks even in Bypass Permissions: {reason}" (outside bypass: "Claude's safety check: {reason}"). The same text is a warning notice just before the card, kept as the record once the card is gone | the approval's `reason` (command execution, file change, permissions, and the legacy exec and patch approvals, 0.173 schema), no longer used as the card's detail | none: `session/request_permission` carries no reason |
| remote control | `OpenOptions.remote_control` → `control_request remote_control {enabled: true, name?}` after `initialize`; `session_url` in an info notice; refusals (`error_code`) and `system/bridge_state` `failed` as warnings | — | — |
| `rewind_options`, `rewind`, `redo` | `files` (`rewind_files`: only what Claude's edit tools changed; shell changes stay), `conversation` (`rewind_conversation`; files unchanged), `files_and_conversation`; offered per message once its turn ends; checkpoints on at launch through `--settings` env; no `redo` | `conversation` (`thread/revert {beforeTurnId}`, then `items_removed`; files unchanged), offered on sent and resumed messages | pending server route: `undo` (`session.revert`) with `redo` (`unrevert`) |
| `list_sessions` | host: on-disk sessions | `thread/list` | `session/list` when offered |
| `fork` | relaunch with `--resume <id> --fork-session`, cut with `--resume-session-at <assistant uuid>` | the action answers `spawn(fork)`; the new chat opens `thread/fork` (with `lastTurnId` + `excludeTurns` when cut: from a person's message, the turn before it; a message steered into a running turn forks before that whole turn, as Codex cuts only between turns; the first message is refused) | when `sessionCapabilities.fork` and `loadSession`: the action answers `spawn(fork)`; the new chat's driver sends `session/fork`, then `session/load` of the copy for its history. Whole sessions only (`native_at` is refused) |
| `background_tasks`, `stop_task` (CL-A) | `system/background_tasks_changed` (the whole set) with `task_started` for the command and start; `stop_task` only for a listed task (Claude answers success for any ID) | — | — |
| `context_breakdown` (CL-B) | `get_context_usage` categories, `totalTokens`, `maxTokens` | — | — |
| `subagent.progress` (CL-C, OC-D) | `system/task_progress` usage, last tool and description | — | OpenCode: tool uses and the last tool from the child session |
| `hook` (CL-D), `permission_denied` (CL-E) | `hook_started`/`hook_response` with `--include-hook-events`, shown when a hook said something or failed; `system/permission_denied` and `result.permission_denials`, each tool call once | — | — |
| `mcp_actions` (CL-H/I, OC-K) | `mcp_reconnect`, `mcp_authenticate` (its `authUrl`), then `mcp_status` | — | pending server route |
| MCP elicitation question (CL-J, VIS-G) | `control_request elicitation`: a form question with `server`, or a URL with Done / Decline / Cancel; answered `{action, content}`; a form the card cannot show is declined with a notice | `mcpServer/elicitation/request`: a form question with its server; an MCP tool approval (`_meta.codex_approval_kind: "mcp_tool_call"`) is an approval request | OpenCode's `question` tool arrives as an `elicitation/create` form, asked only when the client declares `elicitation.form`: choices, an answer of one's own (the `<id>_custom` field) and skip (left out of the answer) |
| `turn_diff` (CX-B), `generated_image` (CX-H), `plan_proposal` + `implement_plan` (CX-C), `review_targets` (CX-D), `web_search.results[].snippet` (CX-G) | — | `turn/diff/updated` → one `turn_diff` item per turn; `imageGeneration` → `generated_image` (`savedPath`, else inline `result`); `plan` item → `plan_proposal`, approved by `implement_plan` ("Implement the plan." in the working mode); `review/start` with uncommitted, base-branch, commit or custom targets; `webSearch.results` | — |
| `diagnostics` (OC-C), `share`, `rename`, `stats`, `saved_permissions` (OC-H..L) | — | — | pending driver / server route |

### OpenCode server sidecar (OC-F)

Some OpenCode features have no ACP method: undo/redo, rename, stats, MCP sign-in and saved permissions. PurePoint reaches them through `opencode serve`, run beside `opencode acp` on the same sessions (`docs/research/cli-parity-audits/opencode-server-captures.md`). The route is `pu_engine::opencode_route`, registered for agent type `opencode`. The process manager is `pu_engine::opencode_sidecar`, and the pure request and response layer is `pu_core::opencode_server`.

- **One sidecar per worktree.** It starts as `opencode serve --stdio --port 0` with the chat's own program and environment. It binds to loopback, and a fresh per-process password is passed in `OPENCODE_PASSWORD` that is never logged. Both processes share OpenCode's SQLite store. The sidecar is started on first use and restarted if it dies. It stops when the last chat in the worktree closes and on daemon shutdown. ACP remains the turn transport. An OpenCode agent in a terminal has a server to itself instead, which does run its turns ([configuration](configuration.md)).
- **Canonical directory.** The sidecar runs in the canonical worktree path. A symlinked path such as `/tmp` records no file snapshots, and undo then restores no files.
- **Re-read after every change.** Server events do not cross processes. After every ACP turn end, every sidecar action and every sidecar event-stream (re)connection, the daemon reads `session.get` and the MCP list into session info: title, whole-session token totals and USD cost, and MCP server status. The context fields from ACP's `usage_update` are kept.
- **ACP runs a server too.** `opencode acp` 2.1.3 starts its own child `opencode serve --stdio --port 0`, whose password PurePoint does not hold. A worktree with an OpenCode chat therefore shows two `serve` processes: the ACP's and the sidecar. Both stop with the chat.
- **Health.** `agent_health`, and so `pu doctor`, adds a `companions` row per OpenCode chat. Each row shows the sidecar's state and pid, its port and whether that port is on loopback, when the chat's session info was last re-read, and the last error. The error comes from the re-read, else from the start.
- **One action at a time.** Each chat runs one sidecar action at a time. Undo and redo re-check, just before they change OpenCode, that no ACP turn has started meanwhile. The engine waits as long as the route says an action can take (`ActionRoute::timeout`: 2 min 30 s, stats 4 min), not the 30 s default. A sidecar not up within 20 s keeps starting in the background, and the action answers `INVALID_STATE` "still starting" instead of timing out.
- **Re-reads never resurrect.** The undo offer on prompts is built from the transcript under the chat's lock when it is applied, so a slow re-read cannot bring back a prompt an undo removed. Only events for the chat's own OpenCode session, or for the whole location, trigger a re-read. The saved undo stash records the last turn before the undo, and a later turn voids it, even when the follower missed that turn's start.
- **Cold start.** A booting location answers 503 `ServiceUnavailableError` for up to about 60 s; calls retry within their timeout.

| Action | Server call | Notes |
|---|---|---|
| `rewind {item_id, option_id: "undo"}` | `POST /api/session/{id}/revert/stage {messageID, files: true}` | Every prompt offers one option, **Undo from here**. It removes that message and everything after it, and puts back files OpenCode's own edits changed. Changes made outside OpenCode are left alone. The prompt is matched to OpenCode's message by text and occurrence, because ACP carries no OpenCode message IDs. A notice lists the restored files. The undone items leave the transcript (`items_removed`). |
| `redo` | `POST …/revert/stage` on the next prompt, or `DELETE …/revert` after the last | Moves the boundary forward one prompt and puts that exchange back in the transcript (`item` events). The next message makes the undo permanent, as in OpenCode's own UI. |
| `rename {title}` | `PATCH /api/session/{id} {title}` | Fills the session title (VIS-F). |
| `stats` | `GET /api/experimental/session/stats?tools=detail&project=…` | Scoped to the session's project. An unscoped query takes about 60 s. |
| `mcp_authenticate {server}` | `POST /api/integration/{id}/connect/oauth {methodID}` | Answers `auth_url`. The sign-in is followed in the background. On completion the server reconnects. Every outcome is reported as a notice. Auto mode completes through the sidecar's loopback callback, so the browser must be on the daemon host. |
| `mcp_reconnect {server}` | `POST /api/experimental/mcp/{server}/connect` | |
| `saved_permissions` | `GET /api/permission/saved?projectID=…` | OpenCode saves only "always allow" rules. |
| `revoke_permission {id}` | `DELETE /api/permission/saved/{id}` | |

The undone items are kept for redo in the chat's saved conversation (host state `opencode.undone`, tied to the OpenCode session), written together with the `items_removed` change. A redo after a daemon restart or a reopened chat therefore still restores them. The next turn drops them. Reopening the chat loads the OpenCode session without importing its replay, so undone messages OpenCode still holds do not return.

Undo and redo are refused with `INVALID_STATE` while an ACP turn runs. The server cannot see that turn, and a revert sent mid-turn blocks until the turn ends. Share is not offered: OpenCode 2.1.3 removed session sharing (OC-H).

### Managed workspace context

PurePoint supplies the note through the adapter's instruction channel when available. The note is inspectable at `.pu/agent-context/<agent-id>.md` on the daemon host. Opening a session for this purpose never submits a prompt. The note does not create a human turn.

| Backend | Automatic exposure |
|---|---|
| Claude chat and direct Claude terminal | Native [`--append-system-prompt-file`](https://code.claude.com/docs/en/cli-reference). On supported versions (2.1.257+) whose version PurePoint can identify, resumed processes rebuild the system prompt unless launch arguments already select snapshot behavior. Older or unprobed versions may retain their recorded prompt until compaction. An explicit append-prompt option keeps that option and uses the note as a fallback. |
| Codex chat | [`developerInstructions`](https://github.com/openai/codex/blob/main/sdk/python/docs/api-reference.md) on `thread/start` and `thread/resume`. |
| Direct Codex terminal | Process-local [`-c developer_instructions=…`](https://learn.chatgpt.com/docs/config-file/config-reference). An explicit launch override for that key takes precedence. |
| OpenCode ACP 2.x starting at 2.1.3 | [Assistant-only context](https://opencode.ai/docs/cli/acp#prompt-content) on the first eligible user turn per process, after the handshake identifies OpenCode and advertises embedded context. A caller can use the note again if model context is lost. |
| Generic ACP, older OpenCode ACP, OpenCode terminal, custom terminal commands and wrappers | File fallback via `PU_AGENT_CONTEXT`. Generic ACP's embedded-context capability alone provides no guarantee that the provider keeps the note out of the user's message. |

### CLI

| Command | Does |
|---|---|
| `pu spawn --chat` / `--terminal` | Choose the mode for one spawn |
| `pu read <agent> --follow` | Print the conversation, then each item as it finishes |
| `pu chat <agent>` | The conversation and anything it is waiting on |
| `pu wait <agent> [--timeout s]` | Block until the turn ends or the agent needs a person. Exit: 0 finished, 1 failed, 2 stopped, 3 waiting on you, 124 timed out. A terminal started with `--command` ends the wait with the command's own exit code |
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
- REQ-CONV-007: Given a daemon restart, should restore previously running chat processes and resume held messages in staggered starts. Restore should reuse the native session where possible and deliver held messages in order. An interrupted turn is available for explicit retry. A project-configured launch must match the launch the person approved.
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

Chat redesign (protocol 17):

- REQ-CONV-022: Given an agent that reports its commands, skills, models, modes, usage, limits, MCP servers or account, should hold each in the snapshot's session info as the agent last reported it, and should leave a field absent until the agent reports it or CONV-029 stages a Codex selection.
- REQ-CONV-023: Given a driver, should report `set_model`, `set_mode`, `attachments`, `steer`, `compact` and `cost` true only where its agent supports them, as in "What each driver supplies".
- REQ-CONV-024: Given a request whose capability the driver does not report, should refuse it with `NOT_SUPPORTED` and send nothing to the agent.
- REQ-CONV-025: Given a model or mode change, should send it through the agent's own control and show the confirmed value. Codex stages the setting for the next turn and shows the selection immediately. Choices made before the first turn carry over when the process is stopped or restored.
- REQ-CONV-026: Given a model or mode the agent did not list, should refuse it with `INVALID_STATE`.
- REQ-CONV-027: Given a message with attachments, should pass each to the agent in its protocol's form (Claude image block, Codex `localImage`, ACP image part) and keep them on the user message item.
- REQ-CONV-028: Given a message with file mentions, should pass each to the agent in its protocol's form (Claude `@path` text, Codex `mention` item, ACP `resource_link`).
- REQ-CONV-029: Given a message waiting behind earlier work, should add it to `queued` and send it in order. Given a message that can begin the next turn immediately, should start dispatch without adding it to `queued`, including while the adapter handshake is pending.
- REQ-CONV-030: Given an unqueue for a queued message, should remove it and never send it; given one for a message that already started, should refuse it with `NOT_FOUND`.
- REQ-CONV-031: Given an eligible Codex follow-up or an explicit Codex steer, should send `turn/steer` for the expected native turn. When Codex acknowledges that ID, show the user item in the receiving turn and retain the reserved ID in its delivery receipt.
- REQ-CONV-032: Given explicit steering by the person on a negotiated Claude conversation, should send the text with `priority: "now"` and confirm the fresh turn with the matching command lifecycle. Report an interruption when the previous turn ends interrupted. Given an agent's, should send it as an ordinary follow-up.
- REQ-CONV-033: Given a follow-up or steer without an eligible running turn, or a definite native refusal, should use FIFO and report **Queued for next turn** when the message must wait behind earlier work. Given a native dispatch without a known outcome, should keep an uncertain receipt and never replay that submission. Given input that Claude queued and never began, by all its process wrote before it was gone, should hold it again in its place. Given held input after a restart, should retain its IDs and deliver it on a new turn in FIFO order.
- REQ-CONV-034: Given an item, should stamp `started_at_ms` when the daemon first sees it and `ended_at_ms` when it reaches a final status, using the agent's own times when it sends them.
- REQ-CONV-035: Given frames from a subagent, should show a `subagent` item for it and give every item it produces that item's ID as `parent_item_id`.
- REQ-CONV-036: Given the agent's compaction boundary, or a `conversation_compact`, should add a `compaction` item with the token counts the agent reports.
- REQ-CONV-037: Given a file edit the agent reports with hunks or a unified diff, should hold the hunks with their line numbers on the file change; given only old and new text, should hold the change with no hunks.
- REQ-CONV-038: Given usage from the agent, should report context used as the last call's input (with cache reads and writes) plus output, against the agent's window, and cost only when the agent reports one.
- REQ-CONV-039: Given a usage limit report with a reset time, should hold its status and reset time in session info; given a turn refused for it, should fail the turn as `usage_limit` (REQ-CONV-017).
- REQ-CONV-040: Given a retry, should send the last failed or interrupted turn's message, attachments and mentions as a new turn, and leave the failed turn as it was.
- REQ-CONV-041: Given a `conversation_poll` from the Windows shell, should keep answering with the changes since its revision (CONV-016), session info and queue events included.
- REQ-CONV-042: Given an iPhone with the View only grant, should relay only `conversation_get`, `conversation_poll`, and `conversation_attachment_read`; given Terminals only or Full, should also relay send, respond, interrupt, set model, set mode, steer, unqueue, compact, retry and attachment uploads.
- REQ-CONV-043: Given an account report, should hold the plan name and never the email address.
- REQ-CONV-044: Given saved prompts in the project, should offer them with the agent's commands and send the chosen one as message text.
- REQ-CONV-045: Given a client that does not know an event or item kind added in protocol 17, should keep working (CONV-006).
- REQ-CONV-046: Given a supported agent and no mode override, should open it as a chat through every spawn path.
- REQ-CONV-047: Given an explicit or configured terminal mode, should open a terminal. Given automatic selection for a terminal agent type, a command spawn, or an agent with unknown or unsupported chat capability, should open a terminal. Given an explicit chat request that cannot run as chat, should refuse and explain why.
- REQ-CONV-048: Given ordinary text from `pu send`, should prefer a supported native follow-up. Given `--queue` or terminal-compatible input, should queue it while a turn runs. Given `--keys C-c`, should interrupt the turn. Given other keys, should report which key the chat accepts.
- REQ-CONV-049: Given a trigger's message, should admit it only if the chat is idle, no request is pending and nothing has happened since the trigger looked; otherwise should refuse it without sending anything. Given a restart, should settle it from its receipt and never send it again (REQ-TRIG-008).

- REQ-CONV-050: Given an explicit blank chat spawn, should return without waiting for the agent to initialize. A blank spawn sends no prompt. A failed start leaves the welcome screen and the first message can start the process again. A slow reopen can hold the message until its handshake finishes. Conversation reads and subscriptions never start a chat agent.
- REQ-CONV-051: Given no `chatIdleStopMinutes`, should keep every chat agent's process running between turns. Given `chatIdleStopMinutes`, should never stop a process that still has processes of its own running. Given that setting and a chat that has never run a turn, should stop it after that many idle minutes even when the agent cannot reload sessions. Saved controls remain available and changing a model or mode can reopen the agent. When an ACP agent offers deletion, discard an unused native session on idle stop or chat deletion.
- REQ-CONV-052: Given multiple eligible follow-ups, should offer them in order behind any pending human response and earlier queue entries. On verified Claude stream-json, a native `queued` receipt permits the next offer. A `started` receipt or request marker associates the input UUID with the receiving turn. A matching cancellation removes only that submission.
- REQ-CONV-053: Given an advertised steering extension on an eligible OpenCode or Pi ACP adapter, should send `_session/steering` for the active session without creating another prompt. Given `injected`, should settle delivery as `accepted` with `native_inbox_accepted: true` with the same message and reserved turn IDs, including across restart. Given `promptRequired/noRunningTurn`, should release the original FIFO entry on the next turn. An unresolved or ambiguous reply should never cause replay.
- REQ-CONV-054: Given an agent that reports its reasoning-effort choices (ACP `thought_level` config option, Codex `supportedReasoningEfforts`), should hold the effort list and the agent's confirmed current effort in session info, replacing them on every agent update; given a model change that removes the list, should clear the current effort.
- REQ-CONV-055: Given a `conversation_set_effort`, should send it through the agent's own control (ACP `session/set_config_option {configId: effort}`; Codex staged for the next `turn/start` and shown immediately, CONV-029), refuse it with `NOT_SUPPORTED` when the driver does not report `set_effort`, and refuse an effort the agent did not list with `INVALID_STATE`.
- REQ-CONV-056: Given an iPhone with Terminals only or Full, should relay `conversation_set_effort` under the same grant rules as set model (REQ-CONV-042).
- REQ-CONV-057: Given an OpenCode chat, should run one `opencode serve` per worktree, in its canonical path, on loopback, behind a per-process password, beside `opencode acp` on the same session; and stop it after the worktree's last chat and on daemon shutdown.
- REQ-CONV-058: Given an OpenCode ACP turn end, a sidecar action or a sidecar event-stream reconnection, should re-read the session's title, token totals, cost and MCP status into session info, and offer `undo` on every prompt.
- REQ-CONV-059: Given `rewind` with option `undo` on a prompt, should stage OpenCode's revert boundary on the matching OpenCode message with files restored, and report the restored files in a notice. Given `redo`, should move the boundary forward one prompt, or clear it after the last. Given a running ACP turn, should refuse both with `INVALID_STATE` without calling the server.
- REQ-CONV-059a: Given an undo saved before a daemon restart, should still show the undone transcript after the restart, also once the reopened chat loads the OpenCode session again, and a redo should put the undone exchange back in the transcript.
- REQ-CONV-060: Given `rename`, `stats`, `mcp_authenticate`, `mcp_reconnect`, `saved_permissions` or `revoke_permission` on an OpenCode chat, should serve it through the sidecar. Stats and saved permissions are scoped to the session's project. Should not offer share.
- REQ-CONV-061: Given an `agent_health` request, should add one `companions` row per followed OpenCode chat in the project: running, pid, port, loopback, last re-read time and last error. A report with no rows should keep the old wire shape.
- REQ-CONV-062: Given a question, an MCP form or a page to open that stops pending (answered, declined, cancelled by the person, or withdrawn by the agent), should leave a `question` item after the items before it, saved and replayed with the transcript, so a client shows the same line after a reload. Approvals leave none. The page's URL is not kept.

## Edge Cases

| Case | Behaviour |
|---|---|
| A model or mode change while a turn runs | Claude and ACP apply it to the next model call as the agent decides; Codex holds it for the next `turn/start`. The chip shows the confirmed value for Claude and ACP and the staged selection for Codex. |
| A model change on OpenCode (ACP) | The agent re-reports its `configOptions`; the effort list and current effort are replaced by what it reports — a model without variants clears them and hides the chip. |
| The agent refuses a model change, or the model's provider is not signed in | The change is reported as an error notice and the confirmed model is shown. A model that is listed but not signed in (OpenCode) fails the next turn as `auth`. |
| The configured `model` is not one the agent offers | ACP: the agent refuses the change, the conversation shows a warning notice, and the agent keeps its own model. Codex: the thread fails to open and the conversation reports the error without retrying. Claude: the agent's own program rejects the model and reports it. Changing `model` affects new conversations only. |
| An agent advertises images but the chosen model cannot read them (OpenCode) | The image is sent; the agent's own reply says so. The attachment control follows the driver capability, and Codex hides it for a model whose `inputModalities` has no `image`. |
| An attachment upload is not finished when Send is pressed | The client sends only after `attach_file` returns the path; a missing path is refused by the daemon (`INVALID_STATE`). |
| A mention names a file outside the agent's working directory | Sent as given; the agent decides whether to read it. |
| Steer races the end of the turn | If the observed turn has already changed or Codex rejects the stale `expectedTurnId`, the original submission stays in FIFO. A delayed acknowledgement for the same native turn records the actual receiving turn. |
| Unqueue races the start of the message | Whichever the daemon sees first wins: a started message is not removed (`NOT_FOUND`). |
| The process exits with messages still queued | Each is failed with the reason, as today (CONV-007, REQ-CONV-006), and removed from `queued`. |
| A project added to a computer that didn't have it, with messages queued in its chats | None is sent. Each leaves the queue and stays in its chat as a "Not sent" notice with its text. |
| A daemon restart with messages queued | The queue is saved with the conversation (CONV-008). After startup reopens the session, held messages are delivered in order. An interrupted turn is not sent again. If a project-configured launch changed, the queue stays held for explicit action. |
| A Codex sub-agent asks for approval | The request arrives on the child thread and is shown and answered in the parent conversation like any other. |
| A Claude subagent runs in the background | Its `subagent` item stays running after the parent turn ends and completes on `task_notification`. |
| Compaction during a running turn (automatic) | The `compaction` item is added where it happens; the turn continues. |
| No title from the agent | Clients show the agent's name. |
| The agent reports no context window (Codex `modelContextWindow: null`) | `context_window` is absent: clients show the token count with no ring. |
| `steer`, `compact`, `set_model`, `set_mode` or `set_effort` sent to a driver without the capability (an older client, the CLI) | Refused with `NOT_SUPPORTED`; clients never show the control. |
| Many commands or skills (hundreds from plugins) | All are held; clients filter as the person types. |

## Verification Status

What has been run, and against what, as of 2026-12-01:

| Path | Evidence |
|---|---|
| Claude Code 2.1.333 | Live through the daemon and CLI: turn, file-edit approval, question, a stop sent the instant after the message (held, then honoured), follow-up, resume after daemon restart. Three replay fixtures with both directions: approval, question, stop. |
| OpenCode 1.19.6 (ACP) | Live through the daemon and CLI: turn with a command and an edit, follow-up, resume after restart. Replay fixture with both directions. |
| Codex 0.171.0 (signed in) | Live (CHAT-1.1): model, skill, account, rate limit and MCP status requests; turns with command and file-change approvals accepted and declined, a sub-agent, per-turn model and policy, a steer, compaction, skill, mention and image inputs. Five live captures, both directions. |
| Codex 0.172.0 | Live handshake, thread start and a turn that fails for lack of a login (reported as `auth`). The fixture is that session, both directions. **A signed-in turn, approvals and resume are written from the published schema and not yet run.** |
| Chat redesign data (CHAT-1.1) | Claude Code 2.1.333, Codex 0.171.0 and OpenCode 2.1.3 run live through every element of the approved design; sixteen captures in `tests/fixtures/conversation/live/`, checked and folded by `replay.rs`; findings per element in `docs/research/chat-parity-findings.md`. The protocol 17 fields and controls are specified, not yet built (CHAT-2.x). |
| OpenCode 2.1.3 server sidecar (OC-F) | Live captures of the server API on the same session as ACP: undo, redo, saved permissions and MCP, plus a busy turn (`tests/fixtures/conversation/live/opencode-server/`). The pure layer replays them, and the sidecar manager runs against a stub server and a stand-in `opencode`. Every action and the re-read go through the engine with the stand-in ACP agent (`opencode_route_tests.rs`). Live through a private daemon on 2026-12-07, with OpenCode 2.1.3 in a scratch repo. Two turns wrote `b.txt`. Undo of the second prompt removed its exchange and put the file back from `two` to `one`, and redo restored both. Rename, stats, saved permissions, the title, usage and cost all checked out, and both processes were gone after `pu kill`. MCP sign-in ran live end to end against a local OAuth-protected MCP server (`opencode-server/mcp-oauth-server.py`): discovery, registration, PKCE, then the sidecar's loopback callback took `oauthdemo` from `needs_auth` to `connected` in the re-read, with both notices and a loopback `companions` row (`mcp-oauth-sign-in.ndjson`). A repeatable scripted run, `docs/research/cli-parity-audits/opencode-server-scripts/live_verify.py`, drives every action through a private daemon and the `pu` CLI under a temp HOME and socket. It uses real `opencode acp` and `serve` with a scripted model (MOCK PROVIDER) and passed all 17 steps: undo and redo of the file and transcript, rename, project stats with tool detail, an "always" rule listed, honoured, revoked and asked again, MCP sign-in and reconnect, `agent_health` and `pu doctor`, and the sidecar stopping with the agent (`daemon-live-verify.ndjson`). The route tests in `opencode_route_live_tests.rs` answer from those live bodies. |
| OpenCode 2.1.3 (ACP, CLI parity) | Live scripted captures, 2026-12-07, each replayed through the kit's ACP driver: questions, subagents with and without child-session updates, retries, provider errors, compaction, effort across model switches, titles, fork and load of the copy, skills, edits with and without an LSP server (`opencode-*.ndjson`; findings in `docs/research/cli-parity-audits/opencode-acp-captures.md`). Not yet run through the daemon and apps. |
| Claude Code 2.1.335 CLI parity | Live captures in a scratch repo (`claude-{effort,effort-launch,rewind,rewind-off,rewind-settings,sessions,fork,fork-at,errors,background,hooks,mcp}`): effort and Claude's own clamps, output style, fast mode, rewind with and without checkpoints, fork, titles and rename, API retries on 529, background tasks, context breakdown, hooks, denials, MCP reconnect, sign-in and form questions. Findings: `docs/research/cli-parity-audits/claude-captures.md`. The kit driver replays every one (`claude/parity_tests.rs`). **Not yet driven through the daemon and app, and a conversation rewind still leaves the cut items on screen until the kit can remove items.** |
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

The iPhone chat pane is delivered in CHAT-5.2.

## Sum Sheet

ownSession ∧ agentsOwnLogin ∧ pureDrivers ∧ oneModel ∧ noEmulation ∧ savedAndResumable ∧ recoversFromLostSession ∧ terminalStillAvailable ∧ idsNeverCollide ∧ stopAlwaysWorks ∧ everyRequestDeclinable ∧ passiveHealth ∧ fixturesAssertOutbound ∧ oneStreamThreeFolds. ChatByDefault ⇒ chatSupportConfirmed ∧ noTerminalOverride. sessionInfoIsAgentsOwn ∧ absentFieldHidden ∧ capabilityGatesControl ∧ confirmedOrStagedCodexSelection ∧ queueVisible ∧ (steer ⇒ agentProvedIt) ∧ daemonStampsTimes ∧ subagentsNest ∧ attachmentsViaUpload ∧ grantsGateDevices.
