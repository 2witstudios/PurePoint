# Unified conversation adapter: any agent as a backend

**Researched: 2026-11-29.** Reference: T3 Code (`pingdotgg/t3code`) at commit `df2cbe39`, read from a local clone. PurePoint baseline `5d6be37`. Research only: no spec is advanced and no decision is adopted by this document.

**Outcome:** the owner chose to build it. The decisions and the built interfaces are in `docs/product/conversation.md`.

## Question

T3 Code puts every coding agent behind one conversation model, so any of them can be the backend of the same chat UI. What would it take for PurePoint to do the same?

## Finding in one paragraph

T3 Code does not convert CLI output. It never reads a terminal for conversation data. For each agent it **owns the session over that agent's structured protocol** and maps the native events into one canonical item model. PurePoint today does the opposite: it owns a PTY and *observes* the agent passively (hooks, transcript files). PurePoint already has about half of a canonical model from that observation work. Reaching T3's result needs a second execution path where the daemon owns a protocol session instead of a PTY, and the cheapest way to cover "any agent" in Rust is one generic ACP client, with native adapters only where ACP loses too much.

## How T3 Code does it

Paths are in the T3 repo.

**Two layers.** A `ProviderDriver` (`packages/provider-core/src/server/driver.ts:132`) is a factory per agent kind: config schema, health/auth/model snapshot, and an adapter. A `ProviderAdapterV2` (`ProviderAdapter.ts:897`) has `getCapabilities()` and `openSession()`, which returns a session runtime with:

- `events` (one stream of canonical events)
- `startTurn`, `steerTurn`, `interruptTurn`
- `respondToRuntimeRequest({requestId, decision?, answers?})`
- `ensureThread`, `resumeThread`, `readThreadSnapshot`, `rollbackThread`, `forkThread`

**Transport per agent.** None of them is a terminal.

| Agent | How T3 talks to it |
|---|---|
| Codex | spawns `codex app-server`, JSON-RPC over stdio (`turn/start`, `turn/interrupt`, `thread/resume`) |
| Claude | Claude Agent SDK `query()` with a streaming input queue and a `canUseTool` callback |
| OpenCode | spawns `opencode serve`, then HTTP plus an SSE event stream |
| Pi | spawns `pi --mode rpc`, JSON lines over stdio |
| Kiro, Grok, Fx, registry agents | ACP (Agent Client Protocol) JSON-RPC over stdio: `initialize`, `session/new`, `session/load`, `session/prompt` |
| Cursor | `@cursor/sdk` in a worker process |

**Canonical events are snapshots, not deltas.** Adapters emit idempotent upserts (`ProviderAdapter.ts:101-250`): `provider_thread.updated`, `provider_turn.updated`, `turn_item.updated`, `runtime_request.updated`, `plan.updated`, `turn.terminal`. Streaming text is coalesced on a timer and re-emitted as the full accumulated item with `streaming: true`. The only true delta is `command_output.delta`, which is not stored.

**Canonical items** (`packages/contracts/src/orchestrationV2.ts:1924`): `user_message`, `assistant_message`, `reasoning`, `command_execution`, `file_change`, `file_search`, `web_search`, `dynamic_tool` (MCP and anything unknown), `approval_request`, `user_input_request`, `proposed_plan`, `todo_list`, `subagent`, `error`, `compaction`. Each carries a status, an ordinal, and a `nativeItemRef` with a strength (`strong | weak | none`). App IDs are derived by hashing native IDs, so a replayed event lands on the same item.

**Approvals and questions are one request type.** Kinds are `command | file-read | file-change | mcp-elicitation | permission | user_input`; decisions are `accept | acceptForSession | acceptAlways | decline | cancel`. The adapter parks the native callback, emits `runtime_request.updated`, and resolves it when `respondToRuntimeRequest` arrives. A request records whether it can still be answered (`live`, `message`, `not_resumable`).

**Capabilities instead of emulation.** A large flag struct (`orchestrationV2.ts:303`) says what each agent supports: model switch in session, steering, interrupt, rollback, fork, structured questions, native request IDs, whether pending requests survive a restart. Their rule: never emulate a missing permission mode; pass native option IDs through unchanged.

**Resume.** The native thread ID is persisted per thread and passed back on open (`thread/resume`, Claude `resume`, ACP `session/load`).

**Zero-code long tail.** A generic ACP driver plus the public ACP registry lets any ACP agent work without a new adapter. Vendor quirks are forbidden in the generic adapter.

**Testing.** Raw native frames are logged as NDJSON per thread. Adapters are tested by replaying recorded transcripts (`expect_outbound` / `emit_inbound`) through the real orchestrator.

## Where PurePoint stands

