# Chat agents

A chat agent is an agent you talk to in a conversation instead of a terminal. PurePoint runs the agent's own program (`claude`, `codex`, `opencode`, `pi` and others) in its structured mode and shows what it says and does: replies, commands and their output, file edits as diffs, plans, and anything it needs your approval for.

The agent stays signed in the way you signed it in, so a chat uses the plan you already have. PurePoint never sees the agent's credentials.

## Start one

The CLI, apps, swarms, and point guard tools open new agents as chats when their installed programs support chat. Automatic selection opens other agents and command spawns in a terminal. On macOS, iPad, and Windows, turn off **Open new agents as chats** in Settings › Agents to use terminals for app spawns.

**New Agent** and the project or worktree’s **+** open a separate workspace. Use the pane’s **New Tab** or the new-tab shortcut to open another chat in that pane. **Split Right** or **Split Below** opens a new pane. The pane controls stay available after the chat opens.

Settings › Agents also lists each agent with what PurePoint found: whether it is installed, its version, whether it is signed in, and whether it opens as a chat. `pu doctor` prints the same list:

```
claude       2.1.333        signed in        chat: yes
codex        not installed  sign-in unknown  chat: untested
opencode     2.1.3          sign-in unknown  chat: yes
```

PurePoint finds this out with quick commands such as `--version`. It does not start a session to check. An agent whose command is set in the project's `.pu/config.yaml` is not run to check: the list only says whether its program is there, until you start that agent.

From the command line:

```bash
pu spawn --root "find the focus bug and fix it"
pu spawn --agent codex --name fix-auth "fix the auth bug"
```

Set an agent’s mode to `terminal` in `.pu/config.yaml` to use its terminal interface by default.

```yaml
agents:
  claude:
    name: claude
    mode: terminal
```

Use `pu spawn --chat` to override a terminal setting for a supported agent. When a requested chat is unavailable, the daemon explains why and refuses the spawn. Use `pu spawn --terminal` for a one-time opt-out. Use `--plan` to start a chat in the agent’s native planning mode.

## Work with one from the command line

```bash
pu read <agent> --json       # structured history, with next_cursor
pu read <agent> --follow     # current conversation and live updates
pu send <agent> "also update the docs" --request-id <new-id> --json
pu wait <agent> --request-id <same-id> --json
pu chat <agent>              # whole conversation and pending requests
pu stop <agent>              # stop the turn; the agent stays
pu doctor                    # which agents are installed, signed in and can chat
```

A chat submission receipt contains `request_id`, `message_id`, `turn_id` and the current delivery state. The daemon assigns the message and planned turn IDs before it sends anything to the agent. The CLI generates a request ID when you omit one. If the connection drops, `--json` reports `status: "unknown"` with the request ID. For automation, generate and keep a unique ID before calling `pu send`. If the reply is lost, look it up with `pu wait --request-id` or repeat the same send with that ID and the identical payload. Both refer to the original submission. A different payload with the same ID receives `REQUEST_CONFLICT`.

`pu wait --turn <turn_id>` also follows the exact submission. Omit both selectors to wait for the agent's current activity. An approval from an earlier turn does not end a wait for a message still queued behind it. If the provider accepts a message into a different turn, its receipt keeps the reserved turn ID and reports the receiving turn as `accepted_turn_id`.

A daemon-held message stays queued over restart. Once dispatch has started, a restart without a recorded outcome leaves the receipt **uncertain**. An agent exit before acknowledgement can also leave **uncertain** delivery. A message that Claude had only queued when its process was stopped goes back to its place in the queue. Check the conversation before intentionally sending a fresh message. Repeating the original request ID remains safe even if the agent previously accepted it.

A message says who sent it. The daemon works that out from the process that sends it, so an agent can't leave its name off or use another's. Chat history includes the agent's ID, name and worktree, and labels CLI, desktop and trigger messages when the source is known. This context is informational. Native prompts receive it as a separate part where the protocol allows. Raw slash commands keep their literal arguments, and commands handled locally may make no model call.

While a supported managed chat is working, **Send** offers follow-up guidance in FIFO order. Codex can join its active turn. Claude Code 2.1.332 or later can accept the input after tools finish or start it on the next turn. Use **Queue for next turn** to wait for the active turn to finish. OpenCode and supported Pi ACP adapters that advertise native steering can accept delivery into their inbox. The receipt reports **Accepted by native inbox** and does not assign a receiving turn. Older Claude versions, Rivet Pi ACP and generic or older ACP sessions use the next-turn queue.

