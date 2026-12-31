# Changelog

All notable changes to PurePoint are documented here. Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## Upgrading from v0.22

- **You can update one machine at a time.** v0.23 works with v0.22 in one mesh. What's new on Windows is there once that PC is updated.
- **If you use a Windows PC only over SSH**, open the app there over Remote Desktop to choose the level for your apps, approve a role or choose a command that fetches a key. `pu computer ask`, `pu role approve` and `pu tool fetch` are now refused in every terminal on Windows; only `pu tool fetch … --stop` still works. Questions that only you can answer can also be answered on a phone or machine that you confirmed on that PC. [What to do on such a PC](docs/guide/windows.md#a-pc-nobody-sits-at).

## Upgrading from v0.21

- **Update every machine, iPhone and iPad together**, each machine with its app, CLI and daemon. Until then, what needs both sides is refused: every use of a tool on another machine by an agent, and a question that only you can answer there. The message names the machine that is too old.
- **If Settings › Computer use can't be read after an update to v0.22.0 on a Mac, the daemon from before is still running.** Updating to v0.22.1 mends it. To stay on v0.22.0, quit PurePoint, run `pu daemon stop` in a terminal outside PurePoint, and open PurePoint again. Both end running agents; their chats stay.
- **If a key stands in the web address of one of your tools, replace it**, at the service it is for and then on the tool's page. v0.21 could write the whole address to the daemon's log, `~/.pu/daemon.log`, when the server couldn't be reached. The same goes for a key that a server of yours says back when it starts, also one from a header or a variable. Only your own account can read that file, and PurePoint sends it nowhere, but your agents run under your account, and it may be in your backups, or you may have sent it to someone with a bug report. On Linux with `pu` as a service, it is in the system's journal instead, which administrators can read too. PurePoint never empties the journal, so there only a new key helps. From this version on, such values are left out of the log, and the first start empties `daemon.log` once. Copies of it stay as they are, so replace the key all the same.
- **Confirm once, on each computer, which phones and machines are yours.** In Settings › Machines & devices there, choose **These Are All Mine**, or run `pu mesh confirm` in a terminal on that computer. Nothing asks you by itself. Until you confirm one:
  - It can't answer the questions there that only you can answer, or turn **Never ask me** on. When you try, the question on that computer offers it to you by name.
  - It can't add or change your tools and skills there.
  - An agent on it can't start there in a role you approved only on that machine.
  - Agents and PurePoint terminals there that it started or told something can't add or change your tools and skills either, nor saved agents, templates, swarms, trigger presets, checks and how agents are started.

  Everything else goes on as before: chats, an agent's own questions, saying no, turning **Never ask me** off, and turning off or removing any of these. Confirming a machine covers its agents, and whatever others tell them there.
- **If PurePoint doesn't know who started an agent or told it something, it asks you: Which of these are yours?** The update takes over who started the agents you have, so most people never see it. If a project's list couldn't be read, or PurePoint's note is lost later, Settings › Computer use lists those agents, and so does `pu whose`. You answer in the app, or on your iPhone or iPad once it is confirmed on that machine; no terminal can, because an agent could type there too. Until you answer, they work as before, but can't act for you while **Never ask me** is on, or add or change your tools and skills. You can change your answer in the same place, and if you gave it on a phone that you replaced since, you're asked again. Nothing comes up by itself, and nothing waits for it.
- **Look through your tools once, on each computer.** PurePoint doesn't know who added the ones from before this update, and they go on running. Remove what you don't know.
- **Agents that use your apps go on, at Ask me first.** The first start sets the level for the apps on each computer once: **Ask me first** where a tool of yours runs `thirdhand`, **Off** everywhere else. The `thirdhand` there is today can't be held to a level or a rule. Settings › Computer use says so and offers only **Off** and **On, as it is now**: on, it asks you what it asked you before.
- **If you put a thirdhand that you built into Applications, move it to another folder** and change its tool entry to that place. PurePoint no longer starts one that isn't signed by its makers from there, so agents get an error instead of its tools. This is only about the tool entry `/Applications/thirdhand.app/Contents/MacOS/thirdhand mcp`. For one in any other folder nothing changes: it asks you as before. After you moved it, macOS may ask you to allow it Accessibility again.
- **Only you make a mesh or let others in.** `pu mesh create`, `join`, `approve`, `admin add` and `recover`, and `revoke` with the recovery key, are refused to agents and in PurePoint's own terminals. Do it in the app, or in a terminal outside PurePoint. If agents or triggers of yours do this, **Never ask me** lets agents without a role join, approve and add admins again.
- **On a Mac, approve roles in the app.** `pu role approve` is refused in every terminal there, also over SSH. Roles you approved stay approved. On a Mac without a screen, open the app over Screen Sharing: another machine or a phone can't approve a role there, or choose the level for the apps.
- **A phone or tablet that may answer your agents' questions in every project can now turn on Never ask me** for a computer on which you confirmed it, and then no tool asks you anything there. The phone asks you whether you mean it first, and the computer shows since when it is on and from which device. Such a phone can also read the level and your rules for your apps. You gave it that access before this existed: if that is more than you want, change its access in Settings › Machines & devices.
- **On a Mac, agents no longer get variables that were set for the app alone**, such as with `launchctl setenv`. The daemon starts with your account's own settings, and agents get what your login shell sets, as before.
- **If you go back to v0.21, agents with a role stay closed there.** They are still in the list, but don't open, because v0.21 can't read what is kept of their rights now. Start a new agent in that role, or update again: then they open as before. Agents without a role go on in both.
- **An agent with a role acts only on agents that may do no more than it may.** Typing into another agent or terminal, answering for it, approving its plan, changing its mode, settings or triggers: all of these are done with that agent's rights, so a lead with a role can't do them on one that may do more, nor type into a terminal you opened. It can still send it a message, but no command: one that starts with `/` or `!`. The refusal says to leave it to you or to an agent that may do as much. Agents without a role notice nothing.
- **An agent with a role changes less of what other agents get.** With `admin` it can no longer give a phone or machine more access, change how agents are started, say which app updates PurePoint, or choose the version of an update: only the latest. With `configure` it can no longer save prompts or trigger presets, change your tools or your own skills, or turn commit checks on or off, also while **Never ask me** is on. It saves agents and swarms only in the project, and only in roles that may do no more than its own. The refusal says how you do it instead. Agents without a role notice nothing. A role with `configure` still has a shell, so this [isn't a real limit](docs/guide/roles.md#configure-comes-with-a-shell).

## Upgrading from v0.20

- **Update every machine, iPhone and iPad together**, each machine with its app, CLI and daemon. An iPhone or iPad on v0.20 can't connect to a machine on v0.21, or the other way round, and a Mac or Windows app on v0.20 can't show a machine on v0.21. Devices already in your mesh stay in it: there is nothing to pair again. The daemon protocol is now version 28.
- **If you installed the CLI with a script, restart the daemon right after updating it**: `pu daemon stop && pu daemon start`. Until you do, `pu` refuses to work with the old daemon, and commits and pushes can be refused in projects that have PurePoint's Git hooks. A restart stops running agents, so let them finish first. The Mac and Windows apps replace the daemon themselves when they update, and so does an update asked for from another machine.
- **Chats get PurePoint's tools the next time their agent starts.** If you don't want them, turn off **PurePoint tools in chats** in Settings › Agents.
- **Access you gave covers your own tools too.** A machine or device that may start agents on a machine can use, add and change the tools there. Change its access in Settings › Machines & devices.

## Upgrading from v0.19

- **Update every machine, iPhone and iPad together**, each machine with its app, CLI and daemon. An iPhone or iPad on v0.19 can't connect to a machine on v0.20, or the other way round, and a Mac or Windows app on v0.19 can't show a machine on v0.20. Devices already in your mesh stay in it: there is nothing to pair again. The daemon protocol is now version 27.
- **Update each Mac and Windows PC that has the PurePoint app from that app, this one time.** On v0.19 the app can't be updated from another machine, even if the other machine says that the update started. From v0.20 on it can.
- **A machine still on v0.19 can't show how a remote update goes.** One without the app, such as a Linux server, still updates when you ask from another machine, but you only see that it started. A few minutes later, its page in Settings › Machines & devices on a Mac or Windows PC shows the version it runs.
- **If you installed the CLI with a script, restart the daemon right after updating it**: `pu daemon stop && pu daemon start`. Until you do, `pu` refuses to work with the old daemon, and commits and pushes can be refused in projects that have PurePoint's Git hooks. A restart stops running agents, so let them finish first. The Mac and Windows apps replace the daemon themselves when they update, and so does an update asked for from another machine.
- **Until everything is updated, layout changes can be lost.** v0.20 saves workspaces in a new format, which has simulator tabs. A Mac, Windows or iPad app on v0.19 still opens such a layout, with its simulator tabs empty, but doesn't save what you change in it, and doesn't say so. An iPhone on v0.19 lists the project's agents without their workspaces. The same goes if you go back to v0.19.
- **Check scripts that use `pu`.** `pu status` and the other listing commands now show every machine in your mesh: add `--machine local` for this machine only. `pu status --mesh` and `--global` are gone, and `pu status --json` has the machines in `machines`, with their agents under their projects.
- **Access you gave covers simulators too.** A phone or tablet with View access can watch the simulators in the projects it can see, and one with Control or Full access can use them. Access you put together yourself stays as it is. Change it in Settings › Machines & devices.

## Upgrading from v0.18.6

- **Update every machine, iPhone and iPad together, the mesh's hub first**, each machine with its app, CLI and daemon. An iPhone or iPad on v0.18 can't connect to a machine on v0.19, or the other way round, and an app on v0.18 can't show a machine on v0.19. Devices already in your mesh stay in it: there is nothing to pair again. The daemon protocol is now version 26.
- **If you installed the CLI with a script, restart the daemon right after updating it**: `pu daemon stop && pu daemon start`. Until you do, `pu` refuses to work with the old daemon, and commits and pushes can be refused in projects that have PurePoint's Git hooks. A restart stops running agents, so let them finish first. The Mac and Windows apps replace the daemon themselves when they update.
- **Look over your commit and push checks, and commit `.pu/config.yaml`.** `pre_commit` and `pre_push` files in `.pu/triggers/` move to `commitChecks` in the project's `.pu/config.yaml`, once, and the files are deleted. `config.yaml` then holds the only copy of those commands, so don't discard the change.
  - **A check stays on where this machine was already enforcing it** through PurePoint's own Git hook. Everywhere else it arrives off: in a new clone, or where you ran it from your own hook or a custom hooks folder. See which are on in Settings › Commit checks or with `pu gate list`, and turn one on with `pu gate on`.
  - **Checks in `~/.pu/triggers/` no longer run.** Add their commands to each project that needs them.
  - A file that sends a message, expects an exit code other than 0 or has a mistake in it stays where it is and doesn't run. `pu trigger preset list` says why.
- **If your team keeps `.pu/triggers/` in Git, update together.** v0.18.6 can't read the new files, so its triggers and checks stop once someone commits the converted ones.
- **Trigger files become presets, and only chats have triggers.** `agent_idle` files are converted once, in place, and a chat part way through one keeps the steps it had left. Three things work differently:
  - **A check without `max_retries` now sends its failure to the agent**, for up to 3 rounds. It used to stop there. If it still fails, it pauses, and the steps after it wait until you resume it, turn it off or remove it. With `max_retries: 0`, a chat's check arrives paused, and the file isn't converted: it is listed with the reason.
  - A message that was being sent, or whose turn was cut short, when the daemon restarted isn't sent again. It pauses, and the steps after it wait for you. A check that was cut off runs again. This also happens later, when PurePoint restarts for an update, or you suspend the chat, in the middle of a trigger's turn: resume that trigger to go on. Only a loop whose message the agent already had goes on by itself.
  - An agent in a terminal loses its trigger. Start it as a chat to use one.
- **Take `.pu/manifest-v2.json` out of Git if a project has it there.** That file belongs to one machine, and a chat's triggers pause while it is in Git. Run `git rm --cached .pu/manifest-v2.json`, [ignore it](https://purepoint.dev/docs/guide/configuration), then resume the triggers.
- **Before you make another machine an admin the new way, update every machine, iPhone and iPad in the mesh.** One that is still on v0.18 refuses the mesh's changes from then on.
- **Agents, prompts, swarms, skills and trigger presets are no longer in Settings.** They have a page of their own: click the book beside the Settings gear, or use the same shortcut as before (⌃2, or Alt+Shift+2 on Windows).
- **A device or machine that may send messages to a chat can now change its triggers too**, since a trigger only sends for it later. A trigger that runs a command also takes permission to start agents. If that is more than you want, change its access in Settings › Machines & devices.
- **Chats that still have a made-up basketball player's name are renamed once**, to their session's title if they have one. PurePoint no longer makes up names.
- **Copy `.pu/triggers/` in each project, and `~/.pu/triggers/`, before you update if you might go back.** v0.18.6 can't read the converted ones and doesn't say so: without the copies, **commits and pushes go through unchecked**. Put the copies back and its saved triggers and its commit and push checks work again; triggers on existing chats have to be set again by hand. Your chats, worktrees and projects stay either way.

## Upgrading from v0.18.1

- **Your agent settings for a project move once**, from `.pu/config.yaml` to `.pu/config.local.yaml` beside it, so you can share `config.yaml` in git. This happens the first time the daemon opens the project, unless git already tracks its `config.yaml`. Nothing changes in how your agents start.
- **Update your machines together** to use what's new here across them: a machine still on v0.18.1 doesn't run a project's `setup`, and shows no operating system.

## Upgrading from v0.18.0

- **Update your machines together.** A machine still on v0.18.0 refuses a `pu spawn --at` from an updated one when no agent is named.
- **Update the iPhone and iPad apps too**, for the changes to them below.
- **⌘W on the Mac now closes the current tab, not the window.** Closing a tab stops the agent running in it, and PurePoint asks first only when that would stop more than one agent or lose unsaved changes.

## Upgrading from v0.17

- **Update every machine, iPhone and iPad together**, each with its app, CLI and daemon. An iPhone or iPad on v0.17 can't connect to a machine on v0.18, or the other way round. Devices already in your mesh stay in it: there is nothing to pair again. Machines on v0.17 and v0.18 don't talk to each other over the mesh either: the older one is told to update. The daemon protocol is now version 25.
- **Point Guard is gone.** To have one agent direct others, start any agent and give it the `pu-orchestrate` skill. If you use Pi, install it yourself; it then appears wherever you start an agent. PurePoint doesn't touch your own Pi's sign-ins and conversations in `~/.pi/agent`. Point Guard tabs disappear from your saved layouts, and other tabs and agents stay.
- **`pu phone` is gone, and phones need nothing in its place.** The daemon serves iPhones and iPads itself. If you set up phone access, the daemon removes its service and files on its first start after the update, on every platform. That includes the `pu-pointguard.service` unit on Linux and the `PurePoint Point Guard` sign-in entry on Windows. If the old phone service is still running on Windows, the files it has open are deleted the first time the daemon starts after you next sign in. Take `pu phone`, `PU_WITH_PHONE` and `PU_PHONE_ARCHIVE` out of your scripts: the installer now ignores both settings.
- **The Agents hub is in Settings › Agents**, on the Mac, iPad and Windows. Its shortcut still opens it (⌃2, or Alt+Shift+2 on Windows).
- **The sidebar's location filter is gone.** The sidebar always shows every machine and project.
- **Machines over SSH are gone.** PurePoint reaches other machines only through the mesh, so a machine you added over SSH has to join it: run `pu mesh invite` on a machine in the mesh, then the `pu mesh join <code>` it prints on the new one. On their first start after the update, the daemon deletes the old list of SSH machines (`~/.pu/machines.json` and `~/.pu/machines/`) and the apps forget their saved entries for them. The iPad also deletes the SSH key it made and the host keys it trusted; you can remove that key's line (it ends in `purepoint-ipad`) from `~/.ssh/authorized_keys` on your machines. PurePoint never touches your `~/.ssh`. If an old SSH tunnel lingers on your Mac, restart the Mac once.
- **Your projects' browser sign-ins become one.** On its first start after the update, the daemon keeps the sign-ins of the project whose browser you signed in with last, for every project on that machine, and deletes the other projects' browser profiles. Sign in again to any site you had signed in to only in another project.

## Upgrading from v0.16

- **Your skills move to `~/.agents/skills` once.** On its first start after the update, the daemon merges the skills in `~/.claude/skills`, `~/.codex/skills` (or `$CODEX_HOME/skills`) and `~/.agents/skills` into `~/.agents/skills`, and links each one back into `~/.claude/skills` so Claude Code still sees it. Nothing is deleted without asking: when two copies of a skill differ, the newest stays and the others are kept under `~/.pu/skill-conflicts/`. Choose which to keep in the Agents hub's **Skills** tab (macOS and Windows), or with `pu skills conflicts` and `pu skills resolve <id> <copy>`.
- **A project's `.claude/skills` moves to `.agents/skills`** the first time the daemon opens the project, with a link left in `.claude/skills` for each skill. Git shows the moves as working-tree changes: commit them.
- **The PurePoint Claude plugin is replaced by skills.** The daemon uninstalls the `pu@purepoint` plugin and deletes `~/.claude/plugins/purepoint`. `/pu:pu` and `/pu:orchestrate` are now the `pu` and `pu-orchestrate` skills, which every harness gets, along with `pu-design`.
- **`pu spawn --at <computer>` is now `--at <machine>`** in the CLI's help, and `pu status --mesh` heads its column `MACHINE`. The flag works as before, and the `--json` keys are unchanged.
- **Commit the deletion of `.pu/schedules/`** if your repository had it: the daemon deletes it when it starts.

## Upgrading from v0.15

- **Upgrade every computer in a mesh together**, with its app, CLI and daemon. Computers now compare mesh policies by admin generation as well as version, and the apps need fields of the mesh status stream that v0.15 daemons don't send. The daemon protocol is still version 24, so a mix of versions isn't refused up front: it fails as the mesh is used.
- **Make your mesh again.** A mesh made with v0.15 has no recovery key, and v0.16 can't read its policies. On every computer run `pu mesh leave` (`pu mesh leave --forget-root` on the one that created the mesh), then run `pu mesh create` on one of them, **write down the recovery key it prints**, and add the others again with `pu mesh join` or from Settings › Devices.
- **Phones and tablets paired with a code stop working.** Add each one again from Settings › Devices › **Add a phone or tablet…** on any computer in the mesh, and approve it on an admin. `pu phone pair`, `pu phone devices`, `pu phone grant` and `pu phone revoke` are gone.
- **Worktrees move once.** On its first start after the update, the daemon moves every worktree from `<project>/.pu/worktrees` to `~/.pu/worktrees`, with its uncommitted work and agent conversations. A worktree whose agent is running moves once that agent stops. A worktree it can't move is listed in `~/.pu/daemon.log` with the reason. Nothing needs to be run by hand.
- **SSH machines** you reached through their daemon before are refused with `NOT_ENROLLED` until you enrol them (`pu mesh join --ssh <machine>` on an admin) or trust them (`pu machine trust <name>`).

## Upgrading from before v0.14.0

**Action required for existing projects with a version 1 manifest.** PurePoint
v0.14.0 introduced a new project manifest for nested worktrees. Each affected
project needs a one-time conversion that keeps its checkouts and saved agents.

1. On each machine that owns affected projects, upgrade PurePoint, its CLI and
   its daemon before converting any projects. Make sure any older app or daemon
   that can write those manifests has stopped.
2. With the updated CLI, run `pu migrate-worktrees --all` to preview registered
   local projects. Review the report, then run
   `pu migrate-worktrees --all --apply` to convert them.
3. For a single project, run `pu migrate-worktrees` to preview and
   `pu migrate-worktrees --apply` to convert it. Run from the project root or
   pass `pu --project PATH migrate-worktrees` with the same flags. The original
   v0.14.0 CLI supports the single-project commands.
4. Or, in the app on any computer of your mesh, choose **Convert…** from the
   project's context menu: it shows what will change, then converts the project
   on its own computer. From a terminal elsewhere,
   `pu --machine NAME --project PATH migrate-worktrees` does the same.

The migration command leaves the daemon's running state alone. A compatible daemon can read
converted worktrees immediately. If saved agents or held messages need startup
recovery, **relaunch once after the entire batch on that host**. Quit and reopen
the desktop app once, or for a standalone host run
`pu daemon stop` followed by `pu daemon start` once. A preview leaves recovery
unchanged. If a retry reports that a project was already converted, complete
any pending recovery from the earlier conversion with that same one-time
relaunch. If recovery already ran, you're done.

## [Unreleased]

### Added

- **A rule of its own for saving on websites.** With thirdhand 0.3.0 or newer, rules can be about **Save on websites**: to save or create something on a web page, where other people may see it. Choose it in Settings › Computer use, or name it `keep` in `pu computer rule` or in a role's file. It was among the steps that nobody can tell (`unclear`) before, so what you said **Never** to there still holds for it until you say otherwise about saving. See [the rules](docs/reference/computer-trust.md).

### Changed

- **PurePoint works with thirdhand 0.3.0 and newer.** It doesn't use an older one that can be held to a level, since that would refuse rules it doesn't know. The tool's page and the agent's error say that it is too old and that you have to update it.
- **What was missing from 0.22.0's notes: rules about giving websites files.** With thirdhand 0.3.0 or newer, agents at **Ask me first** ask before they give a website a file, and you see which file goes to which website. On a Mac, **Always** then counts for one folder and one website. No rule can allow every file: `pu computer`, Settings and a role's file say so and leave such a rule out. See [roles](docs/guide/roles.md#the-apps-on-your-computer).
- **Allow waits until you have seen the question's title to its end**, on the Mac, Windows, iPhone and iPad. A question that only you can answer names the app or website it is about, and the end of a long name is often what says whose it is. If the title has scrolled out of view, the card says so, and you can allow it once its first and last line have been on the screen. Saying no works at once.

## [0.23.1] — 2026-12-30

There is no v0.23.0: its files couldn't be signed, so it was never published.

### Changed

- **On Windows, `pu computer ask`, `pu role approve` and `pu tool fetch` no longer work in a terminal. Do these in the PurePoint app.** If you reach the PC only over SSH, connect with Remote Desktop and [open the app there](docs/guide/windows.md#a-pc-nobody-sits-at). `pu tool fetch … --stop` still works.
- **On Windows, only the PurePoint app speaks for you.** Answering a question that is only for you, the level for the apps, rules that allow something, turning **Never ask me** on, approving a role, choosing a command that fetches a key, and changing what a tool with a saved key runs: all of these now take the installed app, or a phone or machine you confirmed where it may do them. Before, any program that PurePoint couldn't trace to an agent counted as you, and an agent can have Windows start one. In a terminal, `pu computer` still shows what holds, and what only takes away still works, such as `pu computer rule never …`. **If you installed PurePoint in a folder that other accounts on the PC can write to**, as on a second drive, the app is refused too and says so: install it again in the folder that the installer suggests. Linux has no app, so nothing changes there. Agents run under your account, so this [isn't a real limit](docs/reference/computer-trust.md#7-what-this-cant-stop) for one that sets out to cheat.
- **On Windows, thirdhand goes on when PurePoint ends its tool**, so what you allowed it in its own window lasts.

### Added

- **On Windows, thirdhand's questions come in the agent's chat, as on a Mac.** PurePoint 0.23.1 with thirdhand 0.3.3 or later lets you answer thirdhand's questions in the chat on Windows, after you allow it once in thirdhand's window. With 0.3.3 or later, you allow it once, in thirdhand's window on the PC. From then on you answer in the chat, on any of your devices, and the level, **Always** and **Never**, your rules and **Never ask me** count there too. That takes the tool entry with the installed thirdhand's path, `%LOCALAPPDATA%\Programs\thirdhand\thirdhand.exe`. Settings › Computer use on Windows says what counts for which, and how to open thirdhand's own settings.
- **The downloads for Linux and Windows are signed from this release on.** The installers check that by themselves, so installing no longer needs the GitHub CLI. On Linux that takes OpenSSL 3, which most systems have, or `minisign`. If you set `PU_INSTALL_SKIP_VERIFY=1` somewhere to install without a check, remove it. Only an older version that you ask for by its number still has no signature.

### Fixed

- **Saving a chat with many long messages waiting takes less work again.** Since v0.22.2 such a chat was prepared about three times at each save.
- **Text that an agent types into a simulator replaces what the field had, also on a slow phone.** A phone that was behind could keep the old text beside the new, and the agent was told that it had worked. Now the text is typed again in its place, and if the old text can still be seen there after that, the agent is told.
- **On Linux, PurePoint waits a moment for an agent's program that is just being installed or updated.** Asked at that moment, it didn't learn the version, and could offer a chat with a pi that is too old for one.
- **On Linux, PurePoint can be installed and updated as root in a container.** Unpacking tried to give the files to a user that a container may not have, and stopped with "Cannot change ownership".
- **Updating a Linux or Windows machine from another no longer downloads the installer first.** It comes with PurePoint now. Some networks don't let a machine reach the website it came from, though they let it download the release.
- **The installers say why they can't check a download.** On a computer with OpenSSL 3 you were told to install it, though what was missing was the release's signature. Now they name what is missing.

## [0.22.2] — 2026-12-29

### Fixed

- **On a Mac, PurePoint's window comes up also when it asks "Check for updates automatically?"** Sometimes only the question came up, after an update or at any other start, and a click in the Dock didn't bring the window until it was answered.
- **A message that waits is sent on also when your answer couldn't reach the agent.** The agent is stopped then, and the chat says that it carries on with the messages that wait. An agent that left by itself a moment sooner was taken for one that had crashed, and those messages were marked as not sent.
- **A long chat is no longer written out whole at every change.** It was, many times a minute, so a few long chats could write well over a gigabyte a minute, which wears the disk and costs time. Now only what changed is added beside it, and a chat is written whole again only now and then. A chat that couldn't be saved, for example because the disk was full, is now tried again by itself after a few seconds, and no longer only at its next change. If you go back to an older version afterwards, a long chat opens there without its latest changes, and the first save there drops them for good.
- **On Windows, a question shows all of a long name.** The end of a long website name or path in a question's title, on its buttons or beside **Edit** could be cut off or run out of the card, and the end is often what says whose it is. Now it wraps.
- **On Windows, a question from Codex has one Deny.** It showed two buttons with that word, and one of them also stopped the agent. Now **Deny** only says no, as on the Mac; **Stop** stops the agent.

## [0.22.1] — 2026-12-29

### Added

- **Say yes to thirdhand from any of your devices.** This needs thirdhand 0.3.0, which comes after this release. On a Mac, what thirdhand wants to know before it does something in your apps now comes in the agent's chat, on your phone and your other computers too, so nobody has to sit at that Mac. PurePoint's app has to be open there. If it can't ask in the chat, it asks on that Mac's screen, and the chat says so at once. A Gemini chat waits 10 minutes for the whole call, the steps before the question included, so it can stop waiting before you answer. Then nothing more is done, and the chat says so. If an agent asks the same again after nobody answered, you get no second notification. To answer on an iPhone or iPad, use its app from build 28 on, with the chat open: an older one can leave out part of the question, or only let you say no. Notifications for it come later.
- **Settings › Computer use says why thirdhand asks on the Mac’s screen**, if PurePoint’s service was running before PurePoint opened, and restarts it for you. This too needs thirdhand 0.3.0.

### Fixed

- **On a Mac, an update of the app replaces PurePoint's service also when the app hadn't started it**, for example when `pu` had. The old one went on running after the update, and Settings › Computer use couldn't be read. If you are in that now, updating to this version gets you out of it.
- **A long question from a tool on another machine comes in the chat.** One with a list or long texts in it was never shown where the agent is, so nobody could answer it and it ended as a no.
- **On a Mac, an agent or tool gets none of the daemon's own connections.** One that was started in the instant in which the daemon opened a connection could get a copy of it, such as of the one to thirdhand. Now each program that the daemon starts has only what it is given.
- thirdhand knows PurePoint again after either of them was updated or began again, without you doing anything. This needs thirdhand 0.3.0.

### Known problem

- After the update, PurePoint can ask "Check for updates automatically?" without showing its window. Answer the question, then click PurePoint in the Dock.

## [0.22.0] — 2026-12-29

This release lets a tool of yours ask you before it does something risky, and keeps agents from answering for you. Update every machine, iPhone and iPad together, and read [Upgrading from v0.21](#upgrading-from-v021): there are things to do once.

### Added

- **Questions that only you can answer.** A tool of yours can ask you before it does something risky, and no agent can say yes for you. The card in the chat says what will happen, in which app and on which machine, and you choose **Allow once**, **Allow for this job** or **Don't allow**, and for the apps on your computer also **Always** or **Never**. No answer in 10 minutes is a no. A tool with a lot to do can show you the whole list in one question: you can allow it once you have seen the end of it. A long text in it, such as a new description, opens under its line. It also works when the tool is on another of your machines. For whoever writes such a tool: [how it asks](docs/reference/person-only-questions.md).
- **You choose how much agents may do with the apps on your computer.** Settings › Computer use, or `pu computer`, sets it for each computer: **Off**, **Ask me first** (agents ask you before they use an app or website for the first time, and before they send, delete, pay, publish or install anything) or **Full**. It is off until you switch it on, and at **Ask me first** where you had such a tool already. A level holds for a tool that can be held to one. The `thirdhand` there is today can't: for it the page says so and offers **Off** and **On, as it is now**, and it asks you what it asked you before. You can also make rules for single steps and apps, such as `pu computer rule never delete`, and take back any **Always** or **Never** with `pu computer remove`. A [role](docs/guide/roles.md#the-apps-on-your-computer) can allow less with `computer:`, and an agent never gets more than the one that started it. Settings › Computer use lists your roles too, and you can choose the level of each there: less counts at once, also for agents that already run. Only you can change it. A phone or tablet that may answer your agents' questions can also read the level and your rules; an iPad shows them on that computer's page in Settings › Machines & devices. A chat shows the level of its agent in its header, and which app the agent is using now. See [apps on your computer](docs/guide/your-tools.md#apps-on-your-computer).
- **You can choose never to be asked.** Turn on **Never ask me** in Settings › Computer use, on your phone or on your iPad, and agents send, pay, publish and submit without asking you. It is off until you turn it on, counts for all your tools on that computer, and the limits of a role still hold. A **Never** rule holds only where the tool says what its question is about, which the `thirdhand` there is today doesn't. What only you can do, such as a sign-in, comes back to the agent at once as not answered. `pu audit` has the questions that were answered this way. An agent without a role may then also join a mesh, let in machines, phones and admins, and approve roles for you, unless a phone or machine that you haven't confirmed there, or one of your tools, started it or told it something: Settings › Machines & devices shows whom agents let in, also after you turn this off, so that you can take them out again. Beside a role that an agent approved, Settings › Computer use says which agent and when, and the level you had set if it allows more now. On the same page you can now add **Ask first** and **Never** rules of your own.
- **Agents can let others in with PurePoint's tools too.** While **Never ask me** is on, an agent without a role joins a mesh, lets in a machine, a phone or an admin, and approves a role with `mesh_change` and the new `role_approve`, so it no longer needs the `pu` commands for that. The answer names who was let in, and `mesh_show` which agent did it and whom you still have to confirm. Otherwise the agent is told to leave it to you, and so is any agent that you started outside PurePoint and gave these tools yourself.
- **On a Mac, only PurePoint's app can answer for you.** Answering a question that only you can answer, choosing how much agents may do with your apps, and approving a role now work only in the app (questions also on a paired phone). In a terminal, `pu role approve` and changes with `pu computer` are refused and say where to go instead: an agent could start a program that passes for you there. If the Mac can't tell that it is PurePoint that answers, the app says so, and why, in Settings › Computer use and on the question. Windows and Linux stay as they are.
- **A key can come from your password manager.** On a tool's page, **Use a command…** beside a saved key has PurePoint run a command such as `pass show mail/key` each time the tool starts, instead of keeping the value. In a terminal it is `pu tool fetch`, except on a Mac, where only the app can do it. Only you can choose the command, not an agent. See [Keys and sign-ins](docs/guide/your-tools.md#keys-and-sign-ins).
- **PurePoint can open when you log in to your Mac.** **Launch at login** in Settings › General now does what it says. If you turned it on before, when it did nothing, it counts from this update on. macOS may ask you to allow it.
- **PurePoint can open when you log in to Windows.** **Launch at login** in Settings › General now does what it says. If you turned it on before, when it did nothing, it counts from this update on. If you turned PurePoint off in Windows' own Startup apps, it says so. Removing the app removes the entry.
- **Quitting says what stops.** If agents run on this Mac when you quit PurePoint, it asks first, because you can’t reach them from your phone or other computers until you open it again. You can turn the question off.

### Changed

- **Your tools' answers come without their keys.** If a server you added says one of its values back, agents see `[saved value of API_KEY, not shown]` instead. Folders on the machine, plain web addresses and a few plain settings such as `AWS_REGION` stay readable.
- **A saved key stays with what its tool runs.** To change what a tool runs while it has a saved key, use the app, or give every value again. In a terminal outside PurePoint on Windows and Linux it works as before, and so does every change of a tool without saved keys. If agents can change what a tool runs, its page says so beside the key.
- **A phone or machine answers for you only where you said that it is yours.** One that you let in at a computer counts there at once; any other has to be confirmed on that computer first, so that an agent can't let in a phone that then answers for you. The phone says so on the question and at the switch for **Never ask me**, and the computer offers to confirm it beside the question.
- **Only you can make a mesh, let a phone or a machine in, or make one an admin.** An agent can't, and neither can anything typed in PurePoint's own terminals, where an agent could type it too: a phone you let in can answer for you. Neither can an agent outside PurePoint that uses `pu mcp`. Do it in the app, or in a terminal outside PurePoint. With **Never ask me** on, agents without a role can let others in, but never make or recover a mesh: that shows or takes the recovery key.

### Fixed

- **Steering Claude no longer ends its session.** A message sent into Claude's turn while a tool ran for longer than 10 seconds could stop the session, and the message was lost. It now waits until the tool ends.
- **An agent's steer no longer cuts off Claude's turn.** When one agent steers another, its message goes in once the running tool ends. Only you interrupt Claude.
- **A loop goes on when you retry its failed turn.** Now and then, on a busy computer, the retried turn ran but the trigger stayed paused, as if nobody had retried it.
- **On a Mac, what an agent's command leaves running always counts as the agent.** If the command was over almost at once on a busy Mac, what it left running could count as you, and so wasn't held to the agent's role. The same could happen in the first two seconds of a command that started while no other agent's command was running.
- **`pu mesh approve --to` takes a machine's name.** With a name instead of an ID the phone or tablet got in, but could do nothing on that machine. A name that no machine has is now refused, and nobody is let in. If a device you approved that way can't do anything, give it access again in Settings › Machines & devices.
- **You can make saved prompts, agents, swarms and trigger presets for every project before you have one.** On Windows, **New** in Agents & skills was refused until the first project had loaded, and always for somebody without a project. On a Mac and iPad the menu was greyed out. The page now lists what you saved for every project then, too. Starting one still needs a project: the button waits and says **Open a project first**.

## [0.21.2] — 2026-12-28

This release fixes one thing, in the Windows app. It works together with machines and devices on v0.21.0 and v0.21.1.

### Fixed

- **On Windows, an agent you start from Agents & skills starts in the role you saved it with.** In v0.21.0 and v0.21.1 it started as Full there, whatever its role. If you can't update yet, start such agents from the command palette, which keeps the role. If one you started from that page is still there, end it and start a new one. If PurePoint can't hold an agent to its role, it doesn't start, and the page says why. A terminal, or an agent with a command of its own, can't have a role: set it to Full.

## [0.21.1] — 2026-12-27

This release gives agents in a terminal PurePoint's tools too, lets every agent do almost all that the `pu` commands do, and lets you try PurePoint on an iPhone or iPad before you connect a computer. It works together with machines and devices on v0.21.0.

### Added

- **Agents in a terminal have PurePoint's tools too, and your own.** Claude Code, Codex, pi, OpenCode, Gemini and Copilot now get them in their own terminal interface as they do in a chat, for that launch only: none of your settings files change. Cursor can't take them in a terminal and keeps to the `pu` commands. The switch in Settings › Agents is now called **PurePoint tools for agents** and covers both. See [PurePoint's tools over MCP](docs/guide/mcp.md#in-purepoint).
- **The tools do more of what the `pu` commands do.** An agent can save prompt templates, agents, swarms and trigger presets, add, clone, publish and remove projects, hand you a page or a simulator and take it back, have you sign in to a site or to one of your own tools, bring in the MCP servers your harnesses have, and see what agents did (`pu audit`). It can turn commit checks on and off, delete a worktree's branch on the git host too, see and change your mesh, and restart, update or wake your machines. Codex asks you before it changes any of these, unless its approvals are set to never. There is no tool for letting in a machine, a phone or an admin, or for approving a role: do that in the app or with `pu`.
- **Try PurePoint on an iPhone or iPad before you connect a computer.** The app opens with two choices: connect a computer, or try a demo with sample machines, projects and agents. You can chat, answer an agent's question and use a terminal in it. The demo runs on the device only, says that it is one, and leaves nothing behind when you exit it or connect a computer.

### Changed

- **A sandboxed Codex chat can use all of PurePoint's tools, and your own.** Until now it could only list and read. Codex asks you first before a call that can delete something, type into a terminal or use the browser. See [PurePoint's tools over MCP](docs/guide/mcp.md#in-purepoint).
- **An agent with the tools is no longer sent to the `pu` commands.** What a loop says about ending it, what a refusal says to do next, and the built-in skills now name the tool. In a terminal, `pu` names the command under the error.
- **On iPhone, Stop agent is now called Remove agent.** It does what it did before: it ends the agent's session and takes the agent off the list. The old name sounded like it only stopped the reply.

### Fixed

- **Two OpenCode agents in terminals are no longer taken for one another.** OpenCode 2 runs the work of all its terminals in one background service, so what the second agent did with `pu` counted as the first one's, and was refused once that one had ended. Each now has a server of its own, which ends with it. Suspending an OpenCode agent therefore stops the turn it is in, as with every other agent. If you start OpenCode with `--server` or `--standalone`, nothing changes.
- **The iPhone app is for iPhone only.** An iPad has its own PurePoint app, with split panes, files and diffs.
- **A short terminal session stays in view on iPhone when the keyboard opens.** The screen used to go blank, because it showed the empty rows below the text.
- **Text typed into an Android emulator arrives whole.** On a busy computer, `pu sim type` and the `sim_act` tool could lose characters and still say it worked. Longer text now waits until Android has taken each key. On Android and iOS, typing into a field that ends up with only part of the text now fails and says so.
- **`pu mesh grant` and `ungrant` take a machine's name.** With a name instead of an ID they used to say it worked, but changed nothing. A name that no member or more than one member has is now refused. If you took access away by name before, check in Settings › Machines & devices that it is gone.
- **Adding or trying a tool that doesn't start always says that it failed.** Now and then it said `starting` instead.
- **Shift+Tab changes a new Claude agent's mode before its first message.** On a model with auto mode, an agent started with bypass permissions answered `auto is not one of the agent's modes`.

## [0.21.0] — 2026-12-26

This release gives every agent PurePoint as tools, lets you add your own tools once for all of them, and lets you limit what an agent may do.

### Added

- **Agents have PurePoint as tools.** Every chat with Claude Code, Codex, pi, OpenCode or another ACP agent can start, message, wait for and end other agents, look at worktrees, use the browser and simulators, and show you a page, without the `pu` commands. Pictures come straight into the answer, and an agent waits for several others at once instead of checking on them again and again. There is nothing to set up, and the commands stay as they are. A Codex chat in a sandbox can look but not act. Claude Code on a computer whose organization sets its MCP servers goes without them and uses the commands. Turn them off under **PurePoint tools in chats** in Settings › Agents. See [PurePoint's tools over MCP](docs/guide/mcp.md).
- **The same tools in a coding agent outside PurePoint**: add `pu mcp` to Claude Code, Codex, OpenCode or another harness that takes MCP servers.
- **Your own tools, added once for every agent.** Add an MCP server or a program under **Agents & skills › Tools** on the Mac, iPad or Windows, or with `pu tool`, and agents have it in every harness and on every machine in your mesh. You sign in once, and no agent is shown the key. You can bring in the servers that Claude Code, Codex and OpenCode already have, and ask an agent to add one. See [Your own tools](docs/guide/your-tools.md).
- **Roles limit what an agent may do.** Start one as `reviewer`, and it can read the code and comment on the pull request, but can't edit, push or start agents. Agents have full access unless you say otherwise, as before. Give a saved agent a role, use `pu spawn --role`, or write your own in `.pu/roles/`; the palette asks for a role only once you have one of your own. A role counts only once you have approved it, and again after each change. An agent never starts one that may do more than itself. Only Claude Code can be held to a list of commands, as `reviewer` has. A role isn't a sandbox: see [what it doesn't stop](docs/guide/roles.md#what-a-role-doesnt-stop).
- **See what your agents did in PurePoint** with `pu audit`: who started, messaged, stopped or removed what, and what was refused. It records no message, path or output.

### Changed

- **PurePoint knows which agent is calling** from its process, not from what the agent says, so one can no longer pass for another.
- **An agent can't change its own permission mode**, answer its own requests, or end, interrupt or message itself.
- **With `--json`, `pu spawn` also prints JSON when it refuses to start an agent on another machine.** It used to print plain text for a few of those.
- **`pu spawn --at <machine>` finds a branch that is only on origin.** Give the branch's name as `--base`, without checking it out first.

### Fixed

- **Leaving a mesh always closes the connections to its other machines.** If the mesh's files couldn't be read at that moment, or a connection had only just been made, it could stay open.
- **Help and errors in the list on Agents & skills are shown in full** on the Mac and iPad, not cut to one line.

## [0.20.1] — 2026-12-25

This release makes a Mac report the version it really runs, so your other machines can tell whether it is up to date.

It works together with v0.20.0: the daemon protocol is still version 27, and iPhones and iPads need no new build to connect.

### Changed

- **Settings › Machines & devices says when this machine isn't allowed to update another one.** Where that machine runs an older version, its page on the Mac and Windows now says so, instead of only leaving out **Update…**.

### Fixed

- **A Mac says which version it runs.** With the Mac app of v0.20.0, `pu health --json` and the Mac's page in Settings › Machines & devices on your other machines said 0.1.0, and always showed an update as available. Asking a Mac to update when it was already up to date ended in an error.

## [0.20.0] — 2026-12-25

This release puts a live phone simulator beside your chat, for you and your agents, and lets you update your other machines from one place and see how it went.

### Added

- **A live phone simulator beside your chat**: an iPhone simulator or an Android emulator, in a tab you can touch. Choose **Simulator** in the palette on the Mac, iPad or Windows, or **Open Simulator** in an empty pane. Tap, scroll, pinch, type and paste in it, turn it, and take screenshots and recordings. It runs on your project's machine, so an iPad or a Windows PC can show an iPhone simulator that runs on your Mac. The iPhone can open the ones your workspaces already show.
- **Point at something in the simulator and tell your agent about it**: choose **Select Element**, click a button or a text, and choose **Add to Chat**. It lands in your message box with a picture of the screen, and nothing is sent until you send it.
- **More to do in the simulator**: open a link, set the location and text size, shake it, or drop an app file on it to install and start the app. The shortcuts of Apple's Simulator work too, such as ⌘S for a screenshot.
- **Agents can run and test your app on that simulator** with `pu sim`: install and open it, read the screen, tap, type, scroll, read the app's log, and save screenshots and recordings. You can watch beside the chat. Touch the simulator, and the agent has to wait until you choose **Hand Back** or close the tab. See [Simulator](docs/guide/cli-reference.md#sim).
- **What a simulator needs**, on the machine that runs it: a Mac with Xcode for iPhones, or the Android SDK with its emulator and a phone image for Android, on a Mac, Windows or Linux. The first iPhone simulator you open downloads about 200 MB of tools. Real phones, sound and camera pictures are not supported.

### Changed

- **Updating another machine says what happened.** `pu mesh update <machine>` and the machine's page in Settings › Machines & devices show each step, wait until the machine is back, and say which version it runs or why it couldn't update. The apps first say how many agents and terminals the update stops.
- **A Mac or Windows PC with the PurePoint app can be updated from another machine.** Its app installs the update, and opens by itself if it was closed. Someone has to be signed in there, and unsaved changes in the app stop the update. An iPad can ask for updates too, once you allow it to update that machine.
- **A download that stops is tried again**, then given up with the reason, when you install with a script or update another machine.
- **`pu` treats all your machines as one, as the apps do.** `pu status`, `projects list`, `agents list`, `worktrees list`, `pulse`, `diff` and `watch` show every project on every machine in your mesh, and an agent or worktree ID works from any of them. `--machine <name>` narrows a command to one machine. `pu spawn` still runs here unless you add `--at`, and `clean --all`, `kill --all` and `bench --all` still act on one machine.
- **Messages that had to wait reach a chat together**, in order, instead of each taking a turn, if the agent takes input while it works. Messages sent with **Queue for next turn** or `--queue`, commands and triggers keep a turn of their own.
- **The palette shows which machine an agent starts on from the start**, on the Mac, iPad and Windows, including in a new tab. If you choose another machine there, the agent opens in its own workspace on that machine.
- **New… on the iPhone lets you choose the machine**, as New worktree does.
- **Opening PurePoint on Windows while it is running brings its window forward** instead of starting a second copy.

### Removed

- `pu status --mesh` and `--global`. Showing every machine is now the default.

### Fixed

#### Your machines

- **An agent no longer starts on a different machine from the one you chose.** On the Mac, iPad and Windows, if that machine was still connecting or stopped answering, the palette quietly moved to another one. It now stays, says why nothing can start there, and waits for you to choose another.
- **A new tab starts its agent on the machine it is on**, even when a workspace on another machine has the same ID, as when `.pu/workspaces.json` was copied or committed.
- **New on a project's row starts on this computer even while its daemon is stopped**, instead of moving to another machine.
- **A change on another machine whose answer is lost says so**, and asks you to check before trying again. The machine was called unreachable, although it may have made the change.
- **A machine that just joined your mesh can be reached a few seconds sooner.**

#### Chats and triggers

- **A chat's triggers keep working after a restart when the project's agent program has changed.** Its checks run again at once. A trigger's message waits until you send the chat something, so the changed program never starts by itself.
- **Retry on a trigger's failed message gets the trigger going again** when the new turn completes. It used to stay paused, and resuming it sent the message a second time.
- **Turning off, removing or changing a trigger while the agent works on its message no longer runs the ones below right after.** They wait for the next finished turn.
- **Resuming one paused trigger no longer makes a trigger below it lose its turn.**
- `pu trigger add` without `--on` asks only for `--on`, not for `--preset` as well.
- **Answering a chat's pull request offer from the keyboard on the Mac and iPad moves the focus to the message field**, as on Windows.

#### iPhone

- **No more black corners above the keyboard** in chats, terminals and the browser.
- VoiceOver no longer reads two full stops after a message of yours that ends with one.

## [0.19.1] — 2026-12-24

### Fixed

- **A message to a working Claude chat reaches it at its next step again**, whether you or another agent sent it. With Claude Code 2.1.336 or later, each one waited for the turn to end and then took a turn of its own, so messages piled up.
- **A worktree removed on another machine no longer stays in the sidebar.** The Mac, iPad and Windows apps stopped following a project for good if a machine was out of reach at the wrong moment, or answered with an error. They now keep trying, less often while it keeps failing, and also check each project on your other machines every 30 seconds.
- **Removing a worktree that is already gone takes its row away**, on every app, instead of saying it wasn't found and leaving the row there.
- **On Linux, terminals and agents start again after the last one ends.** Where PurePoint keeps each agent in a cgroup of its own, ending the only one running made every later start fail with `SPAWN_FAILED: could not create the run's cgroup`, until the daemon restarted.
- **Cleaning up leftover worktrees keeps files Git doesn't track** when `status.showUntrackedFiles=no` is set. They were missed, and deleted with the worktree. Thanks to [sorcerai](https://github.com/sorcerai).
- **Stopping an agent also ends processes that ignore the request and outlive it**, such as a dev server. They kept running once the agent itself had exited; now they get the rest of the 5 seconds, then are ended. Thanks to [sorcerai](https://github.com/sorcerai).
- **On the Mac and iPad, recording ⇧⌘[ or ⇧⌘] as a shortcut says that the tab shortcuts already use it.** It was saved as ⇧⌘{ or ⇧⌘}, beside the one it clashed with. Shortcuts you saved that way are corrected once, when the app next starts, wherever the key is certain. If one with Shift and a symbol or number stops working, record it again. Thanks to [sorcerai](https://github.com/sorcerai).
- **Debug builds of the iPhone and iPad apps can register for notifications.** They called Apple's test environment `sandbox`, a name the push relay refuses; they now say `development`. If you set `PPPushEnvironment` to `sandbox` in your own build, change it to `development`. Thanks to [sorcerai](https://github.com/sorcerai).

## [0.19.0] — 2026-12-24

This release lets a chat carry on by itself: until its tests pass, until it says it is done, or while its pull request needs work.

### Added

- **A chat can act by itself when its turn finishes.** Add triggers to it from its header, on the Mac, Windows, iPhone and iPad, or with `pu trigger add`. A trigger sends a message, or runs a check and sends its output back if it fails: once, every time, or in a loop until the check passes or the agent says it is done. A loop always has a limit. It pauses with a reason when it reaches the limit, when the agent is stuck, or when you press Stop. This replaces the Ralph Loop plugin. See [Triggers](docs/guide/workflows/triggers.md).
- **A chat can follow its pull request.** When a chat in a worktree opens one, it offers **Subscribe to PR events**. Accept, and failed checks, merge conflicts, and reviews and comments from bots and people who can write to the repository are sent to the chat. Nothing is added unless you accept. After ten of these in a row without a message from you, they pause. PurePoint reads GitHub through `gh`, so run `gh auth login` on the machine that owns the chat. See [Pull request events](docs/guide/workflows/triggers.md#pull-request-events).
- **Agents & skills has a page of its own**, on the Mac, iPad and Windows, opened with the book beside the Settings gear. One list holds skills, prompts, agents, swarms and trigger presets. You can now change, duplicate and find a saved item, not only make and delete it. What you type stays with its item until you save it. On Windows you can now put a preset's triggers in another order.
- **An agent you start without a name names itself** from your first message, in a chat or a terminal: first your opening words, then a short title. A name you choose is never replaced. A Claude chat uses the title Claude gives it. For any other agent, and for one in a terminal, PurePoint asks the same agent for a title in a short hidden session, which sends it the start of your message once more. Most agents' hidden sessions are deleted afterwards; GitHub Copilot keeps its own on your computer. Qoder and Antigravity in a terminal keep your opening words.
- **Commit checks**: commands that must pass before Git commits or pushes in a project. List them in `.pu/config.yaml`, and turn them on for each machine in Settings › Commit checks or with `pu gate on`. A command that arrives or changes with a pull is off until you turn it on. They replace `pre_commit` and `pre_push` trigger files. See [Commit checks](docs/guide/workflows/commit-checks.md).
- **An admin can make another machine an admin**, without the recovery key: choose **Make Admin…** on its page in Settings › Machines & devices on the Mac or Windows, or tick the box as you approve it. In a terminal, run `pu mesh admin add <machine>`, or `pu mesh approve <code> --admin` as it joins. Only an admin that made the mesh or used the recovery key can do this. Any admin can end the role again with **Remove as Admin…** or `pu mesh admin remove`; the machine stays in the mesh. PurePoint names the machines that are out of date or can't be reached first.
- **You can see who is an admin and who added them** in Settings › Machines & devices on the Mac, Windows and iPad. On the iPhone, **Devices** marks the admins. Using the recovery key lists the other admins and lets you say who stays one.
- **The iPad and your other machines can use a machine's skills**, with the access they already have. Reading them takes permission to start agents there. Changing a project's skills takes file access to the project, and changing your own takes permission to open a shell in Home. Built-in skills stay read-only, and importing stays on the machine itself. Update that machine too.
- **`pu mode <agent> [mode]` changes a chat agent's mode**, its permission mode among them, on this machine or another with `--machine`. An agent that asks before every command can be moved on in one step instead of a `pu approve` per prompt. Without a mode it lists the ones the agent offers.

### Changed

- **Starting an agent never asks for a name**, on the Mac, iPad and Windows. Choose an agent, type a prompt or leave it empty, and press Enter. New worktrees still ask for theirs.
- **Trigger files are now presets**: lists of triggers to add to a chat with `pu trigger add --preset` or `pu spawn --trigger`. List them with `pu trigger preset list`; `pu trigger list` now lists a chat's triggers.
- **A project you add starts nothing by itself.** Its triggers arrive switched off, messages waiting in its chats stay there unsent, and its terminals show as ended, also when you remove a project and add it again. A project whose `.pu` folder, or a folder in it that PurePoint keeps chats, triggers or agent output in, is a link is not added; the error names the folder.
- **A chat whose file is in Git isn't reopened by itself**, and messages waiting in it stay unsent, with the reason. Chats in `.pu/conversations/` belong to one machine.
- **`pu prompt create`, `pu agent create` and `pu swarm create` no longer replace a file that holds another item.** If `review.md` holds a prompt named `Code Review`, `pu prompt create review` now fails and says so. Creating one under its own name still updates it.
- **Your own skills take the same access to change from another machine as a shell in Home.** File access alone is no longer enough, and a link in your skills folder no longer leads another machine out of it.

### Removed

- `pu trigger assign` and `pu spawn --no-trigger`. Use `pu trigger add` and `pu trigger pause`.
- The **Name agents automatically** setting.

### Fixed

#### Your machines

- **The recovery key makes a machine an admin the first time.** On a machine that had missed even one change to the mesh, the right key was refused. A machine that was removed from the mesh while it was off accepted the key, but no other machine did; now it says that it was removed.
- **A wrong recovery key says so where you entered it**, on the Mac and Windows: whether it isn't a recovery key or belongs to another mesh. The dialog stays open until the key is accepted. On Windows, Enter now sends the key; it did nothing before.
- **A machine with Full access can put the mesh's projects in order.** Only an admin could. A refused move says which machine refused it and what is missing.
- **"Remove from <machine>…" works.** The Mac, Windows, iPhone and iPad offered it for a project on another machine, and it was always refused. It needs Full access there, asks first as before, and keeps the folder, its worktrees and `.pu/`. Update that machine first.
- **An iPad with Full access puts the mesh's projects in order.** A move was lost when the app quit. It now shows and changes the order the hub keeps, as your machines do. Update the hub first.
- **A phone or tablet with Full access is shown as such**, not as "Custom access" because of older permissions that add nothing.
- Access given with an older version is brought up to date even if the first try fails, for example on a full disk.
- **Settings › Machines & devices says more plainly where you stand**: what your machine's access already lets it do, what an admin can do besides, where the recovery key was shown, and when a key stops working. Before making a mesh, it offers to join the one you already have. On the Mac and iPad, a refused change now says so in view, not at the top of a page you had scrolled down.
- **A chat message sent from another device is captioned with that device's name**, such as "from iPhone", instead of a long ID. A name the app doesn't know reads "from another machine".
- `pu mesh join` no longer says that a join was cancelled when it had just worked.
- **A machine too old for a request says it needs a newer PurePoint**, in the apps and `pu`, instead of a parser's error.
- **`pu --machine <name> projects add|clone|remove` takes that machine's own paths**: a `C:\...` path from macOS or Linux, and a `/home/...` path from Windows, were refused as not absolute.
- A machine that joins a mesh with no hub and no discovery always keeps the address of the machine that invited it. A crash at the wrong moment could leave it unable to reach any member.

#### Agents and commands

- **A finished command's output stays readable** with `pu read` until you remove its agent or worktree, after a daemon restart too. Before, it was gone about 30 seconds after the command ended. The last 1 MiB is kept, in a file only you can read and Git ignores.
- **A command that ended with exit code 0 shows as done**, not broken, and one that ended with another code as failed with that code, in `pu status`, `pu watch` and the apps' sidebars. A very quick command could also lose its exit code and show as broken.
- **A Claude agent in a terminal shows its status on Linux** when accounts there create files their group can write (umask 0002, the default on many distributions). It showed as unknown.
- **One project that can't be read no longer blocks commands to agents in the others.** `pu` refused every agent ID until you named its project.
- **An agent that uses a saved prompt starts with that prompt wherever you start it.** The command palette used the agent's own text when it had both.
- **Saving a prompt, agent or swarm changes the file that holds it**, also when the file has another name than the item in it. It used to make a second file beside the first, and deleting left the first there.
- When a project sets its own command for OpenCode, a stored OpenCode chat starts it once the chat runs, not when you open the chat to read it.
- On the Mac and iPad, an agent's new name that arrives while you are renaming its row shows as soon as you finish or press Escape.
- On Windows, Settings no longer shows a scroll bar on a section that fits.

#### Files and the daemon

- **A browser tab opens again on the iPhone after its machine closed it to save memory.** It showed "no tab" with a Reopen button that did nothing.
- **Restarting the daemon always starts it again.** If it was starting another program at that moment, it could stop and not come back. The same goes for starting it by hand right after a crash.
- The daemon answers more steadily when the disk is slow.
- `pu-engine &` in a terminal no longer stops as soon as it starts, waiting for the terminal.
- When the daemon is older than the CLI, the refusal says how to restart it.
- The worktree trash only ever deletes worktrees PurePoint put there, also when `worktrees.dir` names a folder that had a `.trash` of its own or is a link.
- Saving a project's settings, agents, swarms, templates or presets replaces a link in its `.pu` folder with a file, and never writes through it.
- Copying env files into a new worktree skips links the repository tracks and folders that lead out of the worktree. `pu spawn` says what it didn't copy; your own untracked links keep working.
- Whatever a commit or push check leaves running is stopped when the check ends.
- Creating a worktree from a remote branch waits for another fetch of that branch with Git 2.51 to 2.53 too, instead of failing.

## [0.18.6] — 2026-12-23

### Changed

- **iPhone: a quieter home screen.** Long-press a machine, project, worktree or agent and choose **New…** to start something there; the + on every row is gone. An agent's state is now one icon: **?** for a question, **!** for a permission, a spinner while working and a check when finished. This needs the next iPhone app build.

### Fixed

- **The cursor in a terminal no longer jumps to the top left corner**, where what you typed first appeared over the text there. It could happen whenever a terminal was opened, resized or reconnected.
- **A browser pane's page is no longer squashed** to part of the pane. It could happen when any other browser tab closed, including one an agent had open in the background.
- **Chat messages no longer show above the context bar** under the header as you scroll.
- **New Tab on the iPhone and iPad opens again** instead of saying "Not allowed on" your machine, and lists your saved agents. Saved prompts and a review's branches and commits also load again. Update PurePoint on each machine the phone or tablet uses: there is nothing to grant again.
- **`pu spawn --template` works on another machine** in your mesh without an extra grant.
- **The recovery key makes a machine an admin the first time.** On a machine that had missed even one change to the mesh, the right key was refused. A machine that was removed from the mesh while it was off accepted the key, but no other machine did; now it says that it was removed. When the hub has newer changes that don't arrive, it says so and what to do, and a machine being removed has no say.
- **A wrong recovery key says so where you entered it**, on the Mac and Windows: whether it isn't a recovery key or belongs to another mesh. The dialog stays open until the key is accepted, then the page says that the machine is an admin.
- **Enter sends the recovery key on Windows.** It did nothing before.
- **A change that is refused in Settings › Machines & devices says so in view** on the Mac and iPad. The message was at the top of the page, out of sight when you had scrolled down to the button.
- **Access given to a device on v0.16 shows as View, Control or Full access again** in Settings › Machines & devices, instead of a list of operations.

## [0.18.5] — 2026-12-23

This release is about using every machine you own: an agent can run a build or a test suite on another machine in your mesh as easily as here.

### Added

- **`pu spawn --at <machine>` clones the project there** if that machine doesn't have it yet.
- **`pu wait` works on a terminal running a command.** It returns when the command ends, with the command's exit code.
- **`setup` in `.pu/config.yaml`** makes each new worktree ready before anything starts in it, for example `setup: bun install`. If it fails, you see its output and the worktree is removed.
- **`env` in `.pu/config.yaml`** lists the variables a project needs, by name. You set the values once on each machine, and starting an agent in a new worktree tells you which ones that machine is missing.
- **`pu status --mesh`** shows each machine's operating system, and whether it has the project you are in.
- **Agents know when to use another machine.** The `pu` skill tells them how to run heavy work elsewhere, to use the machine you name, and to say which one they used and why.

### Changed

- **`.pu/config.yaml` can be shared in git.** Your own agent commands and launch args are now saved in `.pu/config.local.yaml`. Keep that file out of git: the [configuration guide](https://purepoint.dev/docs/guide/configuration) has the two `.gitignore` lines.
- **Agents and the commands they run give way to your own work** when the machine is busy. Terminals you open yourself keep normal priority.
- **When the disk is low, PurePoint also clears old Next.js caches** in its worktrees, when nothing is using them (Mac and Linux). It never touches your own checkout.

### Fixed

- **Linux: a build that runs out of memory no longer stops the daemon and every agent.** Only the process that used the memory is lost. The daemon updates its installed service by itself.
- **`pu spawn --at` run from inside a worktree starts from that worktree's code**, not from the main checkout's.
- **`pu status --mesh` counts chats** as well as terminals in each machine's running agents.

### Known limits

- `pu spawn --at <machine>` sends your last commit. Changes you haven't committed stay here. PurePoint warns you about them when you run it from a worktree, but not from the main checkout.
- On Windows, PurePoint doesn't clear Next.js caches.

## [0.18.1] — 2026-12-23

### Added

- **iPhone: your whole mesh, with no machine to pick.** PurePoint connects by itself and shows every machine, project and agent. If the machine it is using goes away, it moves to another.
- **Rename or remove a machine from the sidebar** on the Mac and Windows: right-click it. This works when the machine is offline too.
- **iPhone:** the home screen has **Machines** and **Projects** headings.

### Changed

- **Settings is a dialog again** on the Mac, iPad and Windows, larger than before, with your workspace still visible behind it.
- **On the Mac, ⌘W closes the current tab** instead of the whole window. To close the window, use its red button or **File › Close Window**.
- **iPhone:** Devices shows the state of each machine. There is nothing to open or close.

### Fixed

- **`pu spawn` starts your `defaultAgent`** when you don't name an agent, and works with prompt files and templates that don't name one.
- **iPhone:** a machine that is off or slow no longer delays the others. It shows as offline or connecting while the rest fill in.
- **iPhone:** when none of your machines can be reached, Home says so, keeps showing what it last knew, and keeps trying.
- **iPhone:** tapping a notification while the app is closed opens its agent.

### Known limits

- The iPhone sees every machine through the one it is connected to. A machine that one can't reach shows as offline, even if the iPhone could reach it directly. Tapping a notification from that machine still connects to it.

## [0.18.0] — 2026-12-22

### Added

- **Any machine in your mesh can serve your iPhone and iPad with nothing extra installed.** The daemon does it itself, so the desktop app doesn't need to be open, and a Linux server no longer needs the separate phone access download, or the glibc 2.28 and `libatomic` that came with it.
- **A machine joins your mesh with a code.** Add it from Settings, or run `pu mesh invite` on any machine in the mesh and the `pu mesh join <code>` it prints on the new one, then approve it on an admin. The code works once, for 15 minutes. A machine you removed can join again: it gets a new key by itself.
- **Manage your mesh from Settings**, on the Mac, iPad and Windows: choose what a phone or tablet can do and on which machines, at any time. On the Mac and Windows you can also make a mesh, choose its hub, become an admin with the recovery key, and leave. When two admins' changes conflict, a notice offers a way to settle it.
- **Rename a machine.** An admin can rename any machine in the mesh from Settings › Machines & devices or with `pu mesh rename`. Every machine shows the new name, and each app now calls itself by its mesh name too, so a Windows PC no longer shows as "Windows" on itself and as `DESKTOP-…` everywhere else.
- **The iPad works over your mesh.** Every machine in the mesh is in its sidebar, with its projects, terminals, files and chats, as far as each machine lets this iPad. The iPad keeps one session open and reaches the other machines through it. When that machine can't be reached, it moves to the next one by itself.
- **Mesh machines push to the iPad**, as they do to the iPhone, when they allow it. Tapping a notification opens the agent on its own machine, also when the tap launches the app.
- **Sign In… in the browser pane.** When a page asks for a passkey or sends you to Google, which don't work in the pane, the pane says so and offers **Sign In…**: a browser window opens on that page. Click Done when you're finished, and the pane is signed in. On the iPhone, the iPad and panes of another machine, it says which machine to sign in on.
- **`pu status --mesh` shows each machine's load**: CPU load against its cores, memory, free disk, running agents, and whether it is building or on battery (`stats` in `--json`). A machine that doesn't report shows "—". The `pu` and `pu-orchestrate` skills explain how to choose a machine for heavy work.
- **Eighteen more agents work as chats:** pi, Antigravity, MiniMax Code, Cursor, GitHub Copilot, Grok Build, Gemini CLI, Kimi Code, Qwen Code, Droid, Kilo Code, Qoder, Auggie, Goose, Kiro, Cline, Devin and Mistral Vibe. One that is installed appears by itself wherever you start an agent, with its name and, for all but pi, a **Sign in** button. **Most of these have not been tried signed in.** pi has been run in whole conversations, with a scripted model. Twelve others have only answered PurePoint's opening handshake, signed out, and Goose, Kiro, Cline, Devin and Mistral Vibe have not been run at all, so expect rough edges. [Chat agents](docs/guide/chat-agents.md#which-agents-work) says how far each was checked.
- pi chats can ask before running a tool, which pi itself never does: a new chat starts without asking and says so, and you switch its mode to **Ask**. It keeps asking when you resume, fork or open another session from it. Chats need pi 0.99.0 or later. They also resume, fork from a message, compact, rename, steer and list earlier sessions.
- Terminal pi, Copilot and Gemini agents resume their own conversation after a restart. `pu read` reads pi's conversation, and shows the terminal text of any other agent it has no reader for instead of failing.

### Changed

- **Settings is a page** in the main window, with Back to workspace, instead of a dialog. **Machines & devices** replaces Devices: your machines, phones and tablets in one list, each with its own page.
- **Hundreds of conversations at once between machines.** One connection between two machines, or between a phone or iPad and a machine, now carries hundreds of growing conversations. A memory budget replaces the fixed limits on how many could be open: when it is full, new ones wait instead of being refused. Long conversations, files and diffs arrive in pieces, so a terminal beside them stays responsive.
- **Changes to your mesh reach every machine by themselves.** When an admin adds, removes or renames a machine or changes what one may do, the machines pass the new policy to each other, with or without a hub, and keep trying those that are offline.
- **Two admins changing the mesh at the same time no longer goes unnoticed.** Everything either admin revoked is refused at once. An admin's next change settles the conflict; check your grants afterwards, since only one admin's are kept.
- Turning the hub on, off or moving it works while the current hub is unreachable.
- **Sign in to a site once per machine.** Every project's browser panes and agents now share one browser and its sign-ins, so an agent in any project on that machine can use a site as you once you have signed in. Tabs still belong to their project: no other project can see or use them. Dev servers on `localhost` now share cookies between projects, as in any browser.
- While you sign in, every project's browser pauses, and its agents are told to wait. When you're finished, all your pages come back by themselves. Agents are told to ask you to use Sign In… rather than for a password.
- Only the machine itself can start or end its sign-in. A request from another machine, an iPhone or an iPad is refused, whatever it is allowed to do there.
- **The iPhone and iPad talk to your machines' daemons directly.** A device opens one session to a machine and reaches every other machine through it, each with this device's own grants there. A dropped session reopens by itself.
- An iPhone or iPad that can't connect says why, and what to do. One that was removed from the mesh, or whose certificate expired, stops trying and says how to add it again. One that a machine doesn't know yet says to let that machine sync, then try again. It also says when a machine is busy or restarting, or needs a PurePoint update.
- The iPhone registers for push with every machine in the mesh whose grants include it, not only those the open machine knows.
- **The sidebar starts with your machines**, then your projects, on the Mac, iPad and Windows. The Point Guard and Agents rows above them are gone.
- **The Agents hub moved into Settings › Agents**, on the Mac, iPad and Windows, together with the agent settings that were already there, now under **General**. The other tabs are Skills (Mac and Windows), Prompts, Agents, Swarms and Triggers. The Settings window can be larger to fit them.
- On the iPad, a row's + shows only under the pointer or on the selected row, as on the Mac. **New Agent…** is also in the row's menu.
- The "Use point guard names" setting is now called **Name agents automatically**. It keeps the value you chose.
- `--machine` takes `local` or a machine in your mesh, and `--project` is then the project's folder on that machine. `pu --machine <name> --project <folder> spawn` starts a new worktree at the commit that machine's checkout is on, or at a full commit ID given with `--base`.
- `pu mesh device invite`, `pending`, `approve` and `refuse` are now `pu mesh invite --phone`, `pu mesh pending`, `pu mesh approve` and `pu mesh refuse`, for machines, phones and tablets alike.
- The View access level includes reading a machine's load. An admin updates View, Control and Full access given under v0.17 once, by itself.
- A chat you fork or open from another one starts in that chat's mode, with every agent. Before, it started in the agent's default mode.
- An agent you added yourself under one of those names, such as `pi` with the command `pi`, now opens as a chat. To keep it in a terminal, set `mode: terminal` on it in the project's `.pu/config.yaml`, or start it with `pu spawn --terminal`; Settings has no switch for it.

### Removed

- **Point Guard**: its chat, sidebar row, tabs, settings and keyboard shortcuts in the Mac, iPad, iPhone and Windows apps, and the copies of Pi and Node.js that PurePoint shipped to run it. The `pu-orchestrate` skill covers directing other agents, and Pi still works as an agent you install yourself. The daemon and apps delete what Point Guard saved when they start, including its Keychain and Windows Credential Manager items. `~/.pi/agent` is never touched.
- **`pu phone`**, and the installer's `PU_WITH_PHONE` and `PU_PHONE_ARCHIVE` settings. The daemon serves phones itself.
- **The phone access downloads.** Releases no longer include `purepoint-pointguard-<version>-x86_64-linux-gnu.tar.gz` and `purepoint-pointguard-<version>-aarch64-linux-gnu.tar.gz` (with their `.sha256` and `.minisig` files) or `purepoint-<version>-point-guard-npm.cdx.json`, and the Linux archives no longer contain `pu-point-guard-lock`.
- The sidebar's location filter (All Locations, Local or one machine), on the Mac, iPad and Windows.
- **SSH machines**: `pu machine`, `pu daemon proxy`, `pu mesh join --ssh` and `--stdio`, `pu mesh relay`, `--push-ssh`, `pu doctor --machine`, and SSH names in `--machine` and `--at`. In the apps: adding a machine over SSH, Enrol, Trusted SSH and Start Daemon.
- `pu mesh sign`, `pu mesh join --request` and `--bundle`, `pu mesh policy push` and `pu mesh policy apply`. Machines join with a code, and policies spread by themselves.
- The Home button on each machine in Settings. Use the machine's + in the sidebar.

### Fixed

- Your messages no longer cover the context and compaction bar under the chat header as they scroll past (Mac, iPad and iPhone).
- With the experimental virtual transcript on, the compaction divider says what the compaction freed (Mac).
- On the Mac, a change to a project's worktrees or layout made just as the project opens is no longer missed, and the Review tabs' label no longer wraps onto several lines.
- A project's ahead and behind counts come back by themselves after a slow read. Before, they could stay missing until the next commit or fetch.
- `pu status --mesh` and the apps say when another machine doesn't know a new one yet, instead of an error.
- The iPhone no longer shows a "Browser" row when no browser is open. It lists a browser only while its tab is open on the machine, and never one left behind by a removed worktree. A device allowed only to view agents and terminals can now list a project's open browser tabs, and still can't drive one. That needs this version on the machine too; until then, a view-only iPhone keeps showing a closed browser's row.
- Removing a worktree also removes the file and browser tabs left open in it from the project's saved layout, on the Mac and Windows. Before, they stayed saved with no sidebar row to show or close them. This happens only when the machine that owns the project is online, is reached directly rather than through the hub, and has just reported that the worktree is gone. Tabs with unsaved edits are kept.
- Withdrawing a phone's or tablet's push permission stops its notifications from that machine. Before, they kept coming, and the device couldn't remove its own registration; now it always can.
- On Windows, a laptop with a touchscreen no longer shows + on every sidebar row. A row's + shows on hover, on keyboard focus or when the row is selected.
- `pu spawn --terminal --plan` no longer tells agents other than Claude to use a tool only Claude has; it asks them for a plan first.

## [0.17.0] — 2026-12-21

### Added

- **One set of skills for every agent**, whichever harness runs it: Claude Code, Codex or OpenCode. Your skills live in `~/.agents/skills` and a project's in its `.agents/skills`; Codex and OpenCode read those folders, and the daemon links each skill into `.claude/skills` for Claude Code. A Claude-only skill you keep in `~/.claude/skills` is left alone. PurePoint's own skills, `pu`, `pu-orchestrate` and `pu-design`, are installed for every harness and update with the app; a skill of yours with the same name is never overwritten. `pu skills` lists them all, grouped as PurePoint's, yours and the project's.
- **A Skills tab in the Agents hub**, on macOS and Windows: the hub's first tab. It lists every skill, PurePoint's, yours and the open project's, and opens the one you pick in the file editor. PurePoint's skills are read-only, and **Duplicate to edit** makes a copy you can change. **+** starts a new skill for every agent or for one project. With no skills of your own yet, **Bring in existing skills** copies in a folder of skills, skipping names already taken. When the one-time merge found differing copies of a skill, a banner lists each copy with where it came from and when it changed, and **Keep this** settles it after naming the copies it deletes.

### Changed

- The sidebar has a **Machines** heading above your machines and a **Projects** heading above your projects, on the Mac, iPad and Windows. The collapsed sidebar shows no headings.
- PurePoint calls every computer a **machine**, in the apps, the CLI's help and output, its error messages and the docs: "Add machine…", "This machine", "Every machine" in the mesh and grant screens, and `pu spawn --at <machine>`. Devices (phones and tablets) are still devices.

### Removed

- **Schedules.** `pu schedule`, the daemon's scheduler and the Schedule calendar in the Mac, iPad and Windows apps are gone; use your agent harness's own scheduling instead. The daemon deletes `~/.pu/schedules/` and each project's `.pu/schedules/` when it starts. Triggers and swarms are unchanged. If your repository committed `.pu/schedules/`, commit the deletions Git now shows.
- **The project channel.** `pu channel` and the Channel views, tabs and unread badges in the Mac, iPad and Windows apps are gone. The daemon deletes each project's `.pu/channel.json` (and `~/.pu/channel.json`) when it starts, and the apps delete their saved channel drafts.
- **The PurePoint Claude plugin.** The `pu`, `pu-orchestrate` and `pu-design` skills replace it, and the installers on macOS and Windows no longer set it up.

### Fixed

- An agent flooding its terminal with output no longer holds up status for every other agent on that machine. The sidebar's status took up to a third of a second while one agent printed as fast as it could; it now takes about a millisecond.
- A sign-in in the built-in browser just before it stops (when it goes idle, its last tab closes or the daemon stops) is no longer lost on a busy machine. The browser now gets 20 seconds instead of 5 to save it before it is stopped.
- On macOS and Linux, an agent's terminal closes when the agent exits. A command the daemon started while the terminal was opening, such as a git command, could keep it open, so shutting down waited on it.

## [0.16.7] — 2026-12-21

### Fixed

- On Windows, long release notes no longer push the update window's buttons off the screen. The notes scroll and Install Update stays in view. Settings no longer runs off the bottom of a short window either.
- A terminal printing fast on another computer no longer slows everything else you do on that computer, such as the sidebar's status. Its output and your other requests now take turns on the connection.

## [0.16.6] — 2026-12-18

### Changed

- Your phone or tablet now reaches every computer in your mesh through the one it's connected to. Before, it saw only that one computer. Each request reaches the other computer as the phone's, and that computer allows it only when the phone and the computer it came through may both make it, so the phone never gets more than you granted it. Update every computer: one still on an older version refuses requests that come this way.
- The iPhone's list matches the Mac's: your computers by name at the top, each holding the sessions running at its root, with + to start one there; then your projects, with no row for the main checkout. Every session and worktree under a project ends in its computer's icon, in that computer's color. The Home group is gone.

## [0.16.5] — 2026-12-18

### Changed

- The sidebar no longer names a computer on every row. A worktree or session on this computer carries nothing; one on another computer ends in that computer's icon, with its name on hover. Each computer's icon has its own color, the same at the top of the sidebar and on its rows, and the same on every device. On the Mac, iPad and Windows.

## [0.16.4] — 2026-12-18

### Added

- Start an agent or a worktree on any of your computers from the palette. Its naming and prompt step now says "on <computer>": pick another computer from that menu, or press Ctrl+Tab (⌃Tab on a Mac) to step through them. It starts on the computer of the row you opened it from. A computer that doesn't have the project yet is offered as "(clones first)": choosing it clones the project there, into the folder that computer suggests, and then starts. On the Mac, iPad and Windows.

### Changed

- The sidebar on Mac, iPad and Windows lists your computers by name at the top, above the projects. Each computer's row holds the sessions running at its root, and its + starts one there. A disconnected computer offers Connect on its row's menu. The **Home** group is gone.
- A project row is the project itself: there is no separate row for its main checkout, and it names no computer. Right-click it for each checkout's actions (named by computer when the project is on several), Open at…, and Move Up/Down. Its unread channel count shows whether the row is open or closed.
- Every worktree and session under a project names the computer it runs on.
- Checkouts no longer show `↑n ↓m` against their upstream.

### Removed

- The location picker in New Worktree, which appeared only for projects already checked out on more than one computer. The palette's computer choice replaces it.

## [0.16.3] — 2026-12-17

### Changed

- Joining a mesh now means you can use it. A new mesh lets every computer spawn agents and terminals, type into them and stop them, open projects and use Home on every other computer, and a phone or tablet you approve gets the same on every computer (Manage). Before, a new computer could only look at the others, and an approved phone defaulted to View, so spawning from a phone failed with "available only to local clients or with a grant". Restarting, updating and waking another computer still need their own grant, and an admin can still narrow any member. An existing mesh keeps its permissions: on an admin, run `pu mesh grant --from '*computers' --to '*computers' --preset manage` and `pu mesh grant --from '*devices' --to '*computers' --preset manage` to give it the new default.

### Fixed

- Home works again on a Mac whose disk was renumbered by a restart or a macOS update. Home recorded the disk's device number when it was first opened and refused to start anything once that number changed, so its launcher offered only "Add Project…". It now checks only that your home folder is still at the same path.
- On iPhone, the + on a project row lines up with the + on the rows under it again. It sat further left since the project-first sidebar.

## [0.16.2] — 2026-12-17

### Added

- **Convert…** in a project's context menu, on Mac, iPad, iPhone and Windows, for a project that still needs the one-time worktree manifest conversion (the warning triangle). It previews what will change, asks you to confirm, then converts the project on its own computer, including another computer of your mesh. It needs the same permission as reopening a project there. From a terminal, `pu --machine NAME --project PATH migrate-worktrees` does the same.

### Changed

- The sidebar is one workspace tree on every device. Branch rows no longer carry a computer badge; a row names its computer only when the same branch is checked out on two or more computers. The All Locations filter still narrows the tree to one computer.
- The sidebar's Computers section is gone. Each computer's controls (Home, Connect/Disconnect, Start Daemon, Show Hidden Projects, Connection Log…, and its last error) are on its row in Settings › Devices.
- Running Home sessions from every computer are listed in a **Home** group after the projects. Its + starts a Home session on this computer. When two computers have Home sessions running, each session names its computer.
- On iPhone, the connection header (with "Key A"), the location pills and the Computers section are gone; the Devices footer stays. Mesh screens use shorter text.

### Fixed

- On Windows, `pu` run from an SSH login as an administrator (an elevated session) reaches your own daemon again, which also makes `pu mesh join --ssh` work for Windows machines. Every command failed with "daemon did not start within 3 seconds", and the daemon logged "rejecting connection from another user". Other users are still refused.
- A chat pane dragged narrow keeps its whole layout inside the pane. On macOS the mode, model and effort chips under the message box kept their full width, so the chat was laid out wider than the pane and clipped on both sides: the header, transcript, your messages and the composer controls were cut off. On Windows those controls wrapped onto a second row. They now stay on one row, and their labels truncate as the pane narrows: mode first, then effort, then model.

## [0.16.1] — 2026-12-16

### Fixed

- In the macOS and iPad apps, the chat's mode, model, effort and Options buttons under the message box sit in one row again. In v0.16.0 they were stacked in a column.

## [0.16.0] — 2026-12-16

### Added

- A mesh can have a hub: `pu mesh hub on --address <host:port>` on an admin makes this computer the hub (`pu mesh hub set <computer> --address …` names another, `pu mesh hub off` removes it). Every other computer keeps one link to the hub, reconnecting by itself after network loss, sleep or a hub restart, and gets new mesh policies through it. `pu mesh hub presence` shows who the hub reports online, and `pu mesh status` shows the hub and whether this computer is linked. Losing the hub never stops a computer's agents. Computers that can't reach each other directly, such as one behind a home router, now reach each other through the hub: the hub only passes the encrypted session along and can't read or change it, and a direct path is still preferred whenever one answers. `pu status --mesh` shows whether each computer is reached `direct` or through the `hub`.
- In the macOS and Windows apps, every other computer in your mesh appears in the sidebar beside your SSH machines, with its projects, agents and terminals, reached through this computer's daemon with no SSH setup. A computer that is both in your mesh and added over SSH shows once, through the mesh. Its row says why when it can't be used, in plain words such as "Can't reach studio" or "Removed from the mesh", and Start Daemon and Remove Machine are never offered for it. A refusal that only a new mesh policy can fix waits for one rather than asking again and again, and a computer this computer's own daemon can't reach for a moment is not shown offline until it has missed three times. The same words replace the raw codes when another computer refuses an action, with the grant command to copy when an admin can run it, and no "Ask an admin" when no grant could allow it. Settings › Devices has a Mesh section listing every member: each computer's state, whether it is reached directly (with its address) or through the hub, its round trip, PurePoint and policy versions, when it was last seen and which routes it tried, plus each member's admin mark and certificate expiry. A computer whose mesh endpoint this computer's daemon couldn't open shows a warning there, and a computer also added over SSH can have that SSH entry removed from its mesh row. Actions another mesh computer doesn't allow this one, such as removing a project or killing agents there, are greyed out with the reason ("Not allowed on studio") before you try them. On an admin computer, each member's row in Settings › Devices lists its grants and offers Grant… (View, Control or Manage, on every computer or one), Revoke… for each grant, and Remove from Mesh…; revoking and removing ask first. When another computer refuses an action an admin computer could allow, its message offers Grant…, which shows the grant and signs it once you confirm.
- In the macOS and Windows apps, Settings › Devices can add a phone or tablet to your mesh: **Add a phone or tablet…** shows a single-use QR code that works for 5 minutes, on any computer in the mesh. Phones and tablets that used a code are listed under **Waiting to join** with a short code the phone also shows, and when the invite was used. On an admin computer, **Approve…** asks you to check that the phone shows the same code, then adds it with View, Control or Manage on every computer or one; **Refuse…** turns it away.
- In the macOS and Windows apps, Settings › Devices lists each phone or tablet's open connections to this computer under its row (when it connected, and from where or through the hub), and they go as soon as it is removed from the mesh. When this computer can't take phones and tablets, Devices says why.
- In a mesh with a hub, the project order and the last place you created a new worktree in each project are kept on the hub, so every computer in the mesh shows the same order and starts New worktree where you last chose, in the macOS and Windows apps. A computer that was offline catches up within five minutes of coming back. Without a hub, each computer keeps its own. A change made while the hub can't be reached is undone, with the reason shown.
- In the macOS, iPad and Windows apps, a chat message from another computer in your mesh is labelled "from <computer>", with that computer's name from your mesh roster, or its mesh ID when the app doesn't know the name. What the other computer only claims, such as an agent name, isn't shown.
- Compaction is visible while it runs: in place of the typing dots the chat says "Compacting the conversation · 0:21" and that the agent is summarizing earlier messages to free its context, so a compaction no longer looks like a long call. Afterwards the divider says what happened, as far as the agent reports it: "Compacted automatically · 165k → 13.6k tokens · 0:24".
- A hub can run with nobody signed in: `pu mesh hub on --headless` first installs the daemon as a service that starts at boot and restarts after a crash (a systemd user unit with linger on Linux, a LaunchAgent on macOS, a boot scheduled task on Windows), then makes this computer the hub. `pu mesh status` shows the service and `pu daemon uninstall` removes it. The install refuses to run as root or under `sudo`. A Mac's LaunchAgent starts only once its user is logged in, and automatic login isn't available with FileVault on, so a Mac hub with FileVault doesn't come back by itself after a reboot; see the [mesh hub guide](docs/guide/mesh-hub.md).
- An admin can restart, update and wake another computer in the mesh: `pu mesh restart <computer>` restarts its daemon (its agents stop and can be resumed once it is back), `pu mesh update <computer>` installs a published release there and restarts it (only for a daemon installed by the release installer in `~/.pu/bin`), and `pu mesh wake <computer>` sends a Wake-on-LAN packet from the hub or another online computer on its network, to the addresses that computer reported to the hub. Each needs its own grant (`daemon_restart`, `daemon_update`, `wake`). In the macOS and Windows apps, a member's row in Settings › Devices offers **Restart Daemon…**, **Update…** and **Wake**.
- `pu mesh recover` makes this computer an admin with the mesh's paper recovery key, which `pu mesh create` prints once and never stores. Revoking an admin also needs the recovery key: `pu mesh revoke` asks for it, and the last admin can't be revoked. Before either, a computer linked to the hub first catches up with the hub's newest policy, and refuses while still behind.
- Run an agent on another computer in your mesh: `pu spawn --at <computer>` starts it in that computer's own checkout of the project, found by project ID (the project must be registered there), and needs the `spawn` grant there. A new worktree starts at exactly the commit your base names here (`--base`, else the current branch), never at a branch tip that moved: that computer uses the commit if it has it, else fetches it from its remote, then from the hub's mirror, and refuses with `SOURCE_UNAVAILABLE`, creating nothing, if no source has it. A spawn whose answer is lost is retried once, and the CLI prints `--op-id <id> --base <commit>` to repeat it safely: the computer answers a repeat from its record and never starts it twice. `--at local` and `--at <ssh machine>` work too. `pu play <computer>:<agent-id>` resumes an agent there.
- `pu projects location` lists where a project can run (this computer and each mesh computer, with its state, its checkout and whether you may spawn there) and `pu projects location <computer>` sets the default. The New worktree picker in the macOS and Windows apps takes the same list: a computer that can't be reached, or where you have no `spawn` grant, is greyed out with the reason, and a Mac checkout in a folder macOS guards (Desktop, Documents, Downloads, iCloud Drive) shows a warning.
- A mesh hub keeps a mirror of each project it has a checkout of, so computers can start worktrees at commits that were never pushed, or while the origin can't be reached. `pu spawn --at` first puts a base commit no remote branch contains into the hub's mirror (`--no-publish` keeps it on this computer); the mirror never pushes to the origin. Reading the mirror needs `mirror_fetch` (in the Control preset), and adding to it `mirror_push` (in Manage). Each mirror holds at most 8 GiB, a hub at most 64 mirrors and 64 GiB, and kept commits expire after 30 days. Turn it off with the `hubMirror` setting. See [Project mirror](docs/guide/mesh-hub.md#project-mirror).
- An SSH machine can join your mesh: on an admin, `pu mesh join --ssh <machine>` (or **Enrol** on its row in Settings › Devices, on Mac and Windows) enrols a machine added with `pu machine add`, with the SSH login as proof of control. SSH is then one of the mesh's routes to it, alongside direct and the hub. A machine that is both in your mesh and added over SSH is used through the mesh.

### Changed
- Worktrees now live outside the project folder, in `~/.pu/worktrees/<project>-<hash>/<id>`, so a project's own tools (file watchers, search, test runners, bundlers) no longer see a copy of the repository for every agent. Set `worktrees.dir` in `.pu/config.yaml` to keep them somewhere else. On its first start after the update the daemon moves every worktree from `<project>/.pu/worktrees` there by itself, with its uncommitted work, and carries agent conversations along, so `pu read` and resume keep working; a worktree whose agent is running moves once the agent stops. A worktree it cannot move is logged in `~/.pu/daemon.log` with the reason. Files tools found by walking up from a worktree into the main checkout, such as its `.env`, `.cargo/config.toml` or `node_modules`, are no longer found: copy or link what a worktree needs.
- The agent chat header stays on one line at every pane width. As the pane narrows, the status pill keeps only its dot (and a running turn's timer), "Limit 87%" becomes "87%" and then its clock icon, and the plan, background shells and cost move into the ⋯ menu, under Usage…. Only the title shortens; no pill wraps its text onto two lines. On Mac, iPad, iPhone and Windows.
- How full the context is now shows as the header's bottom border: a line that fills from left to right, green with room, amber and then red as it nears the point where the agent compacts, with a red mark at that point. Hover over it for the numbers ("110k of 200k · compacts at 167k (57k left)"), or click it to open Usage. The mark appears only where the agent reports its compaction point: Claude Code does; Codex and ACP agents don't, so their line has no mark rather than a guessed one. The context ring chip is gone.
- **Breaking:** a mesh's admins are now a set signed by its recovery key. The root key only issues certificates, and each admin signs policies with its own computer's key. Policies are ordered by admin generation first, then version. A mesh made before this release can't be read and must be made again (see [Upgrading from v0.15](#upgrading-from-v015)). `pu mesh admin add --ssh` and `pu mesh admin import` are gone: make another admin with `pu mesh recover`. A computer whose certificate the mesh's member list doesn't name gets no session and no access; unlisted computers no longer get the default reads.
- iPhones and iPads reach computers only as mesh devices, over their own encrypted device session, directly or through the hub, with no Tailscale and no pairing code. Point Guard chat, push, workspaces, conversations, the browser, agents and terminals all go over that session, and the iPad drives agents and terminals the same way as the iPhone. Each computer serves at most 16 devices at once, 4 sessions per device and 32 requests in flight per device, and limits how fast new devices can ask to join.
- Only a **trusted** SSH machine gets its daemon forwarded as is: trust one with `pu machine trust <name>`, or the **Trusted SSH** switch in Settings › Devices. Any other SSH machine is reached only once it is in your mesh, and is refused with `NOT_ENROLLED` until then.
- On Windows, the mesh's root key is sealed for this computer (machine-scoped DPAPI) in a file only you and the system can read, so a hub started at boot with nobody signed in can still approve joins. A root key sealed by an earlier version is resealed the first time it is opened.
- The daemon protocol stays at version 24, but mesh policies and the mesh status stream changed: update the app, CLI and daemon together on every computer in your mesh.

### Removed

- Pairing a phone or tablet with a one-time code is gone from the macOS and Windows apps. Phones and tablets now join your mesh from Settings › Devices (**Add a phone or tablet…**), and Devices lists them only in its Mesh section. The old Phones & tablets list, its access menu, Revoke and Home toggles, and the pairing QR from the sidebar's Add device button are removed. On the Mac that button now adds a computer over SSH.
- Pairing by code is gone from the iPhone, the iPad and Point Guard's bridge too, with its LAN and Tailscale listeners. On Linux and Windows hosts, `pu phone pair`, `pu phone devices`, `pu phone grant`, `pu phone grant-home`, `pu phone rename` and `pu phone revoke` are removed; `pu phone` now only runs Point Guard for mesh devices. Add phones and tablets with `pu mesh device` or from Settings › Devices.
- `pu mesh sign --stdio` and joining by SSH from the joining side (`pu mesh join --ssh <admin>`) are gone. Run `pu mesh join --ssh <machine>` on an admin instead.

### Fixed

- Closing the last tab of the project's browser on Windows and Linux could lose a sign-in made in the last 2 seconds, and the session cookies that keep you signed in, because Chrome quits by itself when its last tab closes. Closing the last tab now closes the browser the way an idle stop does, saving both.
- On macOS, the daemon no longer holds up other requests while it starts or stops watching a project's git settings.

## [0.15.1] — 2026-12-14

### Added
- A chat message sent from another computer in your mesh shows which computer sent it, as that computer's verified mesh ID, and nothing that computer could only claim: an agent ID it names, or that it was typed in the app here, is dropped.
- `pu status --mesh` shows every computer in your mesh at once, this one first: whether it answered, its PurePoint protocol, and its agents as `<computer>:<agent-id>` addresses you can paste into `pu read` or `pu send`. Computers are asked in parallel, all within one 3-second limit (`--timeout 1` to `30`) however many there are, so one that is asleep or offline shows `timeout` or `unreachable` without holding up the rest. `--json` gives the same per computer.
- Reach an agent on another computer in your mesh by its address, `<computer>:<agent-id>`: `pu status --agent`, `pu read`, `pu logs`, `pu send`, `pu wait`, `pu attach` and `pu kill --agent` (or `pu kill --worktree <computer>:<worktree-id>`, which finds the worktree's project there) all take one. The computer is a mesh member's name or ID; `local` always means this computer, and a name registered only with `pu machine add` works like `--machine`. The request goes through this computer's daemon over its mesh session, and the other computer alone decides whether it is allowed. A remote `pu send` asks once whether the agent is a chat or a terminal, then sends exactly one message, so a refusal never spends a second attempt; if the answer is lost it prints the `pu wait <computer>:<agent-id> --request-id …` to check, never resending. Between computers in a mesh, `health`, `inventory`, `resolve_agent` and `agent_health` are now allowed with no grant or re-signing; `status`, `read` and `logs` still come only from the signed policy, so an admin who removed one keeps it removed, and a local deny still removes any of them. Another computer's `health` shows how many projects this one has, never their folders.
- Each project now reports which git repository it belongs to: its remote (with any credentials removed), a project ID shared by every checkout of that repository on any computer, and its default branch, current branch and head commit. `pu projects list` shows the remote, and `pu projects list --json` and `pu status --json` include the full identity. A folder with no remote gets an ID of its own. The identity also carries the repository's name as its remote spells it (`PurePoint`, not `purepoint`), and an identity read that times out reports no project ID, so apps keep the last one instead of moving the project. The daemon updates the identity when the remote changes or you switch branches. Protocol 23: update the CLI, daemon and apps together.
- `pu projects publish <remote> [--push] [--name <remote>]` publishes a project that has no remote: the daemon checks the remote with `git ls-remote` on that computer, adds it (as `origin` by default), and with `--push` pushes and tracks the current branch, using that computer's own git credentials. A URL with a password or token in it is refused, for both publish and clone, so a credential never lands in `.git/config`; an AWS profile in a `codecommit://profile@repo` URL is allowed. Protocol 24.
- `pu projects clone <remote> [<dir>]` (with `--machine <name>` for another computer) clones a repository with that computer's own git credentials, shows progress, registers the checkout and prints its project ID. Without a folder it goes beside the most recently added project, else in Home. Failures (sign-in, host key, disk full, folder not empty, network) say which; nothing is registered unless the clone finished, and only folders the clone created are removed (a parent folder only while it is empty). A long, quiet clone keeps sending progress so apps don't time it out. Cancelling a clone on Windows stops git and every process it started. Protocol 24.
- `pu spawn --fetch` starts a new worktree from the remote's latest base branch: the daemon fetches the base first and branches from the remote-tracking ref. The new branch doesn't track the base branch, and the fetch holds up neither removing the project nor creating other worktrees. If the fetch fails, nothing is created and the error shows the local tip; rerun with `--allow-local-base` to branch from the local base instead. `pu spawn --at <machine>` is a shorthand for `--machine`. Protocol 24.
- Sign in to sites the browser pane can't handle, such as Google, passkeys and password managers, in a real browser window. Click the key button in a browser pane on the Mac or Windows, or run `pu browser sign-in <url>`. The project's browser opens as a normal window on this computer with the same profile. Sign in there, then close the window or click **Done**. The pane comes back on the same page, still signed in, and agents use that sign-in too. Agents wait while the window is open. Works only for projects on this computer.
- Push notifications on iPhone and iPad. When an agent asks a question or needs permission, your device gets a notification even while PurePoint is closed or the device is locked; tap it to open the agent. Finished turns and errors can be turned on too. Previews (the agent, project and question) are encrypted on the machine for your device alone, so the PurePoint relay and Apple see only that an agent needs you. Choose events on iPad in Settings › General › Push notifications, and on iPhone under Devices › Notifications. Machines need daemon protocol 22. On the machine, `pu push devices`, `pu push test` and `pu push remove` manage the devices it pushes to. See the [guide](docs/guide/push-notifications.md).
- A machine can send push notifications straight to Apple with your own APNs key instead of through the relay. It is off by default; turn it on with `~/.pu/push/sender.yaml` ([guide](docs/guide/push-notifications.md#send-with-your-own-apns-key)).

### Changed
- A computer named `local`, or with a `:` or a space in its name, can no longer create or join a mesh. Agents on other computers will be addressed as `<computer>:<agent-id>`, where `local` always means this computer. Rename the computer first.
- On macOS, the project browser now stores its cookies with a key of its own instead of your login keychain, so sign-ins carry between the sign-in window and the pane. Sites you signed in to in the browser pane before this update need one more sign-in.
- Each project's identity now says how its branch stands against its upstream: the upstream (`origin/main`), commits ahead and behind, and when the remote was last fetched. The daemon reads this from local refs and never fetches for it. `pu status --json` and `pu projects list --json` include it as `upstream`, and apps are told when it changes, a fetch that moved nothing included (at most once a second in all, however many projects change at once). A slow or broken upstream read leaves the upstream out without affecting the rest of the project's identity. A branch whose upstream was deleted on the remote and pruned is reported as `gone` instead of as having no upstream. Older apps ignore it.
- Long chats open, switch and scroll faster on macOS: a long chat draws only its newest page, lets go of history when you leave it, shares parsed Markdown across views, and away from the latest message redraws streamed changes about once a second.
- Renaming an agent updates its status without the earlier delay.
- The daemon protocol is now version 24. Update the app, CLI and daemon together on every computer you connect to.

### Fixed
- A project whose remote is a plain `codecommit://Repo` (region from the AWS profile) now gets a project ID shared across computers, instead of a local-only one.
- On the iPhone, a Paste button appears in the browser's driving bar while you have control. It types a password or code copied from another app into the page. Before, pasting needed a hardware keyboard.
- Opening the browser pane right after the project's browser stopped could fail with "another PurePoint daemon is using this project's browser profile" when the daemon happened to be starting another process at that moment. The daemon now waits up to 2 seconds for the profile to free up.
- Signing in to a site in the browser pane and then closing the pane, or the browser stopping after 30 idle minutes or with the daemon, no longer loses the sign-in. The daemon now asks Chrome to close, which saves cookies and site storage, instead of killing it. Chrome saves them only about every 30 seconds, so a sign-in made shortly before the stop was lost.
- Sites that keep you signed in with a session cookie no longer sign you out each time the project's browser stops after 30 idle minutes, closes with its last tab or restarts with the daemon. PurePoint saves those cookies, readable only by you, when it closes the browser and restores them when it starts again.
- Signing in with a passkey in the browser pane no longer freezes. The pane's browser runs without a window, so Chrome's passkey prompt had nowhere to appear and the request waited until the site gave up. Passkey requests are now refused at once, as if cancelled, so the site offers another way to sign in. The browser pane on Mac, iPad, Windows and iPhone shows a banner naming the site. Agents see the refusal in `pu browser console`.

## [0.15.0] — 2026-12-07

### Added
- `pu doctor` warns when a JS lockfile (`pnpm-lock.yaml`, `package-lock.json`, `yarn.lock`, `bun.lock`, `bun.lockb`) sits in a folder above the project or its worktrees, such as your home folder. Next.js takes the highest such folder as its root and Turbopack watches all of it, which can freeze the computer. The main checkout's own lockfile, which is above every worktree, is reported once as a note.
- Pair your iPhone or iPad with a computer on the same Wi-Fi, without Tailscale. Pairing codes now carry the computer's addresses (its `.local` name, Wi-Fi or wired addresses, and Tailscale, up to eight), and saved computers reconnect over the first address that passes the certificate pin. Tailscale still works for reaching a computer away from home. On the Mac and on Windows, turn off **Allow phones on this network** (in Settings › Devices or Point Guard settings) to allow Tailscale only (on a Linux host, run `systemctl --user edit pu-pointguard.service`, add `Environment=PI_MOBILE_LAN=off` under `[Service]` and run `pu phone restart`, or use `PI_MOBILE_LAN=off pu phone run`; for `pu phone` on Windows, set the user environment variable `PI_MOBILE_LAN=off` and run `pu phone restart`). On Windows, allow Point Guard through Windows Firewall on private networks when Windows asks. On Linux and Windows hosts, `pu phone pair` works on a LAN, and `pu phone status` lists every address.
- **Settings › Devices** on Mac, Windows and iPad is the one place to add devices. On the Mac and on Windows it lists computers (this computer and SSH computers) and the phones and tablets paired with it, with their access; phone and tablet access is managed on the computer that runs Point Guard. On the iPad it lists computers (SSH computers and paired Macs). On the Mac and on Windows, **Add device** shows a QR code and a code to copy for a phone or tablet, or adds a computer over SSH. On the iPad, **Add computer** scans, pastes or types a Mac's code, or adds a computer over SSH. On the iPhone, **Devices** scans, pastes or types a code. The sidebar add button opens the same flow. On the iPhone, **Connections** is now **Devices**.
- Chat controls that match each agent's own CLI: pick the reasoning effort for the next turn, and use Shift+Tab in the composer the way that agent's terminal does. Chats show usage-limit percentage and reset time (both Codex windows), retry, compaction and error status, and session titles. Claude chats can list and stop background shells, show the context-window breakdown, live subagent cards, hook output and permission denials, and change output style and fast mode. Codex chats show reasoning summaries, the whole-turn diff, web results and generated images, and offer Plan mode, `/review` against a branch or commit, and sandbox control. OpenCode chats show provider errors, retries, post-edit diagnostics and subagents, and use a managed `opencode serve` connection for undo/redo, rename, stats, MCP sign-in and saved permissions.
- List, fork and rewind chat sessions. Claude rewinds restore files; Codex rewinds conversation history only, and each rewind action says what it does and does not restore.
- Questions from an agent open as a stepper, one question per page with Back, Next and Skip. Secret questions use masked input, and an approval card shows the agent's reason.
- Agents can see your workspace and show you pages without cluttering it. `pu workspace`, `pu pane` and `pu tab` act on the calling agent's own workspace and answer with what happened and a snapshot of the workspace. `pu browser show <address|file>` brings an already-open page forward, or adds it beside the agent's chat without moving your focus.

### Changed
- Point Guard setup, its pane and its settings keep agent options only and link to Devices; "Connect phone" is gone. The iPhone camera prompt names PurePoint. The bridge listens on each allowed address separately (never `0.0.0.0`) and accepts private-network, Tailscale, loopback and `.local` addresses; public and link-local addresses are still refused.
- In a focused chat pane on macOS, typing goes to the message box even when it is not selected (after clicking the transcript, a button or the sidebar), and Shift+Tab changes the mode. Shortcuts, navigation keys and other text inputs, terminals and web pages keep their keys.
- **Breaking:** `pu grid` is replaced by `pu workspace`, `pu pane` and `pu tab`, and `pu browser open --show` by `pu browser show`. The daemon protocol is now version 21; update the apps, CLI and daemon together.
- The macOS sidebar no longer reloads in full on every agent update, and switching workspaces, opening files and reviewing worktrees reuse cached state. Agent status changes are batched and pushed instead of polled.
- At launch the macOS app draws the sidebar and last workspace from disk while it waits for the daemon, and starts the daemon at once when none is running. Pending agent launches show progress in tabs and the sidebar.
- Prompts typed into terminal agents are paced by the agent's own echo and are never submitted truncated.
- Claude chats launched with Bypass Permissions no longer stop on Claude's safety-check asks, and the Bypass Permissions and Auto mode titles match Claude Code's. Claude chat agents start with Claude Code Artifacts on.

### Fixed
- PurePoint no longer runs a repo-wide `git worktree prune`, and never deletes a leftover branch that holds commits of its own. At startup the daemon removes only clean, unpublished worktrees it left behind.
- On macOS and Linux, agents no longer inherit `NO_COLOR` or the `CLAUDECODE` nesting marker from a daemon that was started inside a Claude Code shell. `NO_COLOR` stripped Claude's dim placeholder, so PurePoint misread an empty input box as a draft. Your own terminals keep both variables, and `CLAUDE_CODE_*` provider settings still reach agents. Windows already removed them.

## [0.14.1] — 2026-12-06

### Added
- Set `model` on an agent in `.pu/config.yaml` to start its new chats on that model. Each agent keeps its own default, so changing one does not change the others; a model set in the agent's command or launch args still wins, and a conversation you already have keeps the model you picked in it. See `docs/guide/chat-agents.md`.

### Changed
- **Worktree** always creates a top-level worktree, so making several in a row keeps them as siblings. With a worktree selected, choose **Child Worktree** to create under it.

### Fixed
- Splitting a pane and spawning a chat agent into it now moves the keyboard cursor to the new pane's composer, including when the pane appears before the agent does.

## [0.14.0] — 2026-12-04

### Added
- Start agents and terminals in your Home folder on this computer or a connected machine, with no Git project required. Find them under their machine in **Environments**, use the machine’s **+** to launch a session or add a Git project, or run `pu --home spawn` from the CLI. Paired iPhone and iPad devices can access Home when the owner grants it for that machine.
- Create nested worktrees from Cmd+N or the sidebar plus. Child worktrees start at their parent branch and appear below it on connected clients. Use `pu worktree-base` for the child PR target.
- Drop files or pictures anywhere in a rich chat pane. Drag a file from the right Files sidebar or a file pane to paste its path into the draft before sending.

### Changed
- Drag the left sidebar divider to resize it on Windows, macOS, and iPad. It can snap into an icon rail with a Projects button that returns to the selected item. The existing title-bar button still hides the sidebar completely.
- PurePoint v0.14.0 ships daemon wire protocol 19. Conversations report session details and usage, message queues, item timing, subagents and diff hunks. Clients can send attachments and file mentions, change models and modes, steer or remove queued messages, compact context and retry failed turns when supported. This release also adds the browser, project reordering and file attachment requests and changes the launch args request and response shapes. `pu` and the macOS app show update guidance when they encounter an older daemon.

### Fixed
- Sending the first message or sending from idle in a managed chat no longer flashes **Queued** while the agent starts. Messages waiting behind earlier work still appear in the queue.
- **Remove Project** now persists across reconnects and daemon restarts for every device connected to the owning machine. The checkout, Git data, worktrees and layouts are kept for explicit reopen. Point Guard chat keeps its working folder independently.
- A paired phone can launch and manage agents in an available project even when another project on the same machine is unavailable. The workspace lists the affected projects, and you can review an uncertain launch in the project where it was started.
- The worktree **+** on macOS and iPad opens the command palette directly. Choose an agent or Terminal to launch it in that worktree.

## [0.13.0] — 2026-12-03

### Added
- Ordinary Send can follow up during a managed Codex, supported Claude Code, or negotiated OpenCode or Pi ACP turn without stopping active tools. Ordinary `pu send` uses the same delivery policy. Choose **Queue for next turn** or use `pu send --queue` to wait for the current turn to finish.
- Use `pu send --steer` or the chat composer's send options to steer Codex or ask Claude to interrupt and send next. The receipt reports whether the message joined the turn, went into the queue, or has an uncertain outcome.
- Point Guard can use Pi, Claude Code or another Agent Client Protocol adapter. Select the backend in Settings › Point Guard. ACP uses the rich agent chat in desktop panes and on paired phones, preserves separate history per backend, and follows the device's existing Point Guard access. The bundled Pi setup and its conversations are still available.
- Windows projects now run their own browser for panes and `pu browser`, with Microsoft Edge available out of the box on Windows 11.
- Chat sends return a durable receipt. Use the request ID or turn ID with `pu wait` to track queued work, approvals, failure and uncertain delivery. Chat history shows sender context when available, and ACP token and request limits report an incomplete turn.
- Managed agents get inspectable workspace context with their name, ID, project, collaboration commands and browser basics where available. Managed bulk bench actions leave the invoking agent running.
- Rich chat displays the roster name for known agent IDs in the conversation’s project. Code, commands, and saved messages keep their original text.
- Choose **Remove Locally Only** in a worktree's menu on macOS, iPad, Windows, or a paired iPhone with Full access to keep its GitHub branch. The CLI equivalent is `pu clean --worktree <id> --local-only`.

### Changed
- Managed chats on Mac, iPad, iPhone and Windows show one queue count that opens a scrolling preview. The iPhone can read and control queued messages even when the queue contains large prompts.
- Chat agents start when you open a chat, so you can choose a model or mode and attach an image before the first message when the agent supports those controls. A daemon restart brings back running chats and continues delivering their queued messages.
- The workspace sidebar uses amber project folders, a warm selection highlight, and consistently readable destination names across macOS, Windows, iPad, and iPhone. A green dot identifies a live agent whose turn state is unavailable.
- Agent replies now use the full transcript width on Mac, iPad, iPhone and Windows. Screen readers still identify who is speaking.
- Tool calls now appear as quiet, expandable lines in the chat. Related thoughts and tool calls group together, and diffs keep their syntax highlighting and colored changes.
- The Windows project sidebar now matches the Mac and iPad design. Workspace glyphs show agent status, and a collapsed row shows **Needs you** when an agent inside is waiting for permission, has a question, or reported an error. Branch names omit `pu/` on screen and retain the full name in tooltips and actions.

### Fixed
- `pu send` reports whether a chat message is queued, awaiting acknowledgement, accepted, or has reached an outcome. Scripts can read the receipt's `state` alongside `status: "ok"`. Older daemons report legacy chat sends as untracked and refuse explicit tracked requests.
- Chat agents in worktrees now show when they are working, waiting for input, or finished on connected clients.
- Background Git refreshes avoid optional index locks on Windows, Mac and remote projects, so they no longer interrupt commits.
- On Windows, agent checks run without console flashes, and npm-installed Codex, Claude and OpenCode can open as chats by default. Installing or repairing an agent takes effect on the next check.
- Built-in agent commands listed explicitly in project config now report their version and chat support in `pu doctor` and Settings › Agents. Both show why an automatic launch falls back to a terminal, such as a missing program, a timed-out or failed chat capability check, or an unsupported launch flag.
- On Windows, project refreshes coalesce and connection interruptions go to the log. Daemon refusals show a brief toast, and the app retries a lost request only when it can safely do so.
- On Windows, the app finishes the CLI install before checking the running daemon and replaces a stale engine when its protocol or bundled executable differs.
- On Windows, agent chat keeps the draft until the daemon accepts it. Pasting a screenshot or dropping files into an agent terminal uploads them to that agent's machine and types the returned paths without submitting.
- New Agent opens a tab in the selected workspace’s focused pane on macOS, iPad, and Windows. The New Tab and split controls stay in reach when a pane is narrow.
- Rich chat hides empty completed thoughts that lasted less than a second or had no measured duration.

## [0.12.0] — 2026-12-02

### Added
- Choose **Browser** beside **Files** in the pane’s create dialog on macOS, iPad and Windows.

### Changed
- The Mac and iPad project sidebar uses smaller status glyphs and shows **Needs you** on a collapsed row when an agent inside is waiting for permission, has a question, or reported an error. On Mac, disclosure appears on hover and Add appears on hover or selection. On iPad, both controls stay visible for touch.
- The chat header drops the logo and More options menu. The title starts at the left edge of the header padding, and Compact now stays in Usage. The PurePoint logo marks live agent tabs on macOS, iPad and Windows, and the Windows sidebar's Point Guard button uses the same logo.

### Fixed
- On Windows, agent chat fills its pane, with a full-width header and a centred transcript and composer.
- Codex chat uses the configured sandbox, including after switching out of Plan mode.
- The Apple chat composer leaves focus in the custom answer field while you type.
- The chat sign-in banner clears after a successful login. Use Retry on the failed-message banner to resend the message.

## [0.11.0] — 2026-12-01

### Added
- Messages sent while an agent works wait in a visible queue above the composer. Remove one, or press **Send now**: Codex takes it into the running turn, and Claude Code stops the turn and runs it next.
- The chat composer has model and mode chips, a `/` menu for the agent's commands, skills and your saved prompts, a `@` menu for project files, and image attachments. Each control appears only when the agent supports it.
- The iPhone opens chat agents in the same chat views as the desktop, through the phone bridge. View only devices can read; Terminals only and Full access devices can send, answer, steer and change settings.

### Changed
- `pu spawn` opens chat by default for supported agents. Use `pu spawn --terminal` to opt out.
- A redesigned chat on macOS, iPad, Windows and iPhone: a single-column conversation where everything an agent does in a turn folds into short summary lines you can open. File edits show as diff cards, subagents as their own cards, and approvals, questions and plans as cards you answer in place.

### Fixed
- On macOS, the workspace sidebar's Changes, Files, Point Guard and Hide Workspace Sidebar buttons respond to clicks again.

## [0.10.0] — 2026-12-01

### Added
- **Chat agents.** An agent can now run as a conversation instead of a terminal. PurePoint runs the agent's own program in its structured mode (Claude Code's streaming JSON, `codex app-server`, or the Agent Client Protocol for OpenCode and others), so the agent keeps the account and plan it is already signed into. The macOS, iPad and Windows apps show the conversation as a chat pane with replies, commands and their output, file edits as diffs, plans, approvals and questions; a new agent opens this way when its program can run as a chat on that machine, and as a terminal when it cannot (turn chats off in Settings › Agents). Conversations are saved in `.pu/conversations/` and continue after a daemon restart. See `docs/guide/chat-agents.md`. Claude Code and OpenCode have been run end to end; a signed-in Codex chat, and the macOS, iPad and Windows panes on their own platforms, are not yet tested.
- Use `pu spawn --chat` or `mode: chat` in `.pu/config.yaml` to require chat. New commands for chat agents include `pu chat`, `pu read --follow`, `pu wait` (its exit code says how the turn ended), `pu stop`, `pu approve`, `pu deny` and `pu answer`.
- `pu doctor` and Settings › Agents show, for each agent, whether it is installed, its version, whether it is signed in and whether it can open as a chat. PurePoint checks with quick commands such as `--version` and never starts a session to find out.
- A chat turn shows as "Starting" until the agent has taken your message. A turn that fails because the agent is not signed in, or has reached its usage limit, says so and, for a limit, when it resets if the agent reports it.
- Stop always ends a chat turn. A stop pressed before the agent has taken the message is passed on as soon as it has, and an agent that has not stopped after ten seconds has its program stopped; the next message continues the same session.
- Every approval a chat agent asks for can be declined, including for agents that offer only ways to allow.
- Long conversations open with their newest 400 items in the apps instead of loading everything; `pu chat` still prints the whole conversation.
- Each chat agent keeps a record of what PurePoint and the agent sent each other in `.pu/conversations/<agent>.frames.ndjson`, for diagnosing a turn that went wrong.

## [0.9.2] — 2026-11-30

### Fixed
- The macOS and iPad apps no longer show a red banner reading "The operation couldn't be completed. (Network.NWError error …)". It almost always came from the app cancelling its own refresh while agents were writing to the project, not from a real problem. Refreshes now wait for the one in progress instead of cancelling it, and failures that happen in the background (refreshes, reconnects, a daemon restart after an update) are written to the system log (subsystem `dev.purepoint.app`, category `daemon`) instead of the window. An action you ask for that the daemon turns down, such as a worktree name that's already taken, shows a small message at the bottom of the window that fades after a few seconds or when clicked. If the connection drops while an action is being sent, the app tries it once more when that can't make it happen twice, and otherwise puts things back as they were (a closed agent reappears).

## [0.9.1] — 2026-11-30

### Fixed
- Ctrl+V and Ctrl+Shift+V paste into agent terminals in the Windows app as one bracketed block, and right-click copies the selection or pastes when nothing is selected. When the clipboard holds no text, Ctrl+V still sends `^V`, so agents that read images off the clipboard keep working.

## [0.9.0] — 2026-11-30

### Added
- A browser for agents and for you. Each project gets a headless Chrome (or Chromium, Edge or Brave) on the machine where its agents run. Agents drive it with `pu browser` (`open`, `snapshot` with `[ref=eN]` handles, `click`, `type`, `press`, `scroll`, `screenshot`, `console`, `eval`, `wait`), and you watch and use the same tab live in a new browser pane: choose Open Browser in an empty tab, or have an agent run `pu browser open <url> --show`. Take Control stops agents' page actions until you hand the tab back, or until the last pane showing the tab closes or disconnects, so a closed pane never locks agents out. Because the browser runs on the project's machine, `localhost` means the same thing to agents and to you, and panes work for remote machines. A remote agent's `localhost` links now open in a browser pane instead of your own browser. Logins persist per project in `~/.pu/browser/profiles` on that machine. The browser runs on a macOS or Linux daemon; a project on a Windows daemon cannot start one yet, though the Windows app can open browser panes for projects on a Mac or Linux machine. See [Browser](docs/product/browser.md).
- The phone's agent screen has **⌫** (hold to keep deleting) and **clear** keys that edit the agent's own input box, so text already typed into an agent, from the phone or the Mac, can be fixed or cleared from the phone. They work with older Mac and Linux hosts.
- Send photos and files to an agent from the iPhone and iPad. On the iPhone, the **+** menu beside an agent's prompt offers Photos and Files; each upload's path is added to your draft so you can write around it before sending. On the iPad, each agent pane has a paperclip button (Photos, Files), and you can paste an image or drag files in from other apps; the path is typed at the agent's prompt without pressing Enter. Photos are sent as JPEG, at most 2048 px on the long edge. The phone bridge relays uploads with a new `agent.attach` operation, which needs Full access; phone uploads are limited to 20 MB per file.

### Changed
- Point Guard now runs on its bundled Node.js 26 LTS (26.13.0), up from Node 22, on macOS and on Linux phone hosts. Nothing to install: the runtime ships inside PurePoint. Linux phone hosts still need glibc 2.28 or newer, and now also `libatomic` (`libatomic1` on Debian/Ubuntu, `libatomic` on Fedora/RHEL), which Node 26's Linux builds link; the installer names it if it's missing.

### Fixed
- A prompt the agent had already received could be sent again and again. When Enter emptied a Claude agent's input box but its echo wasn't spotted on screen, the daemon reported "text was not delivered", and the phone offered the text for another send. The daemon now returns `DELIVERY_UNCONFIRMED` with an accurate message, and the phone shows it as sent. Retried typing no longer stacks leftover text under the retyped prompt, a failed delivery leaves the input box empty, and sending the same text again after a failed send asks for confirmation, including after the app is relaunched or another prompt is sent or blocked in between. If the input box can't be read at all after Enter, or it was emptied while other input (someone typing, the phone's clear key) reached the agent during delivery, the daemon returns `DELIVERY_UNKNOWN` and the phone shows the send as failed with delivery unknown, never as sent. An older daemon's "input box cleared but the submitted turn was not echoed" error is shown the same way, because older daemons also returned it when the box couldn't be read.

## [0.8.3] — 2026-11-27

### Added
- The Windows app checks for updates by itself, 30 seconds after launch and then once a day, and only asks you when a new version is available. **Check for Updates…** still checks right away.

### Fixed
- The Windows app icon has rounded corners instead of showing as a hard-edged square.

## [0.8.2] — 2026-11-27

### Fixed
- On Windows, the app no longer shows a "Daemon is not running" banner while it is still starting the daemon on first launch. The banner clears as soon as the daemon connects.

## [0.8.1] — 2026-11-27

### Changed
- Windows app updates are signed with the PurePoint release key, so the app can update itself in place from this version on. This is a rebuild of v0.8.0 with no code changes. If you installed v0.8.0 on Windows, install v0.8.1 or later by hand once.

## [0.8.0] — 2026-11-27

### Added
- PurePoint runs natively on Windows 11 (x64 and arm64), with no WSL. `pu-engine` and `pu` are native Windows programs: the daemon listens on a private named pipe, agents run in ConPTY terminals and are stopped as a whole process tree, `pu daemon install` starts the daemon at sign-in through your user's Run key, and `pu phone` runs Point Guard for phone pairing over Tailscale. See [PurePoint on Windows](docs/guide/windows.md).
- A Windows desktop app (`PurePoint_<version>_<x64|arm64>-setup.exe`, a per-user installer that needs no administrator rights) with the macOS app's features. On first launch it installs `pu` and `pu-engine` to `%USERPROFILE%\.pu\bin`, adds that folder to your user `PATH`, installs the Claude Code plugin and supervises the daemon. The arm64 installer has not been tested on Arm hardware yet.
- `scripts/install.ps1` installs the Windows CLI from PowerShell (`irm https://raw.githubusercontent.com/2witstudios/PurePoint/main/scripts/install.ps1 | iex`). Like `install.sh`, it verifies the release's minisign signature or its GitHub attestation before installing, and stops if neither can be checked unless `PU_INSTALL_SKIP_VERIFY=1` is set.
- `pu daemon status --json` prints the daemon's health and autostart state as JSON.

### Fixed
- `pu clean --all --json` now prints one JSON array of results, as it already did when there was nothing to clean, instead of one JSON document per worktree.
- On Windows, `pu daemon stop` waits for `pu-engine` to exit, so a `pu daemon start` right after it no longer fails with "daemon did not start within 3 seconds".
- On iPad, a new Point Guard conversation always shows the court: wide when the pane is wider than tall, portrait otherwise, never the plain list of plays. Raising the keyboard no longer shrinks the court into the list (it slides up over the bottom of the court, as on the phone). As on the phone, drag a ball off the logo and release it on a play to run that play. The logo leans and turns to follow the ball.

## [0.7.2] — 2026-10-22

### Added
- Projects can be reordered, and every device shows the same order. Each machine's daemon saves the order of its projects. On the Mac, drag a project within its section or use Move Up / Move Down in its menu; on the iPad, use Move Up / Move Down; on the phone, long-press a machine and choose Reorder Projects…. Changes reach every device following that machine right away. `pu projects` lists projects in the same order. New projects are added at the end.

### Fixed
- On iPad, the Point Guard composer on a new conversation keeps focus when you tap it, instead of dropping it as the keyboard comes up. The composer now sits at the bottom of the court, and an iPad in portrait shows a portrait court instead of a plain list of plays.

## [0.7.1] — 2026-10-21

### Changed
- Phones and iPads now pair with full access (agents, terminals, workspace management and Point Guard chat). Point Guard setup shows each device on one line with a single Access menu (Full access, Terminals only, View only, No access) and a Revoke button. Revoked devices are removed instead of lingering as "Revoked", and the redundant "Require re-pair" button is gone. Devices that are already paired keep their current access.
- Each launch args field in Settings → Agents shows a flag that CLI accepts as its placeholder (`--model opus` for Claude, `--search` for Codex, `--auto` for OpenCode).

### Removed
- **Breaking: Codex YOLO for all projects is removed** (Settings → Agents, `codexYolo` in `~/.pu/agent-settings.yaml`, `codex_yolo` in `update_global_agent_settings`). If you had it on, Codex now launches with its normal sandbox and approvals. To get the same behaviour, put the flags YOLO added, `--dangerously-bypass-approvals-and-sandbox --no-daemon`, in Codex's launch args for all projects or for one project. An existing `codexYolo` key is ignored and dropped the next time the file is saved, the daemon ignores `codex_yolo` from older clients, and `global_agent_settings_report` still sends `codex_yolo: false` so older apps can read it.

### Fixed
- In the macOS app, moving the pointer over a fullscreen Claude Code session (or any terminal app that tracks every mouse movement) no longer clicks whatever is under it. SwiftTerm sent each hover as a left-button release, so PurePoint now drops hover reports to those apps. They no longer see hover highlighting, and Command-hover link previews are off there.

## [0.7.0] — 2026-10-21

### Added
- Paste an image (Cmd+V) into any agent's terminal, or drop files on a remote agent's terminal, and the macOS app uploads it to the agent's machine and types its path there, so remote agents can see screenshots. Uploads are kept in `~/.pu/attachments` on that machine for 7 days.

### Changed
- **Breaking: `scripts/install.sh` installs a Linux release only after verifying who built it.** Linux tarballs are signed with a PurePoint minisign key whose public half is embedded in the script, and releases carry GitHub build provenance attestations. The script checks the signature (with `minisign`, or OpenSSL 3 when minisign isn't installed) and, when the GitHub CLI is installed and signed in, runs `gh attestation verify`. If neither check can run, for example for releases published before signing started, it stops; set `PU_INSTALL_SKIP_VERIFY=1` to install anyway with a warning. A check that fails always stops the install.
- Releases now include CycloneDX SBOMs for `pu`, `pu-engine` and the Point Guard npm runtime, attested against the DMG and Linux tarballs.
- The update feed (`appcast.xml`) is now signed with the Sparkle update key, and the app requires a signed feed and verifies each update before extracting it.
- Before starting Point Guard, the macOS app checks that its bundle still matches the signature it was launched with, and refuses to start the bridge if its files were modified.
- Release builds now compile in jobs that hold no secrets, and a separate job in a protected environment signs and notarizes the result. The Sparkle signing tool matches the Sparkle version the app ships (2.9.0) and is checked against a pinned SHA-256. Workflow actions are pinned to commit SHAs. The GitHub release is created once, with all of its assets.
- **Breaking: agents now launch without permission-skipping flags by default.** Claude Code used to start with `--dangerously-skip-permissions` and Codex with `--sandbox workspace-write --ask-for-approval on-request` whenever a project didn't set `launchArgs`. Now every agent launches with its bare command (`claude`, `codex`, `opencode`) and follows the tool's own approval settings. Worktrees isolate git state, not your filesystem or network, so skipping approvals is now something you opt into. To keep auto mode for yourself in every project, add it once to `~/.pu/agent-settings.yaml` (or Settings → Agents → Launch args for all projects):
  ```yaml
  launchArgs:
    claude: "--dangerously-skip-permissions"
  ```
  Projects that already set `launchArgs` are unaffected.
- `launchArgs` is now one free-form string, split like a shell command line (`launchArgs: "--model opus --append-system-prompt 'be terse'"`), so new or renamed CLI flags work without a PurePoint update. Existing list values (`launchArgs: [..]`, `launchArgs: []`) still load the same; PurePoint writes the string form when it saves. A project value, even `""`, takes precedence over the machine-level one.
- `pu spawn --no-auto` now launches the bare command and ignores project and machine-level launch args. `--agent-args` still apply. The choice is saved with the agent, so it still launches bare after `pu bench`/`pu play`, suspend/resume or a daemon restart.
- Settings → Agents replaces the per-flag pickers for Claude, Codex and OpenCode with one launch args field per agent next to its command, for this project and for all projects.
- **Breaking:** `pu` no longer searches `PATH` or `~/.cargo/bin` when it auto-starts the daemon. It starts the `pu-engine` beside itself, then `~/.pu/bin/pu-engine`; a `pu` inside the macOS app starts only the app's own engine. To run another build, set `PU_ENGINE_PATH` to its path (or to a name to look up on `PATH`). The chosen binary must be owned by you or root (or, for the app's own engine, by whoever owns the app) and not writable by group or others. If none qualifies, the error says why each candidate was refused.
- The macOS app now installs `pu-engine` next to `pu` in `~/.pu/bin`, so `~/.pu/bin/pu` can start the daemon when the app isn't running. Both are copied to a temporary file and renamed into place, so a daemon running from `~/.pu/bin` is never modified underneath itself.
- The daemon socket is now always owner-only (0600) and the daemon accepts connections only from processes running as its own user. `~/.pu` is kept at mode 0700, and the daemon refuses to start if another user owns it.
- A request line over 1 MB now gets a `FRAME_TOO_LARGE` error and closes the connection, instead of a `PARSE_ERROR` that left the rest of the line to be read as the next request. This holds whatever bytes the line contains. Unreadable (non-UTF-8) input inside an attach, grid or status stream also closes the connection. A connection that sends no request within 30 seconds is closed.

### Fixed
- `$HOME`, `/` and ancestors of `$HOME` are never registered as projects, even when an older version left `~/.pu/manifest.json` behind. Such entries are removed from the project registry when the daemon starts. Requests that would create or change something under such a root (`init`, `spawn`, worktrees, templates, schedules and the rest) now fail with `project_root_not_allowed`. If an older version recorded agents under `$HOME`, you can still see, read and kill them there (`status`, `read`, `kill`). Move ongoing work to a real project directory.
- Request lines that arrive in several pieces are no longer cut short, whether an attach or grid stream is sending output meanwhile or the stream ends (for example when the agent exits) before the line is complete. A last request sent without a trailing newline before the client closes its side is still answered.

## [0.6.13] — 2026-10-20

### Fixed
- On the iPhone, swiping a full-screen Claude Code, OpenCode or Codex agent scrolls it instead of selecting text, and double-tap fits the width again. Text in an agent terminal can no longer be selected or copied on the phone.

## [0.6.12] — 2026-10-20

### Added
- Agent status tracking can be turned off in Settings → Agents, or with `agentStatusTracking: false` in `~/.pu/agent-settings.yaml`.

### Changed
- **Breaking:** notification qualification keys no longer include the tool version. If you set `PP_signalQualifiedMacAdapters` by hand, switch to the new key format (for Claude, `WyJjbGF1ZGUiLCIyIl0=`).

### Fixed
- Agent status works on any version of Claude Code, Codex, OpenCode and Pi. It used to accept only one exact release of each tool, so an auto-update sent every agent back to **Unknown**.

## [0.6.11] — 2026-10-19

### Changed
- The Point Guard transcript renders the newest 200 messages; **Show earlier messages** loads 200 more at a time.

### Fixed
- On macOS, scrolling a Point Guard conversation no longer freezes the app at high CPU.

## [0.6.10] — 2026-10-19

### Fixed
- When Point Guard has no project folder, its controls sit in the top strip beside the conversation rail header instead of pushing the rail down.

## [0.6.9] — 2026-10-19

### Fixed
- Window content spans the title bar area on macOS, so pane tab strips and the Point Guard rail start at the top of the window. The workspace files toolbar button is gone; use **View > Toggle Workspace Sidebar**.
- Renaming or deleting a watched folder in the file tree no longer crashes the app.

## [0.6.8] — 2026-10-18

### Changed
- The macOS project sidebar is a flat column with a hairline edge instead of a floating panel, and the window hides its title bar so the sidebar and pane tab strips reach the top. Hiding the sidebar is instant.

## [0.6.7] — 2026-10-18

### Fixed
- Agent status shows **Idle** and **Suspended** instead of **Unknown** on the macOS sidebar and the phone, and a freshly started agent shows Idle right away.
- Agent status tracking no longer drops out while an agent is busy.

## [0.6.6] — 2026-10-18

### Added
- Agent status for Claude Code, Codex and OpenCode: PurePoint reads each tool's own session data to show whether the agent is working, waiting on a question, finished, idle or hit an error. It injects no hooks or plugins and does not change how agents launch. This release accepts only the tool versions it was tested against.

### Changed
- On macOS, the Point Guard conversation rail sits in the pane's tab row and runs the full height of the pane.

## [0.6.5] — 2026-10-17

### Added
- Agent rows on the Mac and phone show a state pill based on activity the agent reports, including requests waiting on you. An agent that can't report its state shows **Unknown**.
- On the phone, an agent can be launched with no instructions, and a newly launched agent opens automatically.

### Fixed
- Links clicked in a terminal on another machine open on the Mac you're looking at, and copy and paste use your Mac's clipboard. Hold **Option** to send mouse input to the remote program.
- Swiping on the phone scrolls full-screen Codex and Claude Code sessions.

## [0.6.1] — 2026-10-16

### Added
- With Control permission, an agent opened on the phone resizes to the phone's screen, and returns to its previous size when you leave.

### Changed
- The mobile app is redesigned so the terminal gets most of the space, and the keyboard can be hidden on the terminal screen.

### Fixed
- Point Guard no longer crashes the macOS app on tool-heavy conversations.
- On mobile, user chat bubbles, the plan mode toggle and the stop button keep their contrast in dark mode.

## [0.6.0] — 2026-10-16

### Added
- Control agents from the iPhone: a navigator with Point Guard and Projects, pinned and recent agent shortcuts, and live agent terminals where you can send prompts, steer, stop and queue follow-ups.
- Open any registered project on the phone, see its agents and worktrees, and start agents, worktrees or terminals in a chosen location.
- On the Mac, grant each phone Off, View or Control access to agents and terminals. Creating and managing workspaces needs a separate per-device permission that is off by default.

### Fixed
- Terminal size stays aligned with the active session, and output is restored after reconnects.

## [0.5.2] — 2026-10-15

### Fixed
- Point Guard no longer shows a blank agent screen when its root folder is too broad to open; it falls back to the chat surface instead.

## [0.5.1] — 2026-10-15

### Fixed
- The macOS sidebar's project and worktree rows keep their open/closed state across refreshes instead of snapping everything open again. The tree rebuilds on every data change (an unread count, an agent status, the 30 s machine inventory), and a rebuild forgot every row, so closing one row could reopen others. Closed rows now persist across launches, and a selection inside a closed section opens that section instead of going nowhere.
- Closing a row no longer closes the open rows inside it. AppKit announces a row's descendants when the row closes, and those were being recorded as closed, so reopening a project left its worktrees collapsed.
- A rebuild that lands before a project's rows have loaded no longer erases saved row state. Worktrees load after the project row on relaunch, and remote projects after their machine answers, so the sidebar briefly shows parents with nothing under them; nothing is pruned until every row holds the rows it will.
- Sidebar row identities escape their delimiters, so a project root that spells out another row's key cannot make two rows answer to one. This changes the persisted format, so rows closed by an earlier build come back open once.
- Machines added through `pu machine` while the macOS app is running now appear in the sidebar automatically; the app watches `~/.pu/machines.json`, reconnects safely, and handles removals and add races without a restart.
- Project roots that are too broad (home directory, `/`, etc.) are filtered out before the app opens them, so they no longer abort startup; the filtering persists across sessions.

## [0.5.0] — 2026-10-13

### Added
- The daemon and CLI now run on Linux servers. Releases include static `pu` and `pu-engine` builds for x86_64 and aarch64 Linux, and `scripts/install.sh` installs them into `~/.pu/bin`. See `docs/guide/linux-server.md`.
- `pu daemon start|stop|status|install|uninstall`. `install` runs the daemon as a user service (systemd on Linux, launchd on macOS) that restarts after a crash and, on Linux with lingering enabled, keeps running with no one logged in.
- **Machines over SSH** in the macOS app. Add a machine (a name plus an `~/.ssh/config` alias or `user@host[:port]`) from the sidebar footer, and its PurePoint daemon's projects appear under a new MACHINES section. Remote projects work like local ones: open terminals, spawn agents, create worktrees, browse, edit and save files, and review git changes, all running on that machine. The app connects with your own `ssh` configuration, never starts a remote daemon on its own (use Start Daemon), and leaves remote agents running when you disconnect or quit. Machines are shared with `pu machine` through `~/.pu/machines.json`.
- **Point Guard chat bubbles**. Point Guard replies as text-message-style bubbles with an animated typing indicator instead of a single block of text.

### Changed
- The Point Guard surface is darker, and Pi branding is gone.

### Fixed
- A daemon started by the CLI no longer dies when the terminal or SSH session that started it closes. It now runs in its own session and ignores SIGHUP.
- `pu` finds `pu-engine` beside itself, in `~/.pu/bin` or in `~/.cargo/bin` when it is not on `PATH`. A non-interactive SSH session's minimal `PATH` no longer stops it from starting the daemon.
- On Linux, the daemon reads `/proc` instead of running `ps` and `lsof`, so process cleanup and Codex conversation lookup work on minimal servers. Shells fall back to the account's login shell, then `/bin/sh`, instead of `/bin/zsh`.
- Agent Rust build caches no longer fill the disk. Agents in a worktree now build into `<worktree>/target` (the daemon sets `CARGO_TARGET_DIR`), which is deleted with the worktree, and the daemon periodically removes abandoned `/tmp/purepoint-*-target` caches, sweeping harder when the disk is low.
- `/pointguard` info reports no longer reach the model's context.
- Opening the deliberate-naming step no longer flashes the prompt layout first.
- A deferred search focus no longer steals the field focus of an initially selected item.

## [0.2.0] — 2026-03-09

### Added
- **Point Guard terminal** — replaced chat bubble UI with a full terminal that auto-launches Claude Code on startup, with IDE-style stream layout, conversation switching, and configurable launch command/permissions
- **Multi-agent conversations** — browse and resume conversations from Claude Code, Codex, and OpenCode in the sidebar
- **`pu watch`** — live terminal dashboard showing all agents and their status in real time
- **`pu bench` / `pu play`** — suspend and resume agents without killing them
- **`pu pulse`** — one-line workspace heartbeat: agent count, activity, idle status
- **Trigger system** — event-driven triggers that sequence agent workflows, with UI in Agents Hub
- **Agent configuration** — `--agent-args`, `launchArgs`, `--plan` mode, `--no-auto`, and Settings > Agents UI
- **Schedule event editing** — edit events after creation with color customization
- Comprehensive documentation: user guide, CLI reference, contributor guides, reference docs

### Fixed
- PTY file descriptor double-close and EINTR handling
- Terminal focus not restoring on pane click
- `pu send` race where Enter was swallowed by TUI paste mode
- Cmd+N stacking multiple command palettes and routing to wrong project
- Conversation resume using wrong project directory
- Retain cycle in CommandPalettePanel closures
- ManifestWatcher file descriptor double-close
- Unsafe env var mutation replaced with thread-local
- Replaced `ctrlc` crate with `tokio::signal` + terminal Drop guard
- Unicode-safe string truncation throughout
- Replaced panicking `.unwrap()` / `.expect()` with proper error propagation
