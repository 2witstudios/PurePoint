# What agents may do with the apps on a computer

A tool that uses the apps on a person's computer ([your tools](../guide/your-tools.md)) is held to a level that the person chose:

| Level | What it means |
|---|---|
| `off` | Agents don't have the tool |
| `ask` | Ordinary steps run. The [person is asked](person-only-questions.md) before one that sends, deletes, pays, publishes or installs |
| `full` | Nothing asks |

PurePoint settles the level and tells the tool with each call. The tool keeps to it, since only the tool knows what a step does. This page is the contract between the two. Every name here is matched letter by letter.

## 1. Which level counts

The lowest of:

- **the setting of the machine whose apps they are**, `off` until the person chooses. A machine that had such a tool before there was a setting starts at `ask`;
- **the agent's role** (`computer:` in [its file](../guide/roles.md));
- **the roles of those above it**: an agent never gets more than the one that started it.

A role that says nothing adds no limit. So the machine's setting is the most that any agent gets there, whatever its role says. It is settled anew for each call and after each answer of the person, so a setting that is lowered counts at once. Lowering it also ends what the tool is doing.

For an agent on one machine that uses the apps of another, the setting of the **other** machine counts, with the agent's role from its own.

## 2. Which tools it is about

An entry that runs a program called `thirdhand` (also inside `env …` or `sh -c "…"`), and any server that names this extension in its capabilities:

```json
{"tools": {}, "extensions": {"dev.purepoint/computer-use": {}}}
```

The name is only a help for a tool that doesn't say so itself yet. PurePoint can't see what a script or a renamed copy starts, and an agent with `configure` can add one. If that server doesn't name the extension either, PurePoint doesn't hold it to the level: it isn't told who calls, so it has to ask in its own window.

A new tool of this kind names the extension. No other tool is told who calls.

Such a program has to be added as a server. Added as a program (`pu tool add … --program`), it could neither be told who calls nor ask anyone, so agents don't get it.

## 3. What the tool is told

In the `_meta` of each `tools/call`:

```json
{
  "dev.purepoint/caller": {
    "agent": "ag-1a2b3c4d",
    "name": "Release notes",
    "machine": "studio",
    "job": "turn-…",
    "trust": "ask",
    "within": [{"apps": ["Xcode", "Google Chrome"], "sites": ["appstoreconnect.apple.com"]}]
  }
}
```

- `trust` is `ask` or `full`. A call at `off` never reaches the tool.
- `agent` and `name` say who calls, and `machine` where it runs. Without `agent`, PurePoint knows of none: it is `pu tool call` in a terminal of the person's, or a machine with an older PurePoint. That is no reason to ask less than `trust` says.
- `job` is what the agent is working on: the turn of its chat, from the person's message to the end of the agent's answer. An "Allow for this job" is good for this `agent` on this `machine` with this `job`, and for nothing else. Without `job`, there is nothing to allow it for: offer only `once`.
- `within` are the only apps and sites it may use. **Every** entry has to allow a step: they are the lists of its role and of each role above it. An entry without `apps` allows any app, one without `sites` any site. A site is a host name, and stands for itself, not for its subdomains.
- When the person has answered a question, the same call comes again with a `caller` of its own. Take that one, not the one before.

The agent can't write any of it. What it says itself is in `arguments`, wherever it puts it there.

### When to believe it

Any program can start the tool and write this. The tool takes it only from PurePoint's own daemon, and everything else is `ask`, with a window of the tool's own:

- the process at the other end has PurePoint's code signature, **and**
- it is the daemon that serves the person's own endpoint (`~/.pu/daemon.sock`, or its pipe on Windows). An agent with a shell can start a second `pu-engine`, which has the same signature, in a folder of its own and choose `full` there.

A call from the daemon without `dev.purepoint/caller` is from a version before this, and is `ask`.

## 4. How long it counts

**For this one request.** `caller` is about the `tools/call` it stands in, and nothing else.

- Never keep it for a later call, also not of the same agent: read it again each time. One connection carries the calls of many agents, several at once.
- Nobody else can send one again. It comes only over the daemon's own connection to the tool, which writes it anew for each call from what it knows itself. An agent never sees it, and there is nothing in it to copy: it is no token, and it proves nothing to a tool that gets it any other way.
- What the tool gives out can come back from another agent: `requestState` of a question that isn't person-only passes through agents. So a state is good only for the `agent`, `machine`, `job`, tool and arguments it was made for, and only once. With any other, refuse it.

### When the person lowers the level

It counts at once, not from the next call on. Whatever is under way through the tool on that machine ends, at any level it was sent with:

| What is going on | What PurePoint does |
|---|---|
| A step runs | Cancels the call (`notifications/cancelled`) and closes the connection. It also ends the tool's process, if PurePoint started it. The agent hears that the person lowered it, and that a part may have been done |
| A question to the person is open | Withdraws the card. A yes that comes later counts for nothing, and the call isn't made again |
| An "Allow for this job" was given | It is gone with the connection |
| The next call | Is refused at `off`, and otherwise comes over a new connection, with the level as it is now |

For the tool that means:

- When a call is cancelled, or the connection closes (stdin or a socket), stop **before the next input**: let go of keys and buttons, and start nothing more. If another process of the tool does the work, it stops too.
- An "Allow for this job", and every `requestState`, belongs to the connection it was given on. Forget it when that closes, also in a process that goes on, and never keep it on disk.

Raising the level ends nothing. A call keeps the `trust` it came with, until it comes again after the person's answer.

### From another machine

A tool only ever talks to the daemon of its own machine, and takes `trust` from no other. An agent elsewhere reaches it through that daemon. The daemon there sends what the agent's roles allow, never a level that counts by itself, and this one takes the lowest of that and its own machine's setting. So an agent with `full` on another machine gets `ask` on a machine at `ask`, and nothing on one at `off`. The other machine can make it less, never more.

## 5. Who chooses

The person: `pu computer`, in a terminal outside PurePoint. An agent gets `PERSON_ONLY`, with any role, through its shell, its tools or the socket, and so does anything typed into a terminal inside PurePoint, since agents can type there. No other machine or phone can choose it either. Each refusal is a line in `pu audit`. A role's file counts only as the person [approved](../guide/roles.md) it.

## 6. The audit

Each call of an agent is a line in `pu audit` on the machine whose apps they are, with `trust=` and the tool, also when it was refused at `off`. Past 300 such calls in a minute, one agent's are counted instead, by tool and level. A call from another machine names the agent and that machine (`peer=`). The machine that the agent runs on has a line of its own for it, without the level, which it doesn't settle.

## 7. What this can't stop

Agents run as the person's own user. One with a shell and full access that sets out to cheat can do what that user account can:

- start the tool itself, or have it in its harness's own MCP settings. The tool then sees that PurePoint isn't asking, and asks in a window of its own;
- have another do it: an agent with `message` can ask one that may do more, and one with `terminal_input` can type `pu tool call` into a terminal of the person's, which has the machine's level. At `ask`, such a terminal has no chat to ask in, so what needs an answer isn't done. A role without these two closes this;
- start a process that the daemon can't trace to it (`launchctl`, `cron`, `ssh localhost`, Docker), which then counts as the person;
- change the file of the setting (`computer.json` beside the daemon's other state), the daemon or the tool.

A role with `commands` keeps an agent from the others. What closes them for every agent is a sandbox (ROLE-10).
