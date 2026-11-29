# Chat agents

A chat agent is an agent you talk to in a conversation instead of a terminal. PurePoint runs the agent's own program (`claude`, `codex`, `opencode` and others) in its structured mode and shows what it says and does: replies, commands and their output, file edits as diffs, plans, and anything it needs your approval for.

The agent stays signed in the way you signed it in, so a chat uses the plan you already have. PurePoint never sees the agent's credentials.

## Start one

In the macOS, iPad and Windows apps, new Claude Code, Codex and OpenCode agents open as chats. To get terminals instead, turn off **Open new agents as chats** in Settings › Agents (macOS and iPad).

From the command line:

```bash
pu spawn --chat --root "find the focus bug and fix it"
pu spawn --chat --agent codex --name fix-auth "fix the auth bug"
```

To make chat the default for an agent in one project, set its mode in `.pu/config.yaml`:

```yaml
agents:
  claude:
    name: claude
    mode: chat
```

`pu spawn --terminal` overrides that for one spawn.

## Work with one from the command line

```bash
pu chat <agent>              # the conversation, and anything it is waiting on
pu read <agent> --follow     # keep printing as it works
pu send <agent> "also update the docs"
pu wait <agent>              # block until the turn ends or it needs you
pu stop <agent>              # stop the turn; the agent stays
```

When an agent asks before doing something:

```bash
pu approve <agent>             # allow once
pu approve <agent> --session   # allow for the rest of the session
pu deny <agent> --reason "use the staging bucket"
pu answer <agent> "Blue"       # answer a question it asked
```

`pu wait` exits with a code a script can branch on:

| Exit code | Meaning |
|---|---|
| 0 | The turn finished |
| 1 | The turn failed |
| 2 | The turn was stopped |
| 3 | The agent is waiting on you |
| 124 | Timed out; it is still working |

`pu attach` and `pu logs` do not apply to a chat agent, because it has no terminal.

## Which agents work

| Agent | How PurePoint talks to it |
|---|---|
| Claude Code | `claude` in its streaming JSON mode |
| Codex | `codex app-server` |
| OpenCode | `opencode acp` |
| Anything else | Any agent that speaks the Agent Client Protocol (ACP) |

Claude Code and OpenCode have been run this way end to end. Codex's sign-in-free handshake has been run; a signed-in Codex chat has not been tested yet.

To add another ACP agent, give it a command that starts its ACP server. For example, Gemini:

```yaml
agents:
  gemini:
    name: gemini
    command: gemini --experimental-acp
    driver: acp
    mode: chat
```

Agents added this way have not been tested by PurePoint. Check the agent's own documentation for the command that starts its ACP server.

What a chat can do depends on the agent, and PurePoint shows only what the agent itself supports. For example, an agent that cannot reopen an earlier session is kept running rather than stopped when idle; if its program does exit, your next message starts a new session.

## Good to know

- A chat agent's program only runs while there is something to do. It starts with your first message and, for agents that can reopen a session, is stopped after 15 idle minutes. Your next message reopens the same session.
- Conversations are saved in `.pu/conversations/` and survive a daemon restart. Killing the agent deletes its conversation.
- Messages you send while the agent is working are queued and run one at a time.
- Claude Code keeps the launch args you configured for it (model, permission flags). Codex and ACP agents take their settings from their own config files.

## If a chat does not start

The conversation shows the reason, including what the agent's program printed when it failed.

| You see | Likely cause |
|---|---|
| "could not start the agent" | The agent's program is not installed or not on `PATH` |
| A sign-in or 401 error | The agent is not signed in. Run it once in a terminal and sign in |
| "has no chat driver" | The agent type is not one PurePoint can drive. Add `driver: acp` with an ACP command, or spawn it with `--terminal` |
| "The earlier session could not be reopened" | The agent no longer has that session. Your next message starts a new one |

Codex's chat mode needs a recent Codex (`codex app-server`). If your version lacks it, use `--terminal`.