| T3 concept | PurePoint today | Gap |
|---|---|---|
| Session over a protocol | PTY host only (AGENT-001); input is typed into the screen (`pu-engine/src/delivery.rs`) | No protocol session host |
| Canonical items | `ReadRecord` kinds: user, assistant, tool_call, tool_result, notice, terminal (`pu-core/src/read/mod.rs`) | Read from disk after the fact; no streaming, no reasoning, no typed tools, no item status |
| Turn state | `SignalSnapshot`: activity, outcome, pending attention by ID (`pu-core/src/signals.rs`) | Good. Already stricter than T3 about evidence |
| Request and response | `PendingAttention` with `actionability` defaulting to false | Requests are seen but cannot be answered through an API |
| Native session binding | `read_source::Binding`, exact-session rules (READ-001) | Reusable as the resume key |
| Per-agent adapters | `signals/{claude,codex,opencode}.rs`, per-runtime readers | Observers, not drivers. No shared trait |
| Capabilities | Implicit (`match agent_type`) | No capability struct |
| Owned structured chat | Point Guard only: app-owned Node bridge to Pi RPC with ops `send`, `stop`, `new`, `resume`, `answer`, `history` (PGSET) | One agent, owned by the app, not the daemon |

Two earlier notes bear on this. `docs/research/agent-state-signals/codex-pi.md` says to prefer app-server for full state "with a human decision about changing the current TUI/PTY UX". `docs/product/agent-lifecycle.md` records that adapters did **not** adopt app-server, private OpenCode servers or ACP ownership. That decision is the one this work would reopen.

## The trade-off

An agent whose session the daemon owns has no native TUI. The vision says "you can step into any terminal and work alongside any agent". So this cannot replace the PTY path; it has to sit beside it, chosen per agent.

OpenCode may allow both at once (a served session that a TUI also attaches to). That needs a spike. Claude and Codex do not obviously allow it.

## Proposed shape

One canonical conversation model in `pu-core`, fed by two kinds of source:

- **Observer feed** (existing PTY agents): transcript reads plus signals, projected into the canonical model. Capabilities are low: no text streaming, no answering requests, send goes through screen delivery.
- **Owner feed** (new): the daemon spawns the agent in protocol mode and drives it. Full capabilities.

Clients render one model and read the capability flags. The terminal stays available for observer-fed agents.

```rust
// pu-core: pure types, no I/O
pub enum ConversationEvent {
    ThreadUpdated(ThreadState),      // native session ref, title, model
    TurnUpdated(TurnState),          // running | completed | failed | interrupted
    ItemUpdated(Item),               // full snapshot, upsert by id
    RequestUpdated(RuntimeRequest),  // approval or question, pending | resolved
    CommandOutputDelta { item_id: String, chunk: String }, // not stored
}

// pu-engine: one per agent kind
#[async_trait]
pub trait AgentDriver {
    fn capabilities(&self) -> Capabilities;
    async fn open(&self, launch: Launch, resume: Option<NativeRef>) -> Result<Box<dyn AgentSession>>;
}
#[async_trait]
pub trait AgentSession {
    fn events(&self) -> BoxStream<'static, ConversationEvent>;
    async fn send(&self, turn: TurnInput) -> Result<()>;
    async fn interrupt(&self) -> Result<()>;
    async fn respond(&self, request_id: &str, decision: Decision) -> Result<()>;
    async fn close(&self) -> Result<()>;
}
```

IPC additions (protocol version is 14 today): `SubscribeConversation`, `ConversationSend`, `ConversationInterrupt`, `ConversationRespond`. `Read` stays as the paged history view of the same items.

Things worth copying directly from T3:

- Snapshot upserts with IDs derived from native IDs. READ-002 already requires derived IDs.
- A capability struct, and the no-emulation rule.
- Unknown tools fall into one generic tool item rather than failing.
- Raw native frame logs and transcript-replay tests. These fit the existing fixture practice.

## Order of work

1. **Canonical model over what exists.** Define the types and project `ReadRecord` plus `SignalSnapshot` into them, with a live subscription. Every current PTY agent gets a unified conversation view with no change to execution. This also answers OUT-001.
2. **Session host and a generic ACP driver.** One Rust ACP client covers Cursor, Gemini, OpenCode, Kiro and the registry. Add `mode: terminal | conversation` to `AgentConfig`.
3. **Native drivers where ACP is too lossy.** Codex `app-server` first: it is the best documented and is Rust upstream. Then Claude.
4. **Answerable requests, resume, rollback.** Set `actionability` true for owner-fed sessions. Reuse `Binding` as the resume key.
5. **Decide on Point Guard.** The Pi bridge is already this adapter in miniature. It can stay app-owned or move behind the daemon trait.

## Not verified here

- **Claude from Rust.** T3 uses the TypeScript Agent SDK. The daemon would need one of: the CLI's `stream-json` input/output with its control protocol for permissions, a Node sidecar running the SDK, or an ACP wrapper for Claude. None was tested. This is the riskiest driver.
- **ACP coverage.** Which agents ship ACP natively, at which versions, and whether a maintained Rust ACP client crate fits the daemon.
- **Both TUI and protocol on one session** for OpenCode or Codex.
- **Windows.** Stdio child processes should be simpler than ConPTY, but nothing was run.
- T3 details were read from source, not executed.

