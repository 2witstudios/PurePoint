# PurePoint on Windows

PurePoint runs natively on Windows 11 (22H2 or later, x64 and arm64). You get the same daemon (`pu-engine`) and CLI (`pu`) as on macOS and Linux, plus a desktop app with the macOS app's features. Agents run in Windows terminals (ConPTY), and there is no WSL dependency. For the design and requirements, see [`docs/product/windows-app.md`](../product/windows-app.md).

## Install

**Desktop app.** Download `PurePoint_<version>_x64-setup.exe` from [Releases](https://github.com/2witstudios/purepoint/releases) and run it. It installs for your user only and needs no administrator rights. If WebView2 is missing, the installer installs it. On first launch the app:

- copies `pu.exe` and `pu-engine.exe` to `%USERPROFILE%\.pu\bin` and adds that folder to your user `PATH` (open a new terminal to pick it up);
- installs the PurePoint plugin for Claude Code;
- starts the daemon and supervises it while the app is open.

The installer isn't code-signed yet, so SmartScreen shows "Windows protected your PC" the first time. Choose **More info**, then **Run anyway**.

**Updates.** The app checks for a new release shortly after it starts and then once a day, and asks before it downloads and installs one (**Check for Updates…** checks right away). Updates are signed, and the app installs only an update signed with the PurePoint release key. v0.8.0 predates update signing; to leave it, install v0.8.1 or later by hand once.

There is also `PurePoint_<version>_arm64-setup.exe` for Arm PCs. The arm64 installer is built in CI but has not been tested on Arm hardware yet.

**CLI only.** From PowerShell:

```powershell
irm https://raw.githubusercontent.com/2witstudios/PurePoint/main/scripts/install.ps1 | iex
```

The script downloads the release archive and its checksum and checks who built it before installing. When the release has a `.minisig` signature, it verifies it against the PurePoint key built into the script (with `minisign` if it's on `PATH`, otherwise with its own verifier). When the GitHub CLI is installed and signed in (`gh auth login`), it also runs `gh attestation verify`. At least one of the two must succeed, and a check that fails always stops the install. If neither can run, for example for a release without signatures and no signed-in `gh`, the install stops unless you set `PU_INSTALL_SKIP_VERIFY=1`, which installs with a warning. It then removes the downloaded-from-the-internet mark from the binaries and installs them to `%USERPROFILE%\.pu\bin`. Set `PU_VERSION` to pin a release. The script doesn't change `PATH`: it prints the command to add the folder, or does it when you save the script and run it with `-AddToPath`.

**From source.** You need Rust 1.95 (MSVC; `rust-toolchain.toml` selects it), Node 22+, Git for Windows and the Visual Studio C++ build tools.

```powershell
git clone https://github.com/2witstudios/purepoint.git
cd purepoint
cargo build --release -p pu-cli -p pu-engine
cd apps\purepoint-windows
npm ci
npm run tauri dev          # run the app against your build
node scripts/build-release.mjs   # build the installer (see the app README)
```

## Keep the daemon running

Any `pu` command starts the daemon if it isn't running, detached from your terminal. The desktop app also starts it. To start it at every sign-in:

```powershell
pu daemon install --now     # adds an HKCU Run value "PurePoint Engine"; no admin needed
pu daemon status            # daemon health and the autostart state
pu daemon uninstall         # removes the Run value
```

Windows has no `launchd` or `systemd`. Autostart uses your user's Run key, and agents run in your own interactive session.

To have the app itself open when you log in, turn on **Launch at login** in Settings › General. It is off at first. The switch shows what Windows has: if you turn PurePoint off under Settings › Apps › Startup, it says so and takes you there. Removing the app removes the entry. An update from inside the app keeps it. If you run a newer installer yourself and let it uninstall the old version first, turn the switch on again afterwards. With either, somebody has to log in after a restart: until then, the agents on this PC can't be reached from a phone or another computer. Only [a mesh hub without a login](mesh-hub.md) starts before that.

## Agents on Windows

- **Claude Code, Codex, OpenCode.** Install them as you normally would: the native installers, or npm (which gives `.cmd` shims such as `codex.cmd`). PurePoint finds them through `PATH` and `PATHEXT`. A forwarding shim is launched by running its target `.exe` directly, so Ctrl-C reaches the agent.
- **Shell.** `pu spawn --agent terminal` and a machine's home shell use `pwsh` if it's installed, otherwise Windows PowerShell, otherwise `cmd`.
- **Environment.** Agents get the daemon's environment merged with your current user and system `PATH` from the registry, so tools you installed after signing in are found without restarting. `NO_COLOR` is removed, because agents' TUIs need colour to work.
- **Stopping.** `pu kill` and `pu bench` stop the whole process tree, including grandchildren, through a Job Object.

## Remote machines

A Windows PC works with the other machines in its mesh, whether they run Linux, macOS or Windows. Their projects appear in the sidebar, and `pu --machine <name>` runs a command on one of them. Your PC's own daemon holds the connections, so it has to be running. Settings › Machines & devices lists them, says why one can't be reached and what to do about it, and adds another with a code.

If a machine goes offline more often than your network does, see [Reliable machine connections](reliable-machine-connections.md).

## Browser

Choose **Browser** beside **Files** in the create dialog or **Open Browser** in an empty pane for any project. You can also run `pu browser show localhost:3000` from the project. The browser runs on the project's own machine, so `localhost` opens that machine's dev server. A local Windows project can use the Microsoft Edge that ships with Windows 11, or an installed Chrome, Chromium or Brave. Set `PU_BROWSER` for the daemon to choose a specific executable. All projects on the PC share one browser profile and its sign-ins, under `%USERPROFILE%\.pu\browser\profile`.

## Phones and iPads

Phones and iPads reach this PC through your mesh as devices: show an invite with `pu mesh invite --phone`, then approve it with `pu mesh approve`. They talk to the daemon itself, so the app doesn't need to be running.

## Where things live

| What | Where |
|---|---|
| CLI and daemon | `%USERPROFILE%\.pu\bin\pu.exe`, `pu-engine.exe` |
| Daemon state, logs, registry of projects | `%USERPROFILE%\.pu\` (`daemon.log`, `daemon.sock.pid`, …) |
| Daemon IPC | a private named pipe `\\.\pipe\purepoint-<hash>-daemon` (only your user can open it) |
| Project data | `<project>\.pu\` (manifest, worktrees, `workspaces.json`), the same as on macOS |

## Remove PurePoint

Uninstall the app from **Settings → Apps → Installed apps**. The uninstaller stops the app and the daemon, deletes the program files and removes the sign-in Run values for the app and the daemon (`PurePoint Engine`). Tick **Delete the application data** to also remove the app's own settings and WebView2 data (`%APPDATA%\dev.purepoint.app`, `%LOCALAPPDATA%\dev.purepoint.app`).

It keeps everything outside the install folder:

- `%USERPROFILE%\.pu`: the copied `pu.exe` and `pu-engine.exe`, the daemon's state and logs and your agent settings;
- the `%USERPROFILE%\.pu\bin` entry in your user `PATH`;
- PurePoint's skills in `%USERPROFILE%\.agents\skills` (`pu`, `pu-orchestrate`, `pu-design`) and their links in `%USERPROFILE%\.claude\skills`;
- each project's `.pu` folder and worktrees.

To remove the rest, run these in PowerShell. Do the first before uninstalling the app (or any time, if you installed only the CLI):

```powershell
pu daemon uninstall           # remove the daemon's Run value
pu daemon stop
foreach ($s in 'pu','pu-orchestrate','pu-design') {
  Remove-Item -Recurse -Force "$env:USERPROFILE\.claude\skills\$s", "$env:USERPROFILE\.agents\skills\$s" -ErrorAction SilentlyContinue
}
Remove-Item -Recurse -Force "$env:USERPROFILE\.pu"
```

Then remove `%USERPROFILE%\.pu\bin` from your user `PATH`: run `rundll32 sysdm.cpl,EditEnvironmentVariables`, select **Path** under your user variables, choose **Edit** and delete the entry. Delete a project's `.pu` folder only once you no longer need its worktrees.

## A PC nobody sits at

What only you may do takes the PurePoint app on the PC: answering a question that only you can answer, choosing how much agents may do with your apps, rules that allow something, turning **Never ask me** on, approving a role, and choosing a command that fetches a key. `pu` in a terminal is refused there, also over SSH, because an agent can have Windows start a program that looks as if you had. Looking works, and so does what only takes away.

**The app has to lie where only you can change it**, as in the folder that its installer suggests. In one that other accounts on the PC can write to, as folders on a second drive often are, another account could replace the app, so PurePoint refuses it there and says why. Install it again in the suggested folder.

**Use Remote Desktop:** connect to the PC with it, signed in as the account PurePoint runs in, and open the PurePoint app there. A phone or machine you confirmed on that PC can answer the questions too, but it can't choose the level or approve a role. Do both once over Remote Desktop, and the PC works on without the app.

## Troubleshooting

- **`pu` is not recognised.** Open a new terminal after the first app launch, or add `%USERPROFILE%\.pu\bin` to your user `PATH`.
- **"refusing … served by another user / pid …".** Another process is holding the daemon's pipe name. Run `pu daemon stop`, end any stray `pu-engine.exe` in Task Manager, then try again.
- **Running `pu` from an administrator terminal** works with the normal daemon. Clients refuse a daemon that is below Medium integrity, or that runs in an AppContainer or with a restricted token.
- **A worktree won't delete: "… is locked by another process".** An editor, a file watcher, antivirus or an agent that is still exiting has a file open. Close it and run `pu clean` again. PurePoint retries briefly, then names the locked file.
- **Slow builds inside worktrees.** Microsoft Defender scans every file Cargo or npm writes. Adding a Defender exclusion for your projects' `.pu\worktrees` folders (and `target\`) speeds up agent builds a lot. Only do this for folders you trust.
- **Long paths.** PurePoint passes `core.longpaths=true` to git for files inside worktrees. A worktree name long enough to push git's own folder path past 260 characters still fails, so keep worktree names short.
- **Logs.** The daemon writes `%USERPROFILE%\.pu\daemon.log`. `pu daemon status` shows where it is.