Ordinary `pu send <agent> "message"` offers the same follow-up delivery, including for agent-to-agent coordination. Use `--queue` when a script or a person needs a distinct next turn. Triggers' messages always start a new turn. Plain messages that had to wait for a turn to end go in together, in order, where the agent takes input while it works; otherwise each takes a turn of its own. Use `pu send <agent> "change direction" --steer` or the explicit composer action for steering. Claude's **Interrupt and send next** interrupts a running turn on supported sessions. Claude can finish a tool call that is running before it takes the message, and PurePoint waits for that. Only you can interrupt Claude this way: a steer from an agent, or from a terminal that PurePoint runs, goes in like an ordinary message, also on another of your machines. An agent whose message can't wait stops the turn first, then sends it. An expired expected turn or a known refusal keeps the original queue position. You can look up an uncertain receipt by the same request ID with `pu wait`.

Right after you send a message the turn shows as **starting** until the agent has taken it, then as working. `pu status` also shows when a chat is waiting for a response or idle. `pu send --keys C-c` stops a turn like `pu stop`. Chat sends accept only that control key and submit text even with `--no-enter`.

Stop always ends the turn. If you stop before the agent has taken your message, PurePoint passes the stop on as soon as it has. If the agent has not stopped ten seconds after you asked, PurePoint stops its program and ends the turn; your next message picks the same session back up.

When an agent asks before doing something:

```bash
pu approve <agent>             # allow once
pu approve <agent> --session   # allow for the rest of the session
pu deny <agent> --reason "use the staging bucket"
pu answer <agent> "Blue"       # answer a question it asked
```

An agent whose permission mode asks before every command can be moved to another mode instead, on this machine or another (`--machine`):

```bash
pu mode <agent>                # the modes it offers, the current one marked
pu mode <agent> acceptEdits    # change it
```

`pu wait` exits with a code a script can branch on:

| Exit code | Meaning |
|---|---|
| 0 | The turn finished |
| 1 | The turn failed |
| 2 | The turn was stopped or the queued message was withdrawn |
| 3 | The selected turn is waiting on you |
| 4 | Delivery or the outcome is uncertain |
| 124 | The wait timed out, with the last known receipt in JSON |

