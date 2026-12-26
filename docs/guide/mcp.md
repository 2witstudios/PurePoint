# PurePoint's tools over MCP

`pu mcp` gives a coding agent PurePoint as tools: list agents, start them, message them, wait for them and read them. It is a local [MCP](https://modelcontextprotocol.io) server, so it works in any harness that takes one. The `pu` commands stay as they are.

## In PurePoint's chats

Every chat with Claude Code, Codex, pi or an ACP agent such as OpenCode has the tools already, beside the MCP servers you set up yourself. PurePoint starts `pu mcp` for each chat and puts nothing in the agent's own configuration.

- **Turn them off** in Settings › Agents, under **PurePoint tools in chats**, or with `agentTools: false` in `~/.pu/agent-settings.yaml`. It applies the next time a chat's agent starts.
- **A sandboxed Codex chat can look but not act.** Codex's sandbox keeps its commands away from PurePoint, and the tools run outside it. So unless the chat's sandbox is Full access, starting, messaging, interrupting and ending agents is refused with `SANDBOXED`. The agent can still ask you to approve the `pu` command. This doesn't cover a `pu mcp` you added to Codex yourself without the `env_vars` below: PurePoint can't tell which chat that one is in.
- **If you added `pu mcp` yourself**, keep it for use outside PurePoint. In a chat that has the tools, your copy offers none, so nothing is there twice. Codex needs the `env_vars` below for that.
- **pi** needs version 0.99 or later.
- Agents in a terminal don't get the tools. Add them as below.

## Add it elsewhere

The harness starts `pu mcp` itself. `pu` has to be on its `PATH`; if it isn't, give the full path.

**Claude Code**

```sh
claude mcp add --scope user purepoint -- pu mcp
```

**OpenCode**

```sh
opencode mcp add --global purepoint -- pu mcp
```

**Codex**, in `~/.codex/config.toml`:

```toml
[mcp_servers.purepoint]
command = "pu"
args = ["mcp"]
env_vars = ["PU_PROJECT_ROOT"]
```

Codex passes a server only the variables it is told to. Without `env_vars`, PurePoint doesn't know which project its chat belongs to, and goes by the folder instead. Codex also stops a call after 60 seconds, so `agent_wait` returns within 45 unless it is asked for longer. For longer waits, raise `tool_timeout_sec` there.

## The tools

| Tool | What it does |
|---|---|
| `agent_list` | Agents, with their state, in this project on every machine |
| `agent_read` | What agents said, and the question or approval they wait on |
| `agent_spawn` | Start an agent, in a new worktree unless told otherwise |
| `agent_send` | Message an agent, now, into its turn or after it |
| `agent_wait` | Wait until one of several agents, messages or starts is done |
| `agent_interrupt` | Stop an agent's turn |
| `agent_end` | End an agent. Its worktree and branch stay |
| `worktree_list` | The project's worktrees and the agents in them |

A few things differ from the commands of the same name:

- **The project** is the chat's own, else the one of the folder the harness runs in. Tools that list or start take another as `project`.
- **A slow start** isn't waited for. After 45 seconds `agent_spawn` returns `starting` with a `start_id`, which `agent_wait` takes. Repeating a start with the same `start_id` and arguments never starts a second agent, so it is safe after a lost connection.
- **A message is never sent twice.** If its fate is unknown, the answer says so and gives a `message_id`, and `agent_wait` on that says whether it arrived. Agents in a terminal give no receipt: `agent_read` shows what came of it.
- **A [role](roles.md) decides which tools an agent has.** One it doesn't allow isn't listed, and is refused if called.
- **An agent can't end, interrupt, message or wait for itself.**
- **Cancelling a call** stops the waiting. It doesn't stop an agent that started or take back a message.

If the daemon isn't running, the first call starts it, and the server outlives a daemon restart.

## Versions

It speaks MCP 2026-07-28, 2025-11-25 and 2025-06-18. Checked in December 2026 with Claude Code 2.1.358 and Codex 0.173.0, which use the newest, and OpenCode 2.1.3, which uses 2025-11-25.

## When something is wrong

- **A chat has no PurePoint tools.** If they can't be offered, the chat says why. If the server didn't start, it is marked as failed under MCP in the chat's usage popover. ACP agents such as OpenCode don't report that: ask the agent whether it has `agent_list`. Either way the chat works without them.
- **The harness says the server failed to start.** Run `pu mcp` in a terminal: it should wait silently. Press Ctrl-C to leave. Anything it prints there is the reason.
- **Calls fail with `NO_PROJECT`.** The harness runs in a folder PurePoint has no project for. Run `pu init` there, or name a `project`.
- **`agent_list` doesn't mark the caller with `you`.** PurePoint takes it for you, not for an agent, because the harness starts its servers outside the chat. Have it pass on `PU_RUN_ID`.
