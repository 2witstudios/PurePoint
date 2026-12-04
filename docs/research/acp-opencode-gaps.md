# ACP / OpenCode chat gaps

**Captured: 2026-12-04**, live probes against the installed OpenCode **2.1.3** (`opencode acp`, signed in, driven from a scratch workspace over stdio) plus a read of the ACP adapter bundled inside the release binary. Framed against `docs/product/conversation.md` and `docs/research/chat-parity-findings.md`.

Three questions: why effort/thinking cannot be changed in an ACP chat, what usage data OpenCode actually sends, and what else OpenCode offers over ACP that PurePoint does not surface.

## 1. Effort control is sent by OpenCode and dropped by the driver

OpenCode advertises an effort config option whenever the session's model has variants:

- `opencode-go/glm-5.3-flash` → `{id: "effort", name: "Effort", description: "Available effort levels for this model", category: "thought_level", type: "select", currentValue: "default", options: [low, high, max, default]}`
- `opencode-go/gpt-6-luna` and `opencode-go/claude-haiku-5-5` → the same shape with `[none, low, medium, high, xhigh, max, default]`
- a model without variants (`minimax-cn/MiniMax-M4`, the account default here) sends no effort option at all

The option arrives in `session/new` / `session/set_config_option` `configOptions` and again in `config_option_update` — the same channel the model and mode chips already use. Setting it works:

```
session/set_config_option {configId: "effort", value: "max"}  →  ok, currentValue: "max"
```

and the next prompt's `PromptResponse.usage` reported `thoughtTokens: 11` versus 0–3 at `default`. Switching to a model without variants resets effort to `default`. Effort choices are model-scoped: they follow the model, and the current value resets when the variant list changes.

PurePoint's driver never surfaces it. `AcpDriver::config_options` (`crates/pu-core/src/conversation/acp.rs:604–661`) keeps only `category == "model"` and `category == "mode"` and `continue`s on everything else, with the comment "other options, such as the effort level, have no place in the session info". `chat-parity-findings.md` even recorded the option ("OpenCode also reports an effort config option (`category: thought_level`, `opencode-startup:4`)") — it was seen and consciously left out. The committed fixture `opencode-model.ndjson` already contains full `thought_level` options, so a driver change is replayable without a new capture (CONV-022).

A fix spans the usual layers: the driver (parse `thought_level` like the other two categories, send `session/set_config_option {configId: effort}` on demand), `SessionInfo`/`Capabilities` in `pu-core/src/conversation/mod.rs` (a third choice list plus capability flag), the protocol/TS export, an IPC `conversation_set_*` request, and a chip in `apps/shared/AgentChat` gated on that capability. Because the option list changes with the model, effort must be treated like `current_model`: re-listed on every `config_option_update`, reset to the agent's reported value on model change.

## 2. Usage and cost: what OpenCode sends, and what is genuinely missing

Verified live against `opencode-go/glm-5.3-flash`:

- At the end of every prompt OpenCode sends one `session/update → usage_update {used: 17405, size: 1050000, cost: {amount: 0.002177, currency: "USD"}}`. The driver maps this (`usage_update`, `acp.rs:578–602`) into the context ring, context window, and cost, and flips `capabilities.cost` — the same data Claude and Codex chats get.
- `PromptResponse.usage` carries per-turn tokens (`inputTokens`, `outputTokens`, `totalTokens`, `thoughtTokens`, and `cachedReadTokens`/`cachedWriteTokens` when present); `token_counts` (`acp.rs:1879–1893`) maps all of them, including `thoughtTokens` → reasoning tokens.

So context %, cost, and last-turn token breakdown all flow for OpenCode chats. Four real gaps remain:

1. **The update only fires at turn end.** During a long turn the context ring and cost stay at their previous values; there is no mid-turn usage signal in ACP. Minor, but visible on long turns.
2. **The per-turn breakdown lands in `usage.last` only.** The driver sets `usage.last` from `PromptResponse.usage` and never accumulates `usage.total` (`acp.rs:1239–1252`; only Claude's `result` and Codex's `thread/tokenUsage/updated` fill `total`). The popover renders `total ?? last` (`AgentChatHeaderModel.swift:131`), so an OpenCode chat shows the last turn's tokens, not the session's. A driver-side accumulator (or a per-turn item) is enough; the data is already on the wire.
3. **Reasoning tokens are mapped but not rendered.** `token_counts` stores `thoughtTokens` → `reasoning_tokens` (`acp.rs:1891`), but the popover's rows are Input/Cached/Output only (`AgentChatHeaderModel.swift:132–136`) — a reasoning row exists nowhere in the shared chat UI.
4. **No plan/quota state.** OpenCode reports nothing like Claude's `rate_limit_event` or Codex's `account/rateLimits`, so an opencode-go plan never gets a usage-limit banner ("x% used, resets …") — the parity table's `rate_limit` row is "—" for ACP. What OpenCode itself tracks (its internal server API emits `session.usage.updated {cost, tokens}` events and a `session.stats` query, and the `opencode stats` CLI shows tokens, cost, per-model and per-tool breakdowns) is not reachable over ACP.

If a chat shows no usage popover at all, the data path above is not the suspect — `capabilities.cost` is only false until the first `usage_update` with a cost arrives, i.e. after the first turn completes. Verifying the rendering in the app is a separate UI check; nothing at the wire level prevents it.

## 3. Other OpenCode ACP features PurePoint does not surface

From the live `initialize` result and the adapter bundled in the 2.1.3 binary:

| OpenCode capability | State in PurePoint |
|---|---|
| `sessionCapabilities {fork, list, resume, delete, close}` | `loadSession` (resume) and `delete` (unused-session cleanup) are used; **list and fork are not** — no session picker or fork action in the app. OpenCode implements `session/list`, `session/fork`, `session/resume`. |
| `_meta["opencode/child-session-updates"]` (advertised in every probe) | Unused. OpenCode's ACP adapter can stream child-session (subagent) activity; the parity table still says subagents are "—" for ACP. Needs one capture to learn the frame shapes; the UI already renders subagent cards for Claude/Codex. |
| `authMethods` + `authenticate` RPC | The driver only extracts the hint string (`acp.rs:1064–1068`) to append to an error. Sign-in cannot be started from the chat; the user must run `opencode auth login` themselves. |
| `elicitation/create` (form requests) | Answered only on the Point Guard path (`require_exact_resume`, `acp.rs:1594`); the generic client replies `-32601 not supported`. This is a real gap, not a graceful no-op: live probes show OpenCode sends questions **only** to clients that declare `elicitation: {"form": {}}`, so an undeclaring chat never sees a question at all — the agent's question tool runs, no form arrives, and the turn ends. The form-to-question machinery (`acp_form.rs`, `acp.rs:1503–1545`) is written and Point Guard-only; declaring the capability and ungating the handler is the whole fix (planned in the drive's *Plan — ACP question forms*). |
| `sessionCapabilities.additionalDirectories` | Not sent by the driver; the agent is confined to its cwd. |
| `mcpCapabilities.http` + `mcpServers` on `session/new` | The driver sends an empty `mcpServers` and has no MCP status display for ACP (`mcp_servers` row: "—"), so the popover's MCP section never appears for OpenCode. |
| Native steering (`_session/steering`) | Supported by the driver when `_meta.steering.supported` (OpenCode 2.3.0+, verified upstream in `chat-parity-findings.md`). **The installed 2.1.3 does not advertise it** — no `_session/steering` in its bundle — so chats on this install fall back to queued follow-up. Upgrading OpenCode enables native steering with no PurePoint change. |
| Terminal client capability | Correctly declined (`"terminal": false` in `clientCapabilities`). |

Also noted: `tested_version("opencode")` in `pu-core/src/conversation/mod.rs:50` still says **1.19.6** while the fixtures, the live captures, and this host all run 2.1.3+, `docs/guide/chat-agents.md:18` repeats 1.19.6 in its `pu doctor` example, and `acp.rs:1047–1054` already special-cases ≥ 2.1.3. The pin is stale and understates what chats were actually tested against.

## Provenance

Probes are not committed as fixtures (they used signed-in credentials and a scratch workspace under the session temp dir). Everything quoted above is reproducible with a plain ACP handshake: `initialize` → `session/new` → `session/set_config_option` → `session/prompt`, reading `configOptions`, `session/update` subtypes, and `PromptResponse.usage`. The effort option itself is already in the committed `opencode-model.ndjson` capture, so driver work can be replayed without new captures.
