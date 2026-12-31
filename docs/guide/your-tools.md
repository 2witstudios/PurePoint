# Your own tools

Add an MCP server or a program to PurePoint once, and every agent with [PurePoint's tools](mcp.md) can use it: in whichever harness, and on every machine in your mesh. The machine you add it on keeps it and runs it.

They come beside [PurePoint's own tools](mcp.md), through the same `pu mcp`. The servers you set up in a harness itself stay as they are.

## Add one

In the app, open **Agents & skills** (the book beside the Settings gear), then **New › Tool**. Or in a terminal:

```sh
pu tool add linear --url https://mcp.linear.app/mcp          # a server on the web
pu tool add memory -- npx -y @modelcontextprotocol/server-memory   # a server started here
pu tool add ffmpeg --program -- ffmpeg                       # any program
```

A **program** needs no MCP: agents get one tool that runs it with the arguments they give, in the folder they work in.

You can also ask an agent to add one. It can name the keys a tool needs, but not see or set them: you give their values. Once a tool has a key, an agent can't change what runs with it, since that decides where the key goes; it asks you to.

**Bring in what you have.** **New › Bring in tools**, or `pu tool import`, lists the servers that Claude Code, Codex and OpenCode have on a machine, and copies the ones you choose, with their keys. Their own settings aren't changed. A chat whose harness already has the same server doesn't get it twice.

A new tool reaches chats that are already open, usually within seconds. It takes effect in a harness when that harness looks at its tools again: some do at once, others with the next session.

## Keys and sign-ins

- **Keys.** Name the environment variables (`--env API_KEY`) or, for a server on the web, the headers (`--header Authorization`) it needs, and give each a value. `${NAME}` in an argument, address or folder stands for one too. On a Mac, thirdhand's `app-store` (`/Applications/thirdhand.app/Contents/Helpers/app-store.app/Contents/MacOS/app-store`) gets its values another way, since its key reaches every app of your team: PurePoint checks that the program that runs is really thirdhand's and only then hands them over, never in its environment, where your other programs could read them.
- **Sign in.** If a server on the web asks for it, choose **Sign in** on the tool's page, or run `pu tool sign-in linear`. Your browser opens. You can do this from any of your computers. The sign-in is renewed by itself where the service allows that; when it ends for good, the tool says so. It is good only for the address you signed in at: change the address, and you sign in again. Only you can sign in, not an agent.

- **A key stays with what the tool runs.** Once a key is saved, or a command for it, only you can change what the tool runs and keep it, since that decides where the key goes. That holds with **Never ask me** on too. Change it in the app. A terminal inside PurePoint is refused, because agents can type there, and so is any terminal on a Mac or a Windows PC, unless you give every value again (`pu tool change mail --env API_KEY -- mail2`). A tool without saved keys is as free to change as before.
- **Answers come without them.** PurePoint puts `[saved value of API_KEY, not shown]` where a server or program says a value back: in results, progress, questions and what it says of its tools. It does so with every value of six characters or more, except a folder or file on the machine, a plain web address such as `https://github.com`, and a few plain settings with exactly these names: `REGION`, `AWS_REGION`, `AWS_DEFAULT_REGION`, `LANG`, `LANGUAGE`, `LC_ALL`, `LOCALE`, `TZ`, `TIMEZONE`, `LOG_LEVEL`, `RUST_LOG`, `NODE_ENV`, `ENVIRONMENT` and `PYTHONIOENCODING`, if the value looks like one, such as `eu-west-1`. A server that writes a key another way, say with spaces, still gets it through. If agents have to read another setting, put it in the arguments, not in a variable.
- **A program gets what the agent passes it,** and runs in the agent's folder. PurePoint takes your keys out of what it prints, but can't see what it does with them: give a key only to a program that does nothing else with it. One like `sh`, a script in a project, or one in the folder the agent works in (`python3 send.py`) does whatever the agent wants: its page and `pu tool show` then say **Agents can change what this runs, so they can get at this key.**
- **Keys from a password manager.** On the tool's page, **Use a command…** beside a saved key has PurePoint run a command each time the tool starts, and use the one line that it prints: `pass show mail/key`, or `cat` and the path of a file that only you can read. PurePoint then keeps no value of that key, and deletes the one it had. In a terminal it is `pu tool fetch mail API_KEY -- pass show mail/key`, and that is the way on a Linux server; on a Mac or a Windows PC only the app can do it. Some rules:
  - Only you can choose the command, on the machine that runs the tool, and it belongs to what the tool runs now.
  - No shell reads it, but `~/` at the start of an argument is your home folder. It has 30 seconds, and it can't ask you anything in a terminal. If it fails, the tool doesn't start and says so. It doesn't say what the command printed.
  - A key that is part of a web address needs a value of its own.
  - 1Password's `op` isn't taken yet: we don't know whether your yes to PurePoint would also count for agents.
  - It keeps the key out of PurePoint's files, not from your agents: one that may run commands on that machine can run this one too. They can also read the command itself, so never write a key in it.

Values and sign-ins stay on the machine that runs the tool, in a file only your user can read. No answer from PurePoint has them, so no agent is shown one, and neither are you: you can only replace them. Agents do run as your user, though. This keeps keys out of chats and files that are shared; it doesn't stop a program that goes looking for them.

## Where it runs

A server on the web is added to your mesh's hub, and anything else to the machine you are on, unless you choose another. Agents elsewhere call it there, so the tool needs to be set up on one machine only.

- **The same tool on several machines** is one tool to an agent: its own machine's, else the hub's.
- **A tool that uses its machine's own apps, devices or files** is another tool on each. Tick **It uses apps or files on …** (`--bound`), and agents elsewhere see it as `desk-on-mini`.
- **A machine that is out of reach** keeps its tools in the list. A call says which machine can't be reached.
- **Access.** Any machine or device that may start agents on a machine can use, add and change the tools there: it could do the same through an agent.

## What agents see

A tool's own tools are named `<name>__<tool>`, such as `linear__search_issues`. A program is `<name>__run`.

- **Guide.** Markdown that tells agents how to use the tool well. They see its first paragraph, or its `description` field, with each tool, and read the rest when they need it.
- **A question from a server** comes to you in the chat, as a card. So does a page it wants you to open. Some questions are yours alone: the card says what will happen, in which app and on which machine, and only you can answer it, here or on your phone. If it brings a list of all that the tool will do, scroll to its end: only then can you allow it. No answer in 10 minutes is a no. If the agent stops waiting before that, the card goes, what it asked about isn't done, and the chat says so. A Gemini chat does that 10 minutes after its call began, also when other steps came before the question. If the agent then asks the same again, the card is back for 5 minutes, without another notification. After that it isn't asked any more, and the agent hears that nobody answered, until you write in that chat or answer something there.
- **Time limit.** A call stops after 5 minutes unless you say otherwise, up to an hour.
- **Each chat gets its own copy** (`--per-chat`) is for a server that remembers what a chat did, such as a browser. Otherwise one copy serves every chat. It starts when it is first needed and stops when it has been idle for a while.
- **[Roles](roles.md).** A role with `commands` has none of your tools unless its `tools` names them. A role without has them all.
- **A sandboxed Codex chat** has them too. They work outside its sandbox. Codex asks you before it uses one, unless the tool says that it only reads, or that it deletes nothing and stays on this computer.

## Apps on your computer

A tool such as thirdhand uses the apps on your computer. You choose how much agents may do with it, for each computer, in **Settings › Computer use**:

- **Off**: agents can't use the apps on that computer.
- **Ask me first**: agents ask you before they use an app or website for the first time, and before they send, delete, pay, publish or install anything.
- **Full**: agents use your apps for anything, without asking you, except where your rules say otherwise.

PurePoint works with thirdhand 0.3.0 and newer. With an older one that takes a level, the tool's page says to update thirdhand, and agents can't use it until then.

The first thirdhand can't be held to a level. PurePoint then says so and offers only Off, or On as it is now: what agents ask you first is up to thirdhand, and your rules don't count for it. Once a thirdhand is there that can be held to one, **On, as it is now** is **Ask me first**.

On a Mac, thirdhand's questions come in the agent's chat, on any of your devices, so nobody has to be at the Mac. That takes thirdhand in Applications, with the tool entry `/Applications/thirdhand.app/Contents/MacOS/thirdhand mcp` (one you built or keep elsewhere asks as it did before), and PurePoint's app there: it tells thirdhand which program is PurePoint. If the app didn't start PurePoint's service itself, as after `pu daemon start` or on a Mac that runs without the app, thirdhand asks on that Mac's screen for a minute instead. The chat then says so, and why.

**On Windows, its questions come in the chat from thirdhand 0.3.3 on, once you allow it.** The first time an agent uses it, thirdhand asks you in a window on that PC whether PurePoint may answer for you from now on. After your yes, it works as on a Mac: the level, your rules and **Never ask me** count, and you answer in the chat, on any of your devices. That takes the tool entry with the path of the installed thirdhand, as below, and PurePoint in its usual folder, `%LOCALAPPDATA%\PurePoint`. If you installed it in another folder, thirdhand goes on asking in its own window. Until you allowed it, and with an older thirdhand, only limits count: **Off**, **Ask me first**, and your **Ask first** and **Never** rules. thirdhand then asks in its own window on that PC, also with **Full** or with **Never ask me** on in PurePoint, and each yes is for one time only.

**To set thirdhand up on a PC:**

1. [Install thirdhand](https://github.com/2witstudios/thirdhand#readme) with its line for PowerShell. It goes into `%LOCALAPPDATA%\Programs\thirdhand`.
2. In PurePoint, open **Agents & skills**, then **New › Tool**, and choose the kind **MCP server (command)**. As the command, paste what stands after `--` in the installer's line that begins with “To give it to Claude Code”: the program's path in quotes, then `mcp`.
3. In **Settings › Computer use**, look at the level. If it says **Off**, agents don't get its tools: choose **Ask me first**.

**While thirdhand still asks in its own window on the PC**, your iPhone or iPad can answer too, once you connect it. On the PC, open thirdhand's settings: click its icon beside the clock, which Windows may keep under the arrow there, or run `& "$env:LOCALAPPDATA\Programs\thirdhand\thirdhand.exe" settings` in PowerShell. Press **Connect a phone**. On the iPhone, open **Devices** and choose the PC under **Answer its questions here**. On an iPad, that is in **Settings › Machines & devices**, on the PC's page. There, choose **Connect**: your phone or iPad shows a code of four groups. The PC then asks for one after another. Press the one that stands on your device, or **None of these** if it isn't there. When an agent then needs your leave there, its chat has **Read the Question**. Read it to the end, and allow it with Face ID, Touch ID or your passcode. The device has to have a passcode, and it has to reach the PC itself while you connect it. When thirdhand ends on the PC, it forgets the phone, and you connect it again. A phone can't answer with a thirdhand that has no **Connect a phone** in its settings.

You choose the level in the app. On Linux, which has no app, do it in a terminal outside PurePoint. On a Mac or a Windows PC, a terminal is refused, because an agent can start a program that looks as if you had: there, `pu computer` shows the level, and only what takes away works, `pu computer rule never …` without `--until` and `pu computer never-ask off`.

```sh
pu computer                  # what it is now
pu computer ask              # agents ask you before they use an app or website for the first time,
                             # and before they send, delete, pay, publish or install anything
pu computer full             # nothing asks, except where your rules say otherwise
pu computer off              # agents don't have the tool
```

It is off until you switch it on. If you had the tool before there was this choice, it is at `ask`. Only you can change it, and only on that computer. A [role](roles.md#the-apps-on-your-computer) can allow less; you choose its level on the same page. An agent never gets more than the one that started it.

A chat shows the level of its agent beside its status; click it to read what it means and why the agent has it. While the agent uses an app, a line under the header says which one and on which computer. You see both on the computer the agent runs on, and on a phone or tablet that may answer your agents' questions, while it is connected to that computer itself and not through another one.

A tool that can be held to a level asks at `ask` in the agent's chat, and only you can answer it. An agent in a terminal has no such chat: the answer is no, and it is told why. Use a chat for work that needs your yes. Some questions can be answered for good: **Always** or **Never**. For a button, **Always** is about that button with exactly what is filled in, and **Never** about the button whatever is filled in. The card says what each would be about and which agents it counts for. If a card on a Mac has no buttons and says that the Mac can't tell that it's PurePoint that answers, answer on your phone, or quit PurePoint and open it again. You get these two buttons in the app on the computer that has the apps, and on your phone.

### Who can add and change tools

A tool runs as every agent that calls it. So a phone or another machine can add, change or turn on a tool on a computer only once you [confirmed it there](cli-reference.md): `pu mesh confirm`, or Settings › Machines & devices. The same goes for an agent or a PurePoint terminal that such a phone or machine started or told something. Turning a tool off and removing it work as before.

PurePoint doesn't know who added the tools from before that. After updating from v0.21, look through the list on each computer and remove what you don't know.

### Never be asked

If you want agents to work without you, turn on **Never ask me** in Settings › Computer use. Agents then send, pay, publish and submit without asking you, with all your tools on that computer and not only those that use apps. It is off until you turn it on, and it asks you once whether you mean it. You can also do it on your phone (Devices) or iPad (Settings › Machines & devices), while it is connected to that computer itself. The first time, [confirm the phone](cli-reference.md) on that computer: the list is beside the switch, and under Settings › Machines & devices. Beside the switch you see since when it is on, and from which phone or tablet it was turned on. On Linux there is `pu computer never-ask on`.

- What a role may not do still doesn't happen. **Ask first** means yes while it is on. What you said **Never** to doesn't happen either where the tool says what its question is about. Where it doesn't, as with an older thirdhand, PurePoint can't tell that one of your rules is about it.
- A question that needs you, such as a form to fill in or a page to sign in on, comes back to the agent at once as not answered, with the reason, so it can go on with something else. A question that was open before you turned it on can still wait for you in a chat.
- It answers what tools ask. What an agent itself asks in its chat, such as whether it may run a command, goes by that chat's permissions.
- An agent without a role may then also have this computer join a mesh, let in machines and phones, make a machine an admin, and approve roles. **What it let in stays when you turn this off.** Settings › Machines & devices says **By an agent** in its list on that computer, and says which agent it was and when, so that you can take it out again. Making a mesh, and whatever takes its recovery key, stays with you.
- If PurePoint has no note of who started an agent or told it something, or lost it, that agent can't act for you. Settings › Computer use then asks **Which of these are yours?** Nothing comes up by itself, and your agents go on meanwhile.
- Only you choose how much agents may do with your apps, take back a rule, turn this on or off, and say which phones, machines and agents are yours.
- Turning it off counts at once. The header of each chat says **Never asks** while it is on, and `pu audit` has the questions that it answered.

### Rules of your own

You can also make rules yourself, for every agent on that computer. They count for a tool that can be held to a level, so not for an older thirdhand. A **Never** also counts while **Never ask me** is on, where a tool says what its question is about. **Add a rule…** on the same page has **Ask first** and **Never**, for a step or an app. In a terminal:

```sh
pu computer rule never delete             # nobody deletes anything
pu computer rule ask --app Slack          # ask before using Slack at all
pu computer rule allow send --app Mail --until 2026-12-31T18:00:00Z
pu computer                               # the level, and each rule with its ID
pu computer remove cr-7k2m9x1a            # take one back, also an Always or a Never
```

The stricter of two rules counts. A rule can name a website too (`--site github.com`). It holds in the browsers thirdhand knows, and isn't sure to in any other. It is for exactly that website: `*.github.com` is every one under it, such as `gist.github.com`, and not `github.com` itself. On Windows a **Never** doesn't stop a click on a link that leads there, but the page is then neither read nor used. Telling which website a page is from was tested in real browsers (Safari and Chrome on a Mac, Chrome and Edge on Windows), and the rules in a simulation. A **Never** for a website hasn't been tried in a real browser yet. See thirdhand's limits [on a Mac](https://github.com/2witstudios/thirdhand/blob/main/docs/known-limits.md) and [on Windows](https://github.com/2witstudios/thirdhand/blob/main/docs/known-limits-windows.md).

A rule can also name a single button (`--button Send`), which can only be `ask` or `never`. That hasn't been tried in real apps yet, so don't rely on it.

`pu audit` lists each call with what was allowed. [What this can't stop](../reference/computer-trust.md#7-what-this-cant-stop) says where it ends.

## Manage them

The Tools section lists them by machine. Each says what it runs, where, who added it, what tools it has, and what it is waiting for. Turning one off keeps it, with its keys. Removing it forgets those too; the program itself stays.

```sh
pu tool list                 # on every machine
pu tool show linear          # with its guide and tools
pu tool change linear --guide linear.md
pu tool off linear           # and: on, remove
pu tool try linear           # start it again and see whether it works
pu tool call linear__search_issues '{"query": "login"}'
```

`--machine <name>` before `tool` picks a machine.

## When something is wrong

- **Not working.** The tool's page and `pu tool try <name>` give the reason, with the last lines a server printed. A command is looked up as your login shell would, so one that works only in a terminal with extra set-up needs its full path.
- **Needs a value.** A key has no value yet, and no command that fetches it.
- **A key couldn't be fetched.** Run its command on that machine, in a terminal outside PurePoint, because agents may be able to read one inside it. It has to print the key and nothing else. Then **Check again**.
- **Can't sign in.** Some services only let apps in that were registered with them beforehand. Use a header with a key or token of yours there.
- **An older server** that only speaks HTTP with SSE (an address that often ends in `/sse`) isn't supported. Most services have a newer address beside it.
- **An agent doesn't have a tool that uses your apps.** See `pu computer`.
- **An agent doesn't have a tool you added.** Check that the tool is on, that the agent [has PurePoint's tools](mcp.md#in-purepoint) at all, and that its role allows it. If so, start a new session.
