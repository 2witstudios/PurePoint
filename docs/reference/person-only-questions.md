# Questions only the person can answer

A tool of the person's own (an MCP server, see [your tools](../guide/your-tools.md)) can ask something that no agent may answer. The daemon puts the question in the chat of the agent that called, holds the call, and gives the tool the answer itself. Neither passes through the agent: not its MCP connection, its harness or its shell.

This page is the contract between PurePoint and such a tool. Every name here is matched letter by letter.

## 1. How a tool knows it can ask

PurePoint's client capabilities name the extension `dev.purepoint/person-only`, and beside it `dev.purepoint/person-only-plan` if a question can bring [a whole plan](#a-whole-plan):

```json
{"elicitation": {"form": {}, "url": {}}, "extensions": {
  "dev.purepoint/person-only": {}, "dev.purepoint/person-only-plan": {}}}
```

Without the second, don't send `plan`: an older PurePoint ignores it and shows the question without it. Ask in parts there.

Any client can write that. A tool that acts on the answer also has to know that the client **is** PurePoint, by the code signature of the process at the other end. Without either, it asks in a window of its own.

## 2. How a tool asks

With MCP's own elicitation, in form mode, and one mark in the question's `_meta`:

```json
{
  "resultType": "input_required",
  "requestState": "opaque, and the tool's own",
  "inputRequests": {
    "allow": {
      "method": "elicitation/create",
      "params": {
        "mode": "form",
        "message": "Send “Offer” to ana@example.com?",
        "requestedSchema": {
          "type": "object",
          "properties": {"allow": {"type": "string", "enum": ["once", "job"]}},
          "required": ["allow"]
        },
        "_meta": {"dev.purepoint/person-only": {"app": "Mail"}}
      }
    }
  }
}
```