## Open questions for a spec

- Is owned mode acceptable for worker agents, or only for chat surfaces such as Point Guard?
- Does the daemon own protocol sessions (survives app quit, reachable from phone and CLI), or the app, as PGSET-002 does for Pi?
- Is the conversation event log persisted by the daemon, or always rebuilt from the agent's native store? T3 persists; READ-002 rebuilds.
- Does this become a new product spec (`docs/product/conversation.md`, SEED) with AGENT-001 amended to name the second execution path?

## Audit: what the CLI and engine gain

**Audited: 2026-11-29**, by reading the code at `5d6be37`. Nothing was run.

### Verdict

Yes. The gain is larger for the CLI and orchestration than for the UI. Most of the engine's agent-specific code exists to recover, from outside, facts that a protocol session reports directly. But the architecture only gets *better* rather than *bigger* if owned sessions become the default for agents that support them. If both paths stay equal, PurePoint keeps all of today's code and adds the new path on top.

### What today's code is doing

About 13,900 lines sit in modules whose job is outside-in recovery:

| Job | Where | Lines |
|---|---|---|
| Work out turn state from hooks, files and polling | `pu-engine/src/signals/*`, `pu-core/src/signals.rs` | ~8,100 |
| Find and parse the agent's private transcript store | `read_source.rs`, `engine/read.rs`, `pu-core/src/read/mod.rs` | ~2,800 |
| Type a prompt into a screen and confirm it landed | `delivery.rs`, `screen.rs`, `session_repair.rs` | ~950 |

Agent-name branches (`"claude"`, `"codex"`, `"opencode"`) appear in about 30 non-test source files.

### Command by command

| Command | Today | With an owned session |
|---|---|---|
| `pu read` | Re-parses the agent's private file or SQLite store on each call (up to 64 MiB). Pinned to Codex 0.162.1 with `--no-daemon` and OpenCode 2.0.19 schemas. A Codex worker that exits before its rollout file appears stays unbound. Cursors go stale when the store is rewritten. No live follow. | Items arrive with IDs as they happen. The thread ID comes back from the open call. Depends on a published protocol, not a private storage format. `--follow` becomes possible. |
| `pu send` | Claude only: typed into the input box and confirmed against the emulated screen, retyping dropped characters (`delivery.rs`). Every other agent: chunked typing and a delayed Enter with no confirmation (`pty_operations.rs:336`). | A request with a real success or error. Steering a running turn and queued messages come from the protocol where the agent supports them. |
| Triggers and swarms | Idle triggers fire after 30 seconds of output silence (`trigger_executor.rs:35`). AL-001 says silence is never completion, so this is the one place the engine still acts on that heuristic. | Fire on the turn-completed event. |
| `pu status`, `pu pulse`, `pu watch`, `pu agents list` | Signal snapshot on a 30-second lease. Falls to Unknown on any gap. Pending requests are visible but `actionability` is false. | Authoritative turn state and request list for as long as the session is open. |
| `pu spawn`, `pu play` | Per-agent launch and resume argument building (`agent_lifecycle.rs:579-604`). Session identity is preassigned for OpenCode and discovered from file descriptors for Codex. | Open or resume by thread ID through one interface. |
| `pu attach`, `pu logs`, `pu workspace`/`pu pane`/`pu tab` | Work on the PTY. | No meaning for an owned session. These stay terminal-only. |
| `pu channel`, `pu diff`, `pu clean`, schedules | Unaffected. | Unaffected. |

Commands that become possible and are not today: `pu wait AGENT` (block until the turn ends, with its outcome), `pu approve` and `pu answer` (respond to a pending request), `pu stop` (interrupt the turn without killing the agent), `pu read --follow`.

The biggest beneficiary is Point Guard and any conductor agent. They drive workers through `pu`, so they inherit every weakness above: unconfirmed sends, guessed completion, and no way to answer a worker's question.

### What it costs

- **Two paths until one is retired.** Terminal agents still need the observer code. None of the 13,900 lines can be deleted while a supported agent can still be launched in terminal mode with full signal and read support.
- **New per-agent code.** T3's Codex adapter alone is several thousand lines. Protocol drivers are simpler than outside-in recovery, but not small.
- **The Claude driver is unproven** (see "Not verified here").
- **Owned agents have no TUI.** `pu attach` and stepping into the terminal are lost for those agents.

### Recommendation

1. Define the canonical model and make `pu read`, `pu status` and triggers consume it. Feed it from the existing observers first. This changes no execution and fixes the trigger heuristic's interface.
2. Build one owned driver end to end as a spike under `spikes/`: Codex `app-server`, proving open, send, turn completion, an approval round trip and resume on a ChatGPT login.
3. If the spike holds, make owned mode the default for that agent and freeze its observer code. Repeat per agent.
4. Once an agent's owned mode is the default, launch its terminal mode as a plain `terminal` runtime (labeled terminal text, no native signals). Only then delete that agent's observer and transcript-parsing code. This step is what makes the architecture smaller.
