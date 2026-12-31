# What agents may do with the apps on a computer

A tool that uses the apps on a person's computer ([your tools](../guide/your-tools.md)) is held to a level that the person chose, and to rules for single steps, apps and websites:

| Level | What it means |
|---|---|
| `off` | Agents don't have the tool |
| `ask` | Ordinary steps run. The [person is asked](person-only-questions.md) before the first use of an app or a website, and before a step that sends, deletes, pays, publishes or installs |
| `full` | Nothing asks, except where the person's rules say otherwise |

PurePoint settles who is held to what and tells the tool with each call. The tool keeps to it, since only the tool knows what a step does. This page is the contract between the two. Every name here is matched letter by letter.

**thirdhand keeps `site` in the browsers it knows.** In any other a rule about a website isn't sure to hold. On Windows it can't tell where a link leads: a `never` doesn't stop the click, but the page is then neither read nor used. A part of a page from another website goes by that website's rules and by those of the page around it. If nobody can tell whose a part is, any `never` for a website closes it. Telling which website a page is from was tested in real browsers (Safari and Chrome on a Mac, Chrome and Edge on Windows), and how the rules combine on a simulated desktop. A `never` for a website hasn't been tried in a real browser yet. See thirdhand's limits [on a Mac](https://github.com/2witstudios/thirdhand/blob/main/docs/known-limits.md) and [on Windows](https://github.com/2witstudios/thirdhand/blob/main/docs/known-limits-windows.md). **The name of a button** that a person wrote in a rule (HAND-2.9) hasn't been tried in real apps yet: don't rely on such a rule.

## 1. What counts

Each of these is a **layer**, a level with rules, and the strictest layer counts:

- **the machine whose apps they are.** Its level is `off` until the person chooses. A machine that had such a tool before there was a setting starts at `ask`;
- **the agent's role** (`computer:` in [its file](../guide/roles.md));
- **each role above it**: an agent never gets more than the one that started it.

A role that says nothing adds no limit, and neither does one with rules and no `level`. So the machine's layer is the most that any agent gets there, whatever its role says. A role at `off` can have rules: none of them counts until its level is another one.

The machine's layer is settled anew for each call and after each answer of the person, so what they change counts at once. An agent keeps its role as it was when it started, except that [a lower level chosen for it](#when-the-person-allows-less) counts at once.

For an agent on one machine that uses the apps of another, the layer of the **other** machine counts, with the agent's roles from its own.

### A rule

| Field | |
|---|---|
| `answer` | `allow`, `ask` or `never` |
| `what` | What the step does: `see`, `change`, `send`, `delete`, `pay`, `publish`, `install`, `share`, `upload`, `sign_in`, `front` (it needs the front of the screen), `keep` (it saves or creates something on a web page, where other people may see it) or `unclear` (nobody can tell). Left out, the rule is about using the place at all |
| `app` | The system's own name for an app: its bundle ID on the Mac, thirdhand's `key` on Windows. That is a Store app's ID (`Example.Notes_8wekyb3d8bbwe!App`), and for any other program the full path of its `.exe`. An update that puts a program in another folder makes it another app: no rule for the old path holds for it, a `never` neither. Never the name it shows, which any program can choose. Capitals don't matter. At most 2048 characters. `*` is every app without a rule of its own |
| `site` | An exact host in lower case, other letters as `xn--…`, with `:port` if it isn't 443. `*.example.com` is every host under it, and not `example.com` itself. It can't be an ending that strangers share, such as `*.github.io`. An address is written in full: `127.0.0.1`, not `127.1`. `*` is every website without a rule of its own. A rule about one step there leaves what `*` says of the website itself as it is, and the same goes for apps. Without a port, an `allow` holds only on https and its usual port, and an `ask` or `never` on every port, also without encryption. With a port, any answer holds on that port alone, so an unencrypted page is `example.com:80`. Such an `allow` can only be written by hand |
| `control` | One button, by the name the app shows, such as `Send`. Capitals and spaces around it don't matter. Only with a place. It counts for any control of that name the step reaches, by click, key or menu. At most 1000 characters |
| `exactly` | Everything that was filled in, chosen and selected around `control`, as the tool wrote it in its question: `with “Name”: “Bob”, in “New contact”`. An `allow` with `control` needs it, and `what`. `ask` and `never` can't have it. Only from a question, never written by hand. At most 1000 characters (Unicode code points). Compared letter by letter, and never cut or changed |
| `until` | When it ends, in UTC |
| `times` | How often it still counts. Only with `allow`, and not in a role's file |

A rule has `what`, a place, or both, and never `app` and `site` together. With `control`, an `ask` or a `never` can leave out `what`, and then holds whatever the step does. "Only these" is `*` with `never`, and the others with `allow`.

**`keep` was `unclear` once**, so in each layer the stricter counts of what it says of the two. A `never` about `unclear` holds for a Save on a web page too, and an `allow` about `unclear` doesn't allow one. Only a rule about `keep` that is as close or closer lifts what is said of `unclear`: `keep: allow` for one website lifts an `unclear: never` for it and for every website, while `keep: allow` without a place leaves one for that website as it is. For a page on another port, a rule about one website lifts it only if it names that port, while one for every website (`*`) is about every port. A rule about a button lifts nothing, and an `unclear` rule for that very button always holds. In an app's own window nothing is `keep`. A question names the kind it is about, `keep` or `unclear`, and its answer is kept as just that. thirdhand settles all this for itself. PurePoint does it for a tool that isn't told the rules, before it answers for a person who [doesn't want to be asked](person-only-questions.md#a-person-who-doesnt-want-to-be-asked). There a `never` without a place holds everywhere, also where a closer rule allows the same.

**No rule allows every file.** An agent at `ask` asks before it gives a website a file. "Always" then allows the files of one folder for one website: `upload` with that `site`, the window's button as `control`, and `exactly` as a text that holds JSON, `{"folder":"C:\\Photos\\"}`. PurePoint keeps and sends that text as it came, and shows it as "upload files in “C:\Photos\” to shop.example.org". Any other `exactly` is kept too, and shown whole. A rule that allows `upload` without a `control` is refused where it is written. In a role's file it is left out: the role's other rules count, and Settings and `pu role show` name the file and the line.

### How the layers combine

1. Each layer answers from its level and its rules. Of two rules for the same thing in one layer, the stricter counts. The strictest layer counts.
2. If that is **ask**, and an "Always" of the person covers it, it is allowed, whichever layer asked. A **never** stays never.

3. If the person chose [never to be asked](person-only-questions.md#a-person-who-doesnt-want-to-be-asked) on this machine, PurePoint answers what is left of **ask** with a yes, once each time. The tool is told the layers as they are, and asks as ever.

### "Always" and "Never"

The person can answer a question [for good](person-only-questions.md#always-and-never). PurePoint keeps that as a rule on the machine whose apps they are.

- **Always** is kept for the agent's role, or for agents without a role, **and** for the roles that stood above it when the person said it. It counts only while everyone above an agent is among them. So no agent can use another role's Always through a chain that the person never saw. "No role" is one of those too, and an Always for an agent that the person started themselves doesn't count for one that an agent started. An agent started from a terminal inside PurePoint counts as started by an agent, since agents can type there. So does one that another machine started: only a phone counts as the person. An Always never counts for an agent on another machine.
- **Never** counts for that role whoever starts it, and for each agent it starts. Of a question about a button, it is kept without `exactly` and `what`: this button, whatever is filled in and whatever it does. The card calls the two "Always, with these details" and "Never this button".
- A role is its name and the project its file is in. Another project's role of the same name has nothing of it, and neither has another machine's.

## 2. Which tools it is about

An entry that runs a program called `thirdhand` (also inside `env …` or `sh -c "…"`), and any server that names this extension in its capabilities:

```json
{"tools": {}, "extensions": {"dev.purepoint/computer-use": {}}}
```

The name is only a help for a tool that doesn't say so itself yet. PurePoint can't see what a script or a renamed copy starts, and an agent with `configure` can add one. If that server doesn't name the extension either, PurePoint doesn't hold it to the level: it isn't told who calls, so it has to ask in its own window.

So while there is such a tool, Settings › Computer use says that it can't be held to a level yet, and offers only Off and to leave it as it is.

**PurePoint works with thirdhand 0.3.0 and newer.** A server that names the extension, calls itself `thirdhand` in its `serverInfo` and gives an older `version`, or none that can be read, isn't used: its page and the agent's error say to update thirdhand. PurePoint never leaves a rule out or changes one for an older version. Any other tool is left as it is, also one that doesn't name the extension.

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
    "layers": [
      {"who": "machine", "name": "studio", "level": "ask", "rules": [
        {"id": "cr-7k2m9x1a", "site": "bank.example", "answer": "never"}
      ]},
      {"who": "role", "name": "release", "level": "full", "rules": [
        {"id": "release/1", "site": "*", "answer": "never"},
        {"id": "release/2", "site": "github.com", "answer": "allow"},
        {"id": "release/3", "what": "publish", "answer": "ask"}
      ]}
    ],
    "kept": [
      {"id": "cr-9x4p2c7d", "what": "publish", "site": "github.com", "answer": "allow", "until": "2026-12-31T18:00:00Z", "times": 1}
    ]
  }
}
```

- `layers` has the machine first, always, then the agent's role and each role above it, nearest first. An agent without a role has the machine alone. A `level` is `ask` or `full`: a call at `off` never reaches the tool.
- `rules` are as above, each with an `id`, for the log and for `used`. Two different rules never share an `id`. The person's "Never" is one too, in each layer it was said for: the same rule, with the same `id`, may stand in several. A rule in `kept` is never in a layer too.
- `kept` are the person's "Always" that count for this agent now. The tool has nothing to check about who started whom. Left out when there are none.
- A tool can have rules of its own: they are one more layer.
- **If the tool can't read a layer or a rule, it refuses the call.** One it skipped could have been a "never".
- `until` is checked again at the moment of acting.
- `times` is always 1 here, however often the rule still counts: PurePoint lends each call one time, and takes it off the rule before it sends the first request. So nothing can use it twice, not even two copies of the tool at once. Use it for one step, and ask about the next.
- `agent` and `name` say who calls (`name` is left out if the agent has none), and `machine` where it runs. Without `agent`, PurePoint knows of none: it is `pu tool call` in a terminal of the person's, or a machine with an older PurePoint. That is no reason to ask less than `layers` say.
- `job` is what the agent is working on: the turn of its chat, from the person's message to the end of the agent's answer. An "Allow for this job" is good for this `agent` on this `machine` with this `job`, and for nothing else. Without `job`, there is nothing to allow it for: don't offer it.
- When a question has been answered, the same call comes again, with a `caller` of its own: the level and the rules as they are by now. Take that one, not the one before, for every step that isn't done yet. It is still one call. PurePoint lends it nothing new, so of the rules with `times` it brings those that the first request had, and no time more: one that let a step through before the question is used up. If your question had no `requestState`, it brings none of them, and what the call was lent is used up, because you couldn't tell what of it the call has used.

The agent can't write any of it. What it says itself is in `arguments`, wherever it puts it there.

### What it says back

In the `_meta` of its result, the rules that let a step through or stopped it, and how often:

```json
{"dev.purepoint/used": {"cr-9x4p2c7d": 1, "release/2": 2}}
```

PurePoint takes this out before the agent sees the result, and writes it to the audit. It counts once, with the result that ends the call: a reply that asks something ends nothing, and what it names is only for the audit, in case no result comes. A rule with `times` that `used` doesn't name gets its time back, so `{}` means that no rule counted. One it names with something else than a whole number is used up. If the result has no `dev.purepoint/used` at all, or the call ends without a result, also because nobody answered its question, the time it was lent is used up: it may have been.

### When to believe it

Any program can start the tool and write this. The tool takes it only from PurePoint's own daemon, and everything else is `ask`, with a window of the tool's own:

- the process at the other end has PurePoint's code signature. On Windows, where it has none, it is the installed `pu-engine.exe`, and the person said once, in the tool's own window, that PurePoint may answer for them, **and**
- it is the daemon that serves the person's own endpoint (`~/.pu/daemon.sock`, or its pipe on Windows). An agent with a shell can start a second `pu-engine`, which has the same signature, in a folder of its own and choose `full` there.

A call from the daemon without `dev.purepoint/caller` is from a version before this, and is `ask`.

## 4. How long it counts

**For this one request.** `caller` is about the `tools/call` it stands in, and nothing else.

- Never keep it for a later call, also not of the same agent: read it again each time. One connection carries the calls of many agents, several at once.
- Nobody else can send one again. It comes only over the daemon's own connection to the tool, which writes it anew for each call from what it knows itself. An agent never sees it, and there is nothing in it to copy: it is no token, and it proves nothing to a tool that gets it any other way.
- What the tool gives out can come back from another agent: `requestState` of a question that isn't person-only passes through agents. So a state is good only for the `agent`, `machine`, `job`, tool and arguments it was made for, and only once. With any other, refuse it.

### When the person allows less

They lower the level, make a rule with `ask` or `never`, or take back one with `allow`. It counts at once, not from the next call on. Whatever is under way through the tool on that machine ends, whatever it was sent with:

| What is going on | What PurePoint does |
|---|---|
| A step runs | Cancels the call (`notifications/cancelled`) and closes the connection. It also ends the tool's process, if PurePoint started it. The agent hears that the person limited it, and that a part may have been done |
| A question to the person is open | Withdraws the card. A yes that comes later counts for nothing, and the call isn't made again |
| An "Allow for this job" was given | It is gone with the connection |
| The next call | Is refused at `off`, and otherwise comes over a new connection, with the layers as they are now |

**A lower level for a role** does the same, but only to what agents in that role do, and those they started. A role goes by its name and the project its file is in, so agents in another project's role of the same name go on. It counts for what they do on this machine, and for what agents of this machine do on others: there it ends any call of theirs to a tool, since this machine can't tell which ones use the apps. **It doesn't reach an agent that runs on another machine**, though its role came from here: that one keeps the level it started with for the apps there. That machine's own level still limits it.

When a call of an agent on this machine ends that way, its chat says why: "Stopped: the role app-release may do less now", or "Stopped: agents may do less with the apps here now" when the machine's level or a rule changed.

**A "Never" pressed on a card is different.** The call that asked hears the no. Other calls that are already running go on with the rules they came with, also those of the same role. The rule holds from the next call on.

For the tool that means:

- When a call is cancelled, or the connection closes (stdin or a socket), stop **before the next input**: let go of keys and buttons, and start nothing more. If another process of the tool does the work, it stops too.
- An "Allow for this job", and every `requestState`, belongs to the connection it was given on. Forget it when that closes, also in a process that goes on, and never keep it on disk.

Allowing more ends nothing, and neither does an answer to a question. For a role, more counts only for agents that start afterwards. A call keeps the `caller` it came with, until it comes again after the person's answer.

### From another machine

A tool only ever talks to the daemon of its own machine, and takes `layers` from no other. An agent elsewhere reaches it through that daemon. The daemon there sends what the agent's roles say, never what counts by itself, and this one puts its own machine's layer first. So an agent with `full` on another machine gets `ask` on a machine at `ask`, and nothing on one at `off`. The other machine can make it less, never more.

## 5. Who chooses

A phone or tablet can read the level and the rules, and change neither. The one thing it can change is **Never ask me**, since it can say yes to each question anyway. This computer then says since when it is on, and from which device. It has to be one that may answer questions in every project of this computer, on its own connection to it: a computer that relays for it would read them too. No other computer is told them. The same goes for what a chat's header shows: the level of its agent, and the apps it uses now. One that may start agents or terminals here can still read them that way, like anything else this user can.

The person: the app's Settings › Computer use, and on Linux `pu computer` in a terminal outside PurePoint. On a Mac the app [proves](../architecture/daemon-engine.md) that it is the one that asks. On Windows the daemon looks whether it is the installed app, by the place of its program. A terminal is refused on both (`APP_ONLY`): `pu computer` only shows what holds, and makes a rule that says `never` for good, which only takes away. `pu computer never-ask off` works there too, for the same reason. A phone turns **Never ask me** on only once it is [confirmed on this computer](person-only-questions.md#whose-phones-and-machines). On a computer that nobody sits at, Screen Sharing or Remote Desktop shows the app; no phone and no other machine can choose the level there or approve a role. If the app can't prove it, it says so there and on the cards, with the reason, and nothing it is asked to change counts. The app shows the level and the rules, sets the level, turns **Never ask me** on and off, adds an "Ask first" or a "Never" for every agent, and takes back a rule. It also lists the roles, with what comes out for each here, and sets a role's level. The command shows the level and each rule with its ID, sets the level, makes a rule for every agent, and takes back any rule, also an "Always" or a "Never". An agent gets `PERSON_ONLY`, with any role, through its shell, its tools or the socket, and so does anything typed into a terminal inside PurePoint, since agents can type there. No other machine or phone can choose here either, except that a phone can answer a question for good. Each refusal is a line in `pu audit`.

**A role's level** chosen in the app is written into the role's file, which stays the only place that says it. The rest of the file stays as it is, comments too. That choice approves the file as it then is, so it is possible only while the person has approved it as it was: they never approve something else along with it. A built-in role can't be changed. Changed by hand instead, a level counts for agents that start after the person approved the file, also when it is a lower one.

A role's file has the same rules, without `id` and `times`, and with an app's ID for each system. It counts only as the person [approved](../guide/roles.md) it:

```yaml
computer:
  level: full
  rules:
    - {site: "*", answer: never}
    - {site: github.com, answer: allow}
    - {what: publish, answer: ask}
    - {app: {mac: com.tinyspeck.slackmacgap}, answer: never}
```

`app` is `"*"`, or `mac`, `windows` or both. PurePoint sends the ID for the system the call is on. A rule that names an app of the other system alone isn't sent.

**Choosing less ends what runs.** A call that may do less from then on is ended, and the agent hears why. Its chat says so too, except for one limit: when this machine's level is lowered while an agent on another machine uses the apps here, that chat gets no line.

## 6. The audit

Each call of an agent is a line in `pu audit` on the machine whose apps they are, with `trust=` (the lowest level of the layers), the tool, and the rules it went by (`used=cr-9x4p2c7d:1,release/2:2`, at most 20 of them; with `so-far` at the end, no result has settled it: the call asked something, and the line of the request that ends it says these again). It is there also when the call was refused at `off`. What **Never ask me** answered is a line of its own: `op=never_ask`, `on=` the tool, `asked=` its words, `plan=` the lines of a plan, `texts=` how many of them have a longer text behind them (not kept here), and `outcome=allowed`, `never` where a rule said no, or `unanswered` for one that needed the person. These are the only lines that hold a tool's text. Past 300 such calls in a minute, one agent's are counted instead, by tool and level, and so are its answers past 300, by tool and outcome. A call from another machine names the agent and that machine (`peer=`). The machine that the agent runs on has a line of its own for it, without the level, which it doesn't settle.

## 7. What this can't stop

Agents run as the person's own user. One with a shell and full access that sets out to cheat can do what that user account can:

- start the tool itself, or have it in its harness's own MCP settings. The tool then sees that PurePoint isn't asking, and asks in a window of its own;
- have another do it: an agent with `message` can ask one that may do more. A role without it closes this. One without a role can also type `pu tool call` into a terminal of the person's, which has the machine's level. At `ask`, such a terminal has no chat to ask in, so what needs an answer isn't done;
- start a process that the daemon can't trace to it (`cron`, `ssh localhost`, Docker, on a Mac also `launchctl`), which then counts as the person. On a Mac or a Windows PC it still can't choose a level, a rule or a role, or answer a question. **Two ways to that are open there today, and are to be closed next.** It can let a phone or machine into the mesh and confirm it as the person's (`pu mesh approve`, `pu mesh confirm`), and that one then answers. And it can start an agent that counts as the person's own, which may do for them what theirs may while **Never ask me** is on;
- change the file with the level and the rules (`computer.json` beside the daemon's other state), the daemon or the tool, on Windows also the app: it isn't signed there, so a program put in its place counts as it;
- work the app's own window, with any program that may control the screen.

A role with `commands` keeps an agent from the others. What closes them for every agent is a sandbox (ROLE-10).