- `message` is what will happen, in one line of at most 300 characters. Longer text isn't cut: the question is refused, since a person can't agree to what they weren't shown.
- In PurePoint's app for Windows, nothing can be allowed before the first and the last line of `message` have each been in view, in the window in front. The ways to say no work at once.
- `app` is the app it happens in, at most 100 characters. It may be left out.
- The schema has the one field `allow`. Its `enum` is `["once"]`, with `"job"` after it to offer **Allow for this job** too, and `"always"` last to offer [**Always**](#always-and-never).
- The tool doesn't name the machine or itself. PurePoint does, from what it knows.
- Several marked questions in one result are asked one after another. With one of them wrong, none is shown, and the others get `withdrawn`. A result that mixes marked and unmarked ones ends the call.
- After an answer that isn't a yes, nothing more is asked in the same call: the rest get `withdrawn`.
- One call can ask 16 questions at most, also counting those that weren't shown because they were wrong or brought a plan. A question over that isn't shown, and neither are those that come in the same result: they get `limit`, which isn't a no by the person. If the tool asks again after that, the call ends.
- The same question, asked again after a no or after no answer, isn't shown again: the tool gets the same answer at once, until the person writes something in that chat. After a "Never" it is a no there, and no second rule. The same means the same `message`, `app`, `plan` and `texts`, from the same tool and machine.
- A mark that isn't as above is refused too. It never becomes a question that an agent can answer. The mark has `app`, `rule`, `plan` and `texts`, and any other field, in it or in `rule`, makes the question wrong: shown without it, the person would agree to what they don't know. So a new field always comes with a capability of its own, as `plan` does. Look for that before you send it.
- **Refused** means that nobody is asked, and that the tool hears why: [`"dev.purepoint/unanswered": "invalid"`](#3-what-the-tool-gets-back). It is a mistake in the tool, not a no, and the tool can ask again in the same call.

Use `input_required` (2026-07-28). `elicitation/create` in the middle of a call (older versions) works with the same mark, but such a question doesn't say which call it is about, so PurePoint declines it while the server has more than one.

### Always and Never

A question about the apps on the computer can be answered for good. For that it brings `rule`, what the answer would be about, and `"always"` in `enum`. With `rule` alone, the card offers only **Never**. `"always"` without `rule` is refused:

```json
"requestedSchema": {"type": "object", "required": ["allow"], "properties": {
  "allow": {"type": "string", "enum": ["once", "job", "always"]}}},
"_meta": {"dev.purepoint/person-only": {
  "app": "Slack",
  "rule": {"what": "send", "app": "com.tinyspeck.slackmacgap", "app_name": "Slack"}}}
```

- `rule` has `what`, `app`, `site`, `control` and `exactly` as in [a rule](computer-trust.md#a-rule), and nothing else. An `app` that is an ID needs `app_name`, what people call it, and nothing else may have one. The card shows both. A name with characters that nobody sees is refused.
- With `control`, it needs `what` and `exactly` too. "Always" keeps all of it. "Never" keeps the button and its place alone. The buttons then say "Always, with these details" and "Never this button".
- `exactly` is shown whole, as plain text, last in its line. It may have any characters. Line breaks, characters that change the direction of text, and others that nobody sees are shown as marks: `⟨line break⟩`, `⟨U+202E⟩`. Above 1000 characters the question is refused: leave out `"always"` and `exactly` then, and the button can still be refused for good.
- For a page without encryption (`example.com:80`), `"always"` is refused too: anyone on the way could be that website. The card says "example.com, without encryption".
- What the card says about "Always" and "Never" comes from `rule`, in PurePoint's words, with the agents it counts for. The tool's `message` says only what happens this once.
- For a `rule` about a place alone, PurePoint writes the whole question ("Let “Release notes” use github.com?"). The same goes for an app: "Let “Release notes” use “Slack” (com.tinyspeck.slackmacgap)?". Send `"message": ""`: it isn't shown, but MCP needs the field, and PurePoint can't read a question without it.
- PurePoint keeps the rule the moment the person answers. The same call then comes again, and has it in its `dev.purepoint/caller`. The tool keeps nothing.
- Where the question is shown on another machine than the one with the apps, it has neither button. Such a rule is made only at the machine it is for, or on a phone.

### A whole plan

One question can show everything that a tool is about to do, instead of one question for each part. The mark brings `plan`:

```json
"message": "Replace the App Store page of “Example” in 2 languages?",
"requestedSchema": {"type": "object", "required": ["allow"], "properties": {
  "allow": {"type": "string", "enum": ["once"]}}},
"_meta": {"dev.purepoint/person-only": {
  "app": "App Store Connect",
  "plan": ["Replace the description, en-US", "Replace the description, de-DE"],
  "texts": [{"line": 1, "text": "Example keeps your notes.\n\nNew in this version: folders."}]}}
```

- `plan` is a list of 1 to 100 texts, each of 1 to 300 characters, 8,000 characters in all (Unicode code points, counted as they were sent). A text with nothing to see in it counts as empty. With anything else the question is refused. Nothing is cut.
- `message` stays the one sentence above it, with its own limits.
- The card shows all of it as a numbered list, in plain text, headed "What it will do, in the tool's words". PurePoint writes the numbers. Line breaks and characters that nobody sees are shown as marks, as in `exactly`: `⟨line break⟩`, `⟨U+202E⟩`.
- `enum` is `["once"]` and nothing else: a plan is allowed once, never for the job or for good. A `rule` can come with it for **Never**, but not one about a place alone, whose question PurePoint writes itself.
- The heading has the number of lines, on every device: "What it will do, in the tool's words (40)". While there are lines below that haven't been in view, the card says so next to the buttons.
- **Allow once** can be pressed only after the end of the list has been in view, or a screen reader has reached it. The ways to say no work at once.
- `texts` is for what a line can't hold, such as the new description itself. Each of them is about one line of `plan`, and a line without one is fine:
  - `line` counts from 1. Each line has one text at most, and they come in the order of the lines.
  - `text` is 1 to 4,000 characters, 100,000 in all, counted as in `plan`. With anything out of these limits the question is refused, as it is with an empty `texts` or one without `plan`. Nothing is cut: leave out the texts that don't fit.
  - The card has **Show the whole text** under such a line. It opens the text in a frame, since it is somebody's text and not what will be done: in plain text, with its line breaks. Other characters that nobody sees are marks there too, also a carriage return: send line breaks as `\n`.
  - The person can say yes without opening any. So a line says what will be done by itself.
  - `dev.purepoint/person-only-plan` stands for `texts` too. Every PurePoint that names it can show them.
- An app that can't show a plan doesn't show the question. It says which device has a PurePoint that is too old for it, that it can be updated there, and that the question can be answered on another device that is up to date. It offers only **Don't allow**.
- If the agent's chat is on another machine whose PurePoint can't show a plan, nobody is asked, and the tool gets `"dev.purepoint/unanswered": "plan"`. That isn't a no: ask again in parts, without `plan`.

## 3. What the tool gets back

For `input_required`, the same call again, with the same arguments, the `requestState` as given and:

| The person | `inputResponses.allow` |
|---|---|
| Allow once | `{"action": "accept", "content": {"allow": "once"}, "_meta": {"dev.purepoint/answered-by": "person"}}` |
| Allow for this job | the same with `"job"` |
| Always | the same with `"always"`. If PurePoint couldn't keep the rule, with `"once"` |
| Don't allow, Never | `{"action": "decline", "_meta": {"dev.purepoint/answered-by": "person"}}` |
| didn't answer in 10 minutes, or in 5 when the same is asked again | `{"action": "cancel", "_meta": {"dev.purepoint/unanswered": "timeout"}}` |
| can't answer any more: the turn was stopped | `{"action": "cancel", "_meta": {"dev.purepoint/unanswered": "withdrawn"}}` |
| can't be shown a `plan` where the agent's chat is | `{"action": "cancel", "_meta": {"dev.purepoint/unanswered": "plan"}}` |
| wasn't asked: the question is wrong | `{"action": "cancel", "_meta": {"dev.purepoint/unanswered": "invalid", "dev.purepoint/why": "PurePoint doesn't know the field `steps`"}}` |
| wasn't asked: the call has asked 16 questions | `{"action": "cancel", "_meta": {"dev.purepoint/unanswered": "limit"}}` |
| said never to ask, and the question needs them | `{"action": "cancel", "_meta": {"dev.purepoint/unanswered": "never-ask"}}` |
| can't be asked: the agent has no chat, as in a terminal | `{"action": "cancel", "_meta": {"dev.purepoint/unanswered": "nobody"}}` |

**Only `accept` with `"dev.purepoint/answered-by": "person"` is a yes.** PurePoint takes `_meta` out of every answer that comes from an agent, so an agent can't write that line.

`dev.purepoint/why` is for whoever makes the tool: a sentence that names the field. Don't match its words, which can change.

The tool's side of it:

- `requestState` names the exact step that was asked about and can be used once. If the step would now do something else than the message or the plan said, ask again. A yes to a plan is for these lines, in this order, once.
- Never take an answer to a question that this state doesn't hold: agents can call with `inputResponses` of their own.
- Don't end the wait before 10 minutes, with a plan or without. The time limit of the call doesn't run meanwhile. The person sees when it ends: `Open until: 18:04, for 10 minutes. No answer by then is a no`. If nobody answered and the agent asks the same again, it is open for 5 minutes, and after that the answer comes at once, until the person writes in that chat or answers something there.

If the harness gives up on the call, or the turn is stopped, the tool isn't called again. For `elicitation/create` it gets `notifications/cancelled`.

## 4. What the agent hears

The tool's own result. When the answer wasn't a yes, PurePoint puts a line before it that says so, that it means no, and not to look for another way. For a question that was wrong, the line has the reason.

## 5. Who can answer

The person: in the PurePoint app here, on their phone, or on another of their machines that may answer questions here, once they [confirmed that phone or machine](#whose-phones-and-machines) on this one. On a Mac, the app proves that it is the one that answers ([how](../architecture/daemon-engine.md)). If that fails, the card has no buttons and says why; the person answers on a paired phone, and until then the answer is no. On Windows, the daemon takes the answer from the installed app alone, by the place of its program. On Linux, which has no app, it takes a program that it can't trace to an agent for the person (section 6). Everyone else gets `PERSON_ONLY`, with any role:

- an agent, through `agent_respond`, `pu approve` or the socket, for itself or another agent, here or on another machine;
- anything the daemon started, also a terminal of the person's, because agents can type there;
- PurePoint's tools (`pu mcp`) in a harness that the person started themselves, outside PurePoint: a model calls them, not the person. Everything else they ask for counts as the person's;
- another machine, unless its daemon says that its person is asking. That daemon is taken at its word, so a machine with the grant `conversation_respond` that is confirmed here can answer these questions too: confirm only machines you trust that far.

Each refusal is a line in `pu audit`. `pu approve`, `pu deny` and `pu answer` don't answer these questions for anybody.

Nobody but the person can let a phone or a machine into the mesh either, since a phone answers for them: agents and PurePoint's own terminals get `PERSON_ONLY` for `pu mesh create`, `join`, `approve`, `admin add` and `recover`. [Below](#what-an-agent-may-do-then) is the one case where an agent may.

### Whose phones and machines

A member of the mesh isn't yet the person's: an agent can have let it in, here or on another machine. So each daemon keeps a list of the phones and machines that may speak for the person on this machine (`confirmed.json` in the mesh's folder). A member gets on it when the person lets it in on this machine, or confirms it there. An agent never puts one on it, also while **Never ask me** is on.

- **What needs it:** answering a person-only question here, turning **Never ask me** on, and what another machine says of its person: that they answered a question of a tool that runs here (`asks`), or approved a role (`approved`). If a phone's words come through another machine, both have to be on the list.
- **What doesn't:** everything at this machine itself, turning **Never ask me** off, and what a phone or machine may do by its grants, an agent's own permission questions included.
- **Confirming** is local and the person's alone (`mesh_confirm`): in the app under Settings › Machines & devices, at the switch for **Never ask me** and beside a question that a phone tried to answer, or with `pu mesh confirm` in a terminal outside PurePoint. Agents, triggers and PurePoint's own terminals get `PERSON_ONLY`, always, and no other machine or phone can ask for it.
- **Taking it back** is guarded the same (`mesh_not_mine`, `pu mesh unconfirm`): the member stays in the mesh and may not answer here any more. The person can also say it of one that they never confirmed. Neither is offered beside a question again.
- **It waits.** The list stands in Settings, and `pu mesh status` names them. No window comes up by itself, and nothing else waits for it.
- **Confirming a machine covers its agents,** and whatever others tell them there, a phone that isn't confirmed here included. This daemon sees only that the machine asks, not who told its agents what. So confirm only machines where you trust everybody who can get at the agents.
- It goes by ID. Several at once are confirmed only if no agent of this machine let one of them in, and only while the daemon can read whom agents let in; otherwise singly (`CONFIRM_SINGLY`). An agent on another machine leaves no note here, so the list shows each one's name, kind and ID, and the person can leave one out.
- An entry holds for the member with that certificate. One that is removed goes off the list, and one that joins again with a new key is new. If the list is missing or can't be read, nobody is on it; the next confirming puts a damaged one aside and begins anew. Leaving the mesh neither empties nor resets it.

Who isn't on it gets `NOT_CONFIRMED`, with the machine's name and what to do. The question stays open, and the answer counts right after the confirming. A **Don't allow** counts from everybody who may answer in chats there, confirmed or not: it lets nothing happen. **Never** makes a rule, so it waits for the confirming too. `mesh_status` has the list as `known`, and as `tried` who wanted to answer and wasn't on it. `computer_trust` and `conversation_computer` tell a phone the same as `confirm_first`, so that it shows it instead of buttons that fail.

### A person who doesn't want to be asked

With **Never ask me** on (Settings › Computer use, or their phone), nobody sees a question on the machine the tool runs on. PurePoint answers at once, with what a yes would be, and the tool can't tell the difference:

- **A marked question** gets `once`, never `job` or `always`, so the tool comes back for the next step and nothing is kept. A plan is one yes for the whole of it. The question still has to be right: a wrong one is refused as ever.
- **Any other question** gets `accept` if there is nothing to fill in, or nothing but one box to tick (`boolean`), which gets `true`. One that wants text or a choice, or a page to be opened, gets `cancel` with `"never-ask"`, and the agent hears that it needs the person and what it asked, so that it can go on with something else. It hears that also when a later question got a yes.
- The limit of 16 questions doesn't count these. One call gets at most 1,000 such answers, so that a tool that asks forever ends.
- It says yes to nothing that a role forbids, nor to what a `never` is known to be about. A tool that uses the apps and can be held to the rules settles that [before it asks anything](computer-trust.md#how-the-layers-combine); an older `thirdhand` can't be held to them. No other tool is told the rules, so PurePoint compares the `rule` of its question with them, and gives a `decline` if one says never. **A question without `rule` can't be compared**: say in it what it is about, or a `never` of the person's can't hold for it.
- It works for an agent in a terminal too, which has no chat to ask in.
- Each answer is a line in `pu audit` with `op=never_ask`, the question's words and its plan. Past 300 of one agent in a minute, the rest are counted instead.

Turning it on also answers a marked question that is open. Any other that is open already waits in the agent's chat, and stays there for the person. Turning it off counts for every answer that the tool hasn't been sent yet: such a question is then asked after all.

### What an agent may do then

While it is on, an agent on this machine may also do for the person what lets others in: have the machine join a mesh (`mesh_join`), approve who asks to join (`mesh_approve`, also as an admin), make a machine an admin (`mesh_add_admin`) and approve a role (`role_approve`). The tools for it are `mesh_change` and `role_approve`. It has to have no role, and neither may any agent above it. An agent on another machine can't, nor one that was started from another machine, nor can anything typed into a PurePoint terminal, nor `pu mcp` in a harness that PurePoint didn't start, nor an agent that either of these started.

Nor may anybody be behind it who [isn't confirmed on this machine](#whose-phones-and-machines). So the daemon notes, by agent and by terminal, which phones and machines had a say in it (`had-a-say.json` in the mesh's folder): who sent it a message or a steer, typed into its terminal, answered it, approved its plan, changed its mode, a setting or its name, or added or changed a trigger of its. Who started it is noted there too: the project's own list of agents says it as well, but an agent can change that file, so it isn't asked. Only once, at the first start after the update that brought this, the daemon takes over from those lists who started the agents that were there. An agent it has no note of, such as one that somebody wrote into the list, counts as one that nobody knows who is behind (`PERSON_ONLY`).

- A PurePoint terminal counts like an agent: whoever opened it or typed there since is behind what is asked in it. That goes on to an agent it sends something to, and to an agent or another terminal it starts, also from what is left running after it is closed (on Windows not from a plain shell, one that belongs to no project). Nobody from elsewhere is behind a terminal that is no PurePoint one, nor behind a `pu mcp` outside PurePoint: they count as the person at this machine.
- One of the person's tools counts too, where its process does any of this to an agent through PurePoint: starts it, sends it a message, types into its terminal, gives it a trigger, or opens a terminal for the agent it runs for. That is so whoever uses the tool: an agent here or on another machine, or somebody in a terminal. Nobody knows who once added the tool, so nobody can confirm it: only the person can do these things then, or an agent that they start anew on this machine (`PERSON_ONLY`). An agent that uses a tool and reads its answer isn't told anything by it, and loses nothing.
- An agent passes that on to one it starts or sends something to. A fork, and a session opened as a new agent, take it over with the conversation, whoever asks for them, and also who started the original: one of an agent that was started on another machine or in a PurePoint terminal does nothing for the person either.
- The note is there before what it is about is delivered. If it can't be written, nothing of an unconfirmed phone or machine is delivered, and no trigger of anybody elsewhere is added. Nor is anything of a tool's while **Never ask me** is on. What a confirmed one says is, and the note is written with the next one.
- It is compared with who is confirmed at that moment, so confirming ends the refusal (`NOT_CONFIRMED`) also for an agent that runs. A phone or machine that left the mesh can't be confirmed: then only an agent can do it that the person starts anew on this machine (`PERSON_ONLY`). All agents from before are unknown if the file is lost or can't be read: `had-a-say-kept.json` beside it says that there was one, so nothing is taken over a second time. One that can't be read is put aside as `had-a-say.damaged.json`. The agent is told that nobody knows who had a say in it.
- **Which of these are yours?** For an agent or a terminal that nobody knows who is behind, the person can say it ([`agents_whose`](ipc-api.md#agentswhose)): in the app under Settings › Computer use and on this machine's page in Machines & devices, or on a phone or tablet that is [confirmed here](#whose-phones-and-machines) and connected directly: on an iPad on the machine's page, on an iPhone under Devices. For a Linux machine that is the only place. No terminal can say that one is theirs, on any system; that one isn't, `pu whose --not-mine` says too, which only takes away. The card is there while there is such a one, lists them, and says whether the note is missing or was lost. It never comes up by itself, also not under **Never ask me**, and no agent waits for it. The agent's refusal says what the person can do and where, and `pu status` has a line. One that they call theirs counts as begun by them here; another stays as it is, and is told that it isn't theirs. That holds until they say otherwise: the same card lists those under “You said that these aren't yours”, with **This One Is Mine**. A phone that isn't confirmed here can say neither. What they say on a phone holds as long as that phone is confirmed. Once it is taken back, removed or replaced, those agents do nothing in the person's place any more, and the card asks about them again, with the name of the phone. If such an agent told another one something meanwhile, that one stops too, and isn't asked about: the person starts it anew. The same goes for the agent itself if they also wrote to it on that phone, or if one that it told something answered it: to say again whose it is wouldn't help, so the card doesn't ask. If the phone is only taken back and still in the mesh, confirming it there again helps all of them. The line in `pu audit` names the phone. Agents can never answer it.
- Nothing the person says on this machine takes off the note who started an agent or told it something.
- Nothing else depends on it, but for what the next paragraph says: messages, answers and starts of an unconfirmed phone or machine go on as before.

**What every agent gets later** can't be noted for one of them: it runs as whichever agent uses it, or is read by it, whoever starts that one. So who isn't confirmed here can't add or change it, whether **Never ask me** is on or off, and neither can an agent or a terminal that they had a say in (`NOT_CONFIRMED`):

- the person's tools: add, change, bring in, switch on;
- the person's skills: add, copy, bring in, change a file in their folder, settle a conflict;
- saved agents, templates, swarms and trigger presets; a check before a commit or push, unless it is switched off; how agents are started (`update_agent_config`, `update_global_agent_settings`). No phone or other machine may change these at all, so here it is about agents and terminals.

Taking one of them away stays open to everybody who may do it, and so does signing a tool in or out. A tool's own process never does what lets others in, whichever agent it runs for: nobody knows who added the tools from before this. So the person looks through the tools they have, once: from now on nobody unconfirmed adds one, but one that was there stays, and a message from it still reaches an agent and can persuade it, though not to let others in.

**What it can't see:** what an agent reads, whoever wrote it: a project's files with the skills and instructions in them, branches, web pages, and what a tool or another machine answers. Nor messages from before the update that brought this, nor who saved an agent, a template or a skill before it. Nor who typed on this machine: a message from a terminal here counts as the person's, also from a model that uses `pu mcp` outside PurePoint. It can't let anybody in itself, but it can ask an agent that may. Nor what a tool's process leaves for later instead of putting it to an agent: a check before a commit, a saved agent, how agents are started. That runs without the note. Nor that a process is a tool's which left it before the daemon saw it there, as any does on Windows that is detached: it counts as the agent that used the tool. A tool runs as the person's own user and could write those files itself, so refusing the request alone wouldn't end it.

These stay with the person, always:

- whatever shows or takes the mesh's recovery key: `mesh_create`, `mesh_recover`, and `mesh_revoke` with the key;
- the limits themselves: the level, taking back a rule, **Never ask me**, and [whose phones and machines](#whose-phones-and-machines) may speak for them.

An approved role can carry a higher `computer:` level than before. The machine's own level and the person's "Never" still hold above it. `role_list` says in `approved_by` which agent approved a role and when, and in `raised_from` the level that the person had approved last, if the role allows more now. Settings › Computer use › Roles and `pu role show` show it, until the person approves that role themselves.

What is let in stays after it is turned off. So the daemon writes down who did it before it signs it (`let-in.json` in the mesh's folder), and lets nobody in when it can't. `mesh_status` has it as `let_in` on that machine, until the member is out, also after the machine left the mesh and came back: Settings › Machines & devices and `pu mesh status` show it. Turning it off also stops an approval that isn't signed yet. Each step is also a line in `pu audit`, with the member's ID or the role's name.

### Across machines

The question is shown where the agent's chat is, whichever machine the tool runs on. The two daemons pass it over the call's own channel, and the daemon beside the chat drops anything that the agent sends there. The tool's machine takes answers only when the other daemon said, as it passed on the call, that it asks its person itself. A daemon that is too old doesn't, and the answer is `nobody`.

## 6. What this can't stop

Agents run as the person's own user. One with a shell and full access that sets out to cheat can do what that user account can:

- start a process that the daemon can't trace to it (`cron`, `ssh localhost`, Docker, on a Mac also `launchctl`), which then counts as the person: on Linux also a service or a timer, on Windows a scheduled task, a service, or any process whose parent has ended. On Linux it can answer. On a Mac or a Windows PC it can't. Nowhere can it say itself that an agent is the person's. On Windows the app isn't signed, so a program that is put in the place of the installed app counts as it. **Still open on all of them, a Mac too,** are two ways round that. It can let in or confirm (`pu mesh confirm`, also over SSH) a phone or a machine of its own, which then answers, and says that an agent is the person's. And it can start a new agent, which counts as started by the person: while **Never ask me** is on, that one may do [what such an agent may](#what-an-agent-may-do-then), whoever had a say in the first one;
- click the card, with any program that may control the screen;
- read this machine's mesh key and act as its daemon towards another;
- change or replace the tool, the daemon or their files. A daemon that was built on this Mac, not delivered with the app, has no signature to go by, and doesn't ask the app for proof. Nor does one on Windows that wasn't installed.

A role with `commands` closes the first and the last two, and keeps the agent from other programs. What closes them for every agent is a sandbox (ROLE-10). See [who is calling](../architecture/daemon-engine.md).

## 7. A question that a phone signs

On Windows a tool can't tell by a signature that the daemon speaks for the person. thirdhand 0.3.3 and later take it from the installed one once the person allowed that in thirdhand's own window, and then ask as in section 2. Before that, and with an older thirdhand, the person's phone can sign the answer, and the tool checks that itself. PurePoint only carries both: it can hold them back, and it can't make a yes. thirdhand's [`docs/questions.md`](https://github.com/2witstudios/thirdhand/blob/main/docs/questions.md), part 7, has the bytes. This is what PurePoint does with them.

- **It names `dev.purepoint/signed-question`** to a tool that says it uses the apps, on a connection that belongs to one chat. An agent in a terminal gets a connection without it.
- **The question** is an `elicitation/create` in an `input_required` result, alone in it, with `dev.thirdhand/question` and `dev.thirdhand/keys` in its `_meta`. It goes to the phone byte for byte. If it is longer than 16,384 bytes, isn't clean base64url, names no key or more than 16, or would have to have a saved value taken out, the tool gets `{"action": "cancel"}` and nobody is asked. In the middle of a call, or on a connection without the extension, it gets the same.
- **No agent gets it**, and "Never ask me" doesn't answer it. It counts towards the 16 of a call.
- **In the chat** stands only that there is a question: which tool asks, on which machine, and where to answer. Its one answer there is "Don't allow", which any of the person's apps can give. The tool gets `{"action": "decline"}`.
- **A yes** comes from a phone, confirmed in PurePoint or not: the signature decides. The daemon checks it first, so that a wrong one leaves the question open. The tool gets `{"action": "accept", "content": {"allow": "once"}, "_meta": {"dev.thirdhand/signed": {"key": "…", "signature": "…"}}}`, without PurePoint's word on who answered.
- **When the tool says that it is over** (`notifications/dev.thirdhand/ended`), the question goes from the chat and the phone, with the reason. The daemon calls the tool once more with `{"action": "cancel", "_meta": {"dev.thirdhand/ended": "…"}}`, with the rules as they are then, and the agent gets that result.
- **After `time`, `stopped` or `locked` the call is over**, whatever comes back. If no result does, the agent hears from PurePoint why the question ended, that nothing was done at that step, and that the steps before it may have been done. It hears the same if the connection goes while the question waits.
- **An answer that the tool refuses** (an error with `"dev.thirdhand/refused": true` in its `data`) doesn't end a question that is still open. The agent hears nothing of it, and its call waits until the tool says that the question is over. If the end came just before the refusal, the daemon tells the tool once that it heard, as above.
- **As long as the question is open the call's time doesn't count**, also while an answer is out: the tool says nothing of one that is wrong. It says `phone` when it took a phone's answer, before the step. The time counts from then on, and nobody is told that the step was done. After 10 minutes and 15 seconds the time counts in any case.
- **When the agent stops waiting**, the tool gets `notifications/cancelled` for the request that brought the question, and for the one that is out, if there is one.
- **A phone is connected at the PC.** The daemon passes `own_tool_phone_connect` on as `dev.thirdhand/connect`, and `own_tool_phones` as `dev.thirdhand/phones`, for the person alone. The tool keeps the phones and forgets them when it ends. PurePoint's word that a phone is connected proves nothing: the tool's own settings on that PC show which are.
- **An agent on another machine:** its daemon says `"signs": true` with the call. The tool's daemon sends it the question as `own_tool_signs`, and gets back what the person said there, with the signature. This counts also if the person hasn't confirmed that machine: the tool checks the signature. When the question is over first, `own_tool_signed` says how.
- **What the phone shows and signs** is in `apps/shared/Signing`, for iPhone and iPad. It reads the question once, shows none that isn't just as the contract has it, and marks what nobody would see. The yes can be pressed once the end of the text was in view. Each signature takes Face ID, Touch ID or the passcode anew. Afterwards the phone asks for the question once more: if it is another one, or doesn't come, the signature is thrown away. A device that may only view the chat can sign too.
- **Its key** is made in the Secure Enclave for each try to connect, for one tool on one PC, and is in no backup. It goes when the tool no longer lists it, or when the device leaves the mesh. If a question names keys that the device made for different PCs, it signs nothing. PurePoint's tests and thirdhand's check the same signature, made by the app's code (`docs/reference/fixtures/signed-answer`).
- **`notifications/dev.thirdhand/phones` isn't passed on.** An app asks `own_tool_phones` when it needs to know which phones can answer.