`pu wait` also follows a terminal started with a command: see [`pu wait`](cli-reference.md#wait).

`pu attach` and `pu logs` do not apply to a chat agent, because it has no terminal.

## Which agents work

| Agent | How PurePoint talks to it |
|---|---|
| Claude Code | `claude` in its streaming JSON mode |
| Codex | `codex app-server` |
| OpenCode | `opencode acp` |
| pi | `pi --mode rpc` |
| Antigravity | `agy acp` |
| MiniMax Code | `mcode acp` |
| Cursor | `cursor-agent acp` |
| GitHub Copilot | `copilot --acp` |
| Grok Build | `grok agent stdio` |
| Gemini CLI | `gemini --acp` |
| Kimi Code | `kimi acp` |
| Qwen Code | `qwen --acp` |
| Droid | `droid exec --output-format acp-daemon` |
| Kilo Code | `kilo acp` |
| Qoder | `qodercli --acp` |
| Auggie | `auggie --acp` |
| Goose | `goose acp` |
| Kiro | `kiro-cli acp` |
| Cline | `cline --acp` |
| Devin | `devin acp` |
| Mistral Vibe | `vibe-acp` |
| Anything else | Any agent that speaks the Agent Client Protocol (ACP) |

An installed agent from this list appears in PurePoint by itself, with nothing to configure. To start one: `pu spawn --agent gemini "fix the focus bug"`.

How far each has been checked:

- **Claude Code, Codex and OpenCode** have been run in signed-in chat sessions.
- **pi** has been run in whole conversations, with a scripted model in place of a real one.
- **Goose, Kiro, Cline, Devin and Mistral Vibe** have not been run at all. PurePoint follows their documentation.
- **The rest** have only answered PurePoint's opening handshake, signed out. Their conversations follow their documentation, so expect rough edges.

An agent nobody signed in to may sign in when its chat starts. **Antigravity can open your browser** for that.

Of these, only Claude Code, Codex, OpenCode, Gemini CLI, Qwen Code, Kimi Code, Cline and Kilo Code take `--plan` in a chat. PurePoint refuses it for the others.

`vibe-acp` only works as a chat. For Mistral Vibe in a terminal, add an agent with the command `vibe`.

If a chat does not work with one of them, `pu spawn --terminal --agent <name>` opens its own terminal interface. Its opening prompt is passed the way that program takes one, or typed in when it takes none; set `promptFlag` on the agent to choose the flag yourself. After a restart, pi, Copilot and Gemini terminals resume their own conversation; the others have no exact way to, so start them again. `pu read` shows their terminal text.

To add another ACP agent, give it a command that starts its ACP server:

```yaml
agents:
  my-agent:
    name: my-agent
    command: my-agent acp
    driver: acp
    mode: chat
```

Agents added this way have not been tested by PurePoint. Check the agent's own documentation for the command that starts its ACP server.

### pi

pi runs every tool without asking. PurePoint loads a small extension into pi chats, `~/.pu/pi/approvals.ts`, that can make it ask. A chat starts in **Auto**, as pi does, and says so at the top; switch its mode to **Ask** or **Accept edits** to approve its tools. Another pi extension you installed can still change a tool call after you approved it. PurePoint does not change pi's own settings.

Chats need pi 0.99.0 or later; update an older one.

pi signs in for each model provider separately, so there is no **Sign in** button: run `pi` in a terminal and use `/login`, or set the provider's API key.

A chat uses the flags in pi's `command` and `launchArgs`, except those that pick a session or make pi print and exit (`--session`, `--continue`, `--print` and similar). PurePoint opens such an agent in a terminal.

### Start on a model

Set `model` on an agent to open its new chats on a model you choose, using the
name the agent itself accepts (the chat's model picker lists them):

```yaml
agents:
  opencode:
    name: opencode
    model: zai-coding-plan/glm-5.4
```

Each agent keeps its own default, so changing one does not change the others.
A model set in the agent's `command` or `launchArgs` wins over `model` (launch
args win over the command), and a conversation you already have keeps the model
you picked in it; the setting starts new conversations.

What a chat can do depends on the agent, and PurePoint shows only what the agent itself supports. Available models, modes and image upload appear as soon as the agent reports them. The model picker says **Model** until a current model is available.

### Claude Code Artifacts

A Claude Code chat starts with Claude Code Artifacts on, so `/design` and the
`mcp__claude-artifacts__*` tools work in it. To turn Artifacts off, set
`CLAUDE_CODE_ARTIFACT=0` in your shell profile or in the `env` block of Claude
Code's `settings.json`. Codex and OpenCode chats are not affected.

Links to private artifacts open on claude.ai. To open them signed in from
PurePoint's browser, sign in there once on each machine:

1. Run `pu browser show https://claude.ai` from the project.
2. In the browser pane, pass Cloudflare's "Performing security verification"
   check and sign in to your Claude account.

Every project on the machine is then signed in, so later
`claude.ai/…/artifact/…` links open signed in. An agent can't do this step for you: the
security check stops a browser it drives.

## Good to know

- Opening a chat starts its agent in the background without sending a message. The agent's process then keeps running between turns, so commands it left running in the background, watches and session-only scheduled jobs keep going. To free memory, set `chatIdleStopMinutes: <n>` in `.pu/config.yaml`: a chat idle that long that can reopen its session or has never run a turn stops its process and keeps its controls, unless the agent still has processes of its own running. The next message or model or mode change starts the agent again.
- On daemon restart, chats whose processes were running or have held messages recover in staggered starts. The daemon resumes queued messages in order. You can retry a turn interrupted by the restart. If the project changed an agent's launch, its queued messages wait for explicit action.
- Conversations are saved in `.pu/conversations/` and survive a daemon restart. Killing the agent deletes its conversation.
- A long conversation is two files there: `<agent>.json`, the whole conversation as it was at some point, and `<agent>.changes.ndjson` beside it, what changed since, one line per save. They belong together: copy or remove both. A short conversation is only `<agent>.json`. If a save fails, for example on a full disk, it is tried again a few seconds later by itself.
- [Triggers](workflows/triggers.md) run when a turn ends. Their checks run in the agent’s working directory, and their messages wait for the chat to be idle.
- If the agent says something without being asked (a background task finishing, for example), it appears as a turn of its own.
- Every approval can be declined, including for agents that only offer ways to allow. ACP stop reasons are reported in JSON. `max_tokens` and `max_turn_requests` end the turn with a failure and an explanation.
- A long conversation opens with its newest 400 items in the apps. `pu chat <agent>` prints all of it.
- Next to each saved conversation is `<agent>.frames.ndjson`, a record of what PurePoint and the agent sent each other (without the streamed text). It is there for diagnosing a turn that went wrong, is capped at 8 MB, and is deleted with the agent.
- Claude Code keeps the launch args you configured for it (model, permission flags). Codex and ACP agents take their settings from their own config files.

## If a chat does not start

The conversation shows the reason, including what the agent's program printed when it failed.

| You see | Likely cause |
|---|---|
| "could not start the agent" | The agent's program is not installed or not on `PATH` |
| "… is not signed in" | Run the agent once in a terminal and sign in, then send the message again |
| "… has reached its usage limit" | The plan the agent is signed into is used up for now. When the agent says when it resets, the message includes the time |
| A note that the installed version is older than the one chats were tested with | It may still work. Update the agent if a chat misbehaves |
| "The earlier session could not be reopened" | The agent no longer has that session. Your next message starts a new one |

Codex's chat mode needs a recent Codex (`codex app-server`). `pu doctor` says whether yours has it.
