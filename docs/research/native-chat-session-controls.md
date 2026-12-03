# Managed native session and goal controls

The versions below ran in disposable homes and working directories on an arm64 Mac. A loopback fixture supplied inference responses. The release binaries handled session creation, transcript persistence, command dispatch and goals.

A separate candidate-daemon run used the same providers on an isolated IPC socket. For each provider it observed the original two transcript items, created a second native identity, restarted the daemon, selected the first ID from the scoped picker, and compared the exact ordered transcript. It also verified that a stale send and an unknown exact ID left the selected session intact. Managed goal set, read after reconnect, and clear passed for all three ordinary providers.

Codex 0.173.0 keeps an untouched thread in memory after thread/start. PurePoint uses thread/name/set with the title “New session” to commit an explicitly opened empty thread without creating a message. The candidate daemon reopened the empty thread after a restart and delivered its first message on the same native ID. Claude Code can launch an assigned UUID immediately and adds it to its native transcript index once it records session history.

For long Codex sessions, managed resume imports up to the newest 1,000 turns within the transcript item limit, orders the imported items chronologically, and shows a notice when earlier history remains in the native thread. Slash skills submitted during reconnect wait for native skills discovery. Controls such as /goal wait for native dispatch when an active turn is receiving steered messages.

| Provider | Session identity and history | Goal controls |
| --- | --- | --- |
| Codex 0.173.0 | Two distinct thread/start IDs. A fresh app-server listed sessions in the working directory, resumed the original ID, and returned the exact user message and answer from thread/turns/list. | The paused objective survived a new app-server process. Native thread/goal get, set and clear returned provider state. |
| Claude Code 2.1.335 | Two assigned UUIDs accepted by the structured process. The exact original UUID reopened with --resume. An unknown UUID was rejected. The native project transcript contained the original user message and answer. | Initialize advertised the built-in goal command. Structured set produced a native command result and a goal_status record. The resumed UUID reported the original objective before clear removed it. |
| OpenCode 2.3.0 | Two distinct ACP session/new IDs. A fresh ACP process listed sessions by cwd and session/load replayed the exact two messages in order. | The advertised built-in plugin command accepted set, pause, resume and clear. The paused objective survived process restart. An exact native SQLite read confirmed the objective and its removal. |
| Claude Agent ACP 0.66.0 with Claude Code 2.1.335 | ACP session/new and session/load use the adapter identity. Point Guard retains its separate owner-managed selector. | The handshake advertised version 1 of the goal extension and set/clear. The exact ACP session published the objective and its removal through goal updates. |

OpenCode 2.1.3 has ACP session operations and its advertised commands omit the built-in goal. OpenCode 2.3.0 advertises the goal command over ACP. The agent provides the command through ACP and exposes goal reads through its own plugin interface. PurePoint reads the plugin's native record by exact session ID using a read-only connection. The upstream command handles all mutations. [OpenCode 2.3.0 release](https://github.com/anomalyco/opencode/releases/tag/v2.3.0) · [Goal plugin](https://github.com/anomalyco/opencode/blob/v2.3.0/packages/core/src/plugin/goal.ts) · [ACP command dispatch](https://github.com/anomalyco/opencode/blob/v2.3.0/packages/cli/src/acp/turn.ts)

Codex supplies goal state over app-server. Claude Code supplies the local command, runtime updates when emitted, and a transcript sentinel. Claude Agent ACP publishes negotiated actions and updates for the selected session. Version 0.66.0 did not replay the goal metadata on load, so PurePoint reads the underlying Claude transcript when the verified adapter reconnects. A clear issued through the extension on that reopened session succeeded. [Codex app-server protocol](https://github.com/openai/codex/blob/rust-v0.173.0/codex-rs/app-server-protocol/src/protocol/common.rs) · [Claude Agent ACP goal extension](https://github.com/agentclientprotocol/claude-agent-acp/blob/v0.66.0/docs/goal-extension.md)

Claude Agent ACP 0.66.0 can load a foreign UUID even when its scoped list excludes that UUID. Managed exact resume requires the selected ID and its working directory from the adapter's independent native list before writing session/load. The [scope probe](../../scripts/check-claude-acp-session-scope.py) runs the actual adapter and candidate daemon in two disposable Git worktrees and checks the daemon trace for the absence of a foreign load.

## Command and interaction audit

| Interaction | Claude Code structured | Codex app-server | OpenCode ACP |
| --- | --- | --- | --- |
| Discovery and skills | Initialize and session updates provide commands and skills. Context, cost and compact use Claude's local commands. | Compact and review use dedicated RPCs. Discovered skills produce structured skill inputs. Typed terminal commands without a managed handler are refused. | The adapter advertises init, review, compact and goal where supported. ACP uses OpenCode's native command dispatch. The captures have no separate skill catalog. |
| Model, mode and reasoning | Native set-model and permission mode. | Native per-turn model and approval/sandbox settings. Reasoning effort follows the retained or default provider value. | Native model and mode config options. The provider can advertise a separate effort option. |
| Attachments and mentions | Structured images and native @path expansion. | Structured local images and mention items, with model-gated image support. | Image and resource-link parts negotiated through ACP. |
| Requests and Stop | Native tool approvals and human question responses. Structured interrupt and command lifecycle. | Native command and file approvals, input requests and turn/interrupt. | Native ACP permission options and session/cancel. Elicitation depends on the client route. |
| Queue and follow-up | FIFO plus version- and capability-gated structured queue controls. | FIFO plus turn/steer bound to an exact native turn. | FIFO plus negotiated native inbox handoff on 2.3.0. Inbox transfer can lack a receiving turn ID. |
| Usage, changes and activity | Native cost, token usage, Edit hunks and nested subagent items. | Native token usage, patches, reasoning summaries and nested activity. | ACP usage and cost where reported, tool updates and compaction metadata. |

The existing live captures and driver fixtures support the interactions outside the session and goal work. [Chat parity captures](chat-parity-findings.md)

The Codex 0.173.0 aggregate instruction-size advisory describes the total after loading. PurePoint retains it in protocol diagnostics and leaves provider truncation warnings and other context warnings visible in chat. [Codex instruction manager](https://github.com/openai/codex/blob/rust-v0.173.0/codex-rs/core/src/agents_md_manager.rs#L138-L147)
