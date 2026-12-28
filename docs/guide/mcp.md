# PurePoint's tools over MCP

`pu mcp` gives a coding agent PurePoint as tools: it can start other agents and work with them, check its work in a browser or a simulator, and show you things. It is a local [MCP](https://modelcontextprotocol.io) server, so it works in any harness that takes one. The `pu` commands stay as they are.

## In PurePoint

The agents you start in PurePoint have the tools already, beside the MCP servers you set up yourself. PurePoint adds `pu mcp` to each one as it starts and puts nothing in the agent's own configuration.

| | In a chat | In a terminal |
|---|---|---|
| Claude Code, Codex, pi, OpenCode, Gemini, Copilot | Yes | Yes |
| Cursor and other ACP agents | Yes | No. Add them in the agent's own settings |

An agent you start yourself, by typing `claude` in a plain terminal, isn't PurePoint's to set up.

- **Turn them off** in Settings › Agents, under **PurePoint tools for agents**, or with `agentTools: false` in `~/.pu/agent-settings.yaml`. It applies the next time an agent starts. A `pu mcp` you added to an agent yourself stays on: turn that off in the agent's own settings.
- **A sandboxed Codex has them too.** The sandbox limits the commands Codex runs, not its MCP servers, so these tools work outside it. Codex asks you before a call that can delete something, type into a terminal, use the browser, or change triggers, projects, commit checks, saved prompts and agents, your own tools, or your mesh and its machines. It doesn't ask before it starts or messages an agent, and an agent it starts has its own settings, not this one's sandbox. With approvals set to never, it doesn't ask at all. To limit an agent, give it a [role](roles.md).
- **If you added `pu mcp` yourself**, keep it for use outside PurePoint. For an agent that has the tools, your copy offers none, so nothing is there twice. Codex needs the `env_vars` below for that. What only you may do stays with you there too: through these tools, a model can't answer a question that is for you, approve a role, let a phone or a machine in, or change what agents may do with your apps. A model that also has a shell on this computer isn't held by that: see [what this can't stop](../reference/person-only-questions.md#6-what-this-cant-stop).
- **pi** needs version 0.99 or later.
- **Claude Code on a computer whose organization sets its MCP servers** (`managed-mcp.json`) takes no others, so it goes without these tools and uses the `pu` commands.
- **OpenCode in a terminal** needs version 2 or later. PurePoint starts a server for each agent, instead of the background service that all OpenCode terminals would share. If you start OpenCode with `--server` or `--standalone`, PurePoint leaves that as it is, and the agent goes without these tools.
- **Gemini in a terminal** goes without them if the computer has a `system-defaults.json` for Gemini, which PurePoint leaves alone. Gemini starts no MCP servers in a folder you haven't told it to trust.
- **An agent whose command you changed to a wrapper** goes without them in a terminal, because the wrapper may not pass them on.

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

**Agents**

| Tool | What it does |
|---|---|
| `agent_list` | Agents, with their state, in this project on every machine |
| `agent_read` | What agents said, and the question or approval they wait on |
| `agent_spawn` | Start an agent, in a new worktree unless told otherwise |
| `agent_send` | Message an agent, now, into its turn or after it |
| `agent_wait` | Wait until one of several agents, messages or starts is done |
| `agent_respond` | Answer another agent's approval or questions |
| `agent_interrupt` | Stop an agent's turn |
| `agent_suspend`, `agent_resume` | Stop an agent's process, and start it again |
| `agent_end` | End an agent. Its worktree and branch stay |
| `agent_configure` | See or change a chat's model, mode, effort and settings. Of its own, only model and effort |
| `agent_fork` | Copy a chat into a new agent |
| `agent_rewind` | Take a chat back to before a message, or undo that |
| `agent_keys` | Type in an agent's terminal |
| `swarm_run` | Start a saved swarm |

**Worktrees and places**

| Tool | What it does |
|---|---|
| `worktree_list` | The project's worktrees, the agents in them and, if asked, how much changed in each |
| `worktree_diff` | The files changed in one, uncommitted ones too, or one file's patch |
| `worktree_remove` | Delete one, once the agent has confirmed what would be lost |
| `project_list`, `machine_list` | Your projects and machines, and how busy each machine is |
| `project_change` | Add, clone, publish or remove a project, and choose where its new worktrees go |
| `definition_list` | Saved roles, prompt templates, agents and swarms, and your skills |
| `definition_change` | Save or delete a template, agent, swarm or trigger preset, and settle two skills with one name |
| `role_approve` | Approve a role, while [Never ask me](your-tools.md#never-be-asked) is on |
| `checks_list`, `checks_change` | The project's commit checks, and turning one on or off here |
| `trigger_list`, `trigger_change`, `trigger_report` | [Triggers](concepts.md#trigger) |
| `mesh_show` | Your [mesh](cli-reference.md#mesh): its machines and phones, what each may do, and who waits to join |
| `mesh_change` | Get an invite, join a mesh, let in, turn away, rename or remove a member, make a machine an admin or end that, change access, the hub or an address, or leave |
| `machine_change` | Restart, update or wake a machine, and test or stop a phone's notifications |
| `audit_read` | What agents and your other machines did, and what they were refused |

**Checking work and showing it**

| Tool | What it does |
|---|---|
| `browser_open`, `browser_tabs`, `browser_close` | Pages in PurePoint's browser |
| `browser_snapshot`, `browser_act`, `browser_wait` | Read a page as an outline, and click, type and scroll in it |
| `browser_screenshot`, `browser_console`, `browser_eval` | See it or save a picture of it, read its console, run a script in it |
| `browser_hand_over` | Give a page to you and take it back, or have you sign in to a site |
| `sim_list`, `sim_power` | iOS simulators and Android emulators: start one, turn it off, or hand it to you |
| `sim_snapshot`, `sim_act`, `sim_wait` | Read a screen as an outline, and tap, type and swipe on it |
| `sim_capture`, `sim_logs` | See or film it, and read an app's log |
| `sim_app`, `sim_set` | Install and run apps, and set up what they should cope with |
| `page_show`, `workspace_view`, `workspace_arrange` | Put a page in front of you, and see and arrange your panes and tabs |

**Your own tools**

| Tool | What it does |
|---|---|
| `tool_list` | The tools you added for every agent, and how to use one |
| `tool_change` | Add, change, test, turn off or remove one, bring one in from Claude Code, Codex or OpenCode, or have you sign in to one. It can't see or set a key |

[Those tools](your-tools.md) themselves come through the same server, as `<name>__<tool>`.

A few things differ from the commands of the same name:

- **The project** is the chat's own, else the one of the folder the harness runs in. Tools that list or start take another as `project`.
- **A slow start** isn't waited for. After 45 seconds `agent_spawn` returns `starting` with a `start_id`, which `agent_wait` takes. Repeating a start with the same `start_id` and arguments never starts a second agent, so it is safe after a lost connection.
- **A message is never sent twice.** If its fate is unknown, the answer says so and gives a `message_id`, and `agent_wait` on that says whether it arrived. Agents in a terminal give no receipt: `agent_read` shows what came of it.
- **A [role](roles.md) decides which tools an agent has.** One it doesn't allow isn't listed, and is refused if called.
- **An agent can't end, interrupt, message or wait for itself**, or answer its own requests.
- **Acting on a page or a screen returns what it looks like then**, as an outline, so no second call is needed to see what happened. A long one comes in parts.
- **A picture comes in the answer**, scaled to what models take. A long page comes in up to four.
- **Removing a worktree takes two calls.** The first deletes nothing and says what would go: commits no other branch has, uncommitted files, ignored ones such as a local `.env` (not build output or copies of the project's own), work inside submodules, and the agents in it. If anything there changes before the second, down to a line in a file, nothing is deleted and it is listed again. A branch on the git host stays unless the agent asks for that too, where `pu clean` always deletes it. If someone pushes to it before the second call, it stays as well.
- **What takes longer than 45 seconds goes on without the call**: a simulator that boots, an app that installs, a swarm. The answer says how to check on it.
- **Cancelling a call** stops the waiting. It doesn't stop an agent that started or take back a message.

**Who gets in is yours to say.** Joining a mesh, letting in a machine, a phone or an admin, and approving a role are refused to an agent, and it is told to leave them to you. While [Never ask me](your-tools.md#never-be-asked) is on, an agent that PurePoint started without a role may do them. The answer then says who was let in, and `mesh_show` which agent did it, as Settings › Machines & devices does. Both also say whom you haven't confirmed on this machine yet: until you do, a phone or machine that an agent let in can't answer for you here. Confirming has no tool. The tools never do them for an agent that you started yourself outside PurePoint, with `pu mcp` added to it: PurePoint can't tell what it may do. Nor for one that it, or something typed in a PurePoint terminal, started here. Approving a role takes two calls: the first shows the file and what changed since you approved it.

Some things have no tool. Making a mesh and getting it back show or take the recovery key, so they are yours to do, in the app or with `pu mesh`, and so is choosing how much agents may do. The Git hooks' own commands, stopping the daemon and following an agent's terminal live stay in `pu` too.

If the daemon isn't running, the first call starts it, and the server outlives a daemon restart.

## Versions

It speaks MCP 2026-07-28, 2025-11-25 and 2025-06-18. Checked in December 2026 with Claude Code 2.1.358 and Codex 0.173.0, which use the newest, and OpenCode 2.1.3, which uses 2025-11-25.

## When something is wrong

- **A chat has no PurePoint tools.** If they can't be offered, the chat says why. If the server didn't start, it is marked as failed under MCP in the chat's usage popover. ACP agents such as OpenCode don't report that: ask the agent whether it has `agent_list`. Either way the chat works without them.
- **The harness says the server failed to start.** Run `pu mcp` in a terminal: it should wait silently. Press Ctrl-C to leave. Anything it prints there is the reason.
- **Calls fail with `NO_PROJECT`.** The harness runs in a folder PurePoint has no project for. Run `pu init` there, or name a `project`.
- **`agent_list` doesn't mark the caller with `you`.** PurePoint takes it for you, not for an agent, because the harness starts its servers outside the chat. Have it pass on `PU_RUN_ID`.
