# Run PurePoint on a Linux server

The PurePoint daemon (`pu-engine`) can run on any Linux machine you can reach over SSH: a cloud VM, a home server, a build box. It owns that machine's projects, worktrees and agents, and keeps running when you disconnect. You drive it from another computer with `pu --machine` or the PurePoint app's Machines section (see [Machines over SSH](../product/machines.md)), or with `pu` in an SSH session on the server.

## 1. Install

On the server:

```sh
curl -fsSL https://raw.githubusercontent.com/2witstudios/PurePoint/main/scripts/install.sh | sh
```

This puts static `pu` and `pu-engine` binaries (x86_64 or aarch64) in `~/.pu/bin`. Set `PU_VERSION=1.2.3` to pin a release. Before installing, the script checks the release signature against the PurePoint key it embeds (using `minisign`, or OpenSSL 3, which most distributions ship), and, if the GitHub CLI is installed and signed in, the build provenance with `gh attestation verify`. If it can't verify the download it stops; set `PU_INSTALL_SKIP_VERIFY=1` to install anyway (it warns). A failed check always stops the install. Add `~/.pu/bin` to your `PATH` in `~/.profile`, or call it by full path.

To give phones and iPads in your mesh Point Guard chat on this server, also install phone access:

```sh
curl -fsSL https://raw.githubusercontent.com/2witstudios/PurePoint/main/scripts/install.sh | PU_WITH_PHONE=1 sh
pu phone install --now
```

Phone access adds the Point Guard bridge, with its own copy of Node.js, in `~/.pu/pointguard/<version>/`. It needs glibc 2.28 or newer and `libatomic` (the `libatomic1` package on Debian/Ubuntu, `libatomic` on Fedora/RHEL; most installs already have it), so it doesn't run on Alpine or other musl systems. On those hosts the installer says so, and `pu` and `pu-engine` still install and work.

The payload is verified like `pu` itself: its SHA-256, then the release signature (with `minisign` or OpenSSL 3) or its build provenance (with a signed-in `gh`). Installation stops if a check fails or none can run, unless you set `PU_INSTALL_SKIP_VERIFY=1`. An existing version directory is never modified. Set `PU_PHONE_ARCHIVE` to install a local payload tarball.

Also install `git` and the agent CLIs you use (`claude`, `codex`, …) as that same user, and sign in to them.

To build from source instead, run `cargo install --path crates/pu-cli` and `cargo install --path crates/pu-engine`.

## 2. Keep the daemon running

```sh
pu daemon install --now
sudo loginctl enable-linger "$USER"
```

`pu daemon install` writes a systemd user unit (`~/.config/systemd/user/pu-engine.service`) and enables it. It starts the daemon only with `--now`; without it, run `pu daemon start` or wait for the next boot or login. It also tells you if lingering is off. Without lingering, systemd stops your user services when your last SSH session ends and doesn't start them at boot.

| Command | What it does |
|---|---|
| `pu daemon status` | Daemon health, plus the service state |
| `pu daemon start` / `stop` | Start or stop the daemon; through systemd when the unit is installed |
| `pu daemon uninstall` | Disable and remove the unit |
| `journalctl --user -u pu-engine` | Daemon logs when it runs under systemd |

You can also skip systemd. Any `pu` command starts the daemon on demand, detached from your shell (in its own session, ignoring SIGHUP), so it survives you logging out. It won't restart after a crash or reboot, though. If logind is configured with `KillUserProcesses=yes`, only a lingering systemd unit survives logout.

## 3. Register projects

```sh
cd ~/src/my-repo && pu init
```

Each project is registered with the server's daemon, so every client of that daemon sees it.

## 4. Connect from your computer

On your Mac (or any machine with `pu` and SSH access to the server):

```sh
pu machine add server me@server.example.com   # or an ~/.ssh/config alias
pu machine status server
pu --machine server --project ~/src/my-repo status
```

The client forwards its connection over SSH to `~/.pu/daemon.sock` on the server, using your own `~/.ssh/config`, keys and agent. It never starts the remote daemon on its own; if the daemon is stopped, run `pu machine start server`. In the PurePoint app, add the same machine from the sidebar footer; its projects then appear under MACHINES.

Run `pu doctor --machine server` once to check the server for settings that drop connections: sshd's `MaxStartups` and `ClientAliveInterval`, fail2ban, sshguard, `ufw limit` and sleep. It names the fix for each and changes nothing. If you connect from more than one network, give the server a stable address with Tailscale or WireGuard. See [Reliable machine connections](reliable-machine-connections.md).

## 5. Point Guard chat for phones and iPads (optional)

Phones and iPads join your mesh as devices (`pu mesh device invite`, then `pu mesh device approve` on an admin) and reach this server through the mesh. With phone access installed (step 1), they also get Point Guard chat on this server:

```sh
pu phone install --now        # systemd user service pu-pointguard.service
pu phone login                # list providers; then: pu phone login <provider>
pu phone restart              # apply the sign-in
pu phone model                # list models; then: pu phone model <provider>/<model>
pu phone cwd ~/src            # Point Guard's working folder (applies on restart)
```

What each device may do is its mesh grant: set it when approving (`--preset view|control|manage`) or change it with `pu mesh grant` / `pu mesh ungrant`, and remove a device with `pu mesh revoke`. Point Guard itself listens on no network port.

How it stays private:

- The owner channel is a Unix socket in a private `0700` directory under `~/.local/state/purepoint/point-guard/`, and it still needs a token. `pu` refuses to use it unless the directory, socket and token are private to you. There is no admin TCP port.
- The service runs with an explicit environment (`NODE_OPTIONS`, `LD_PRELOAD` and similar inherited variables are removed), `UMask=0077` and `NoNewPrivileges=yes`.

On hosts without systemd, run `pu phone run` under your own supervisor instead.

On a Windows PC the same commands work without a service: `pu phone install --now` registers the logon entry `HKCU\…\Run\PurePoint Point Guard` and starts Point Guard in the background, state lives in `%LOCALAPPDATA%\PurePoint\point-guard`, and the owner channel is a token-guarded named pipe that `pu` uses only when its server runs as you. Nothing restarts Point Guard after a crash; run `pu phone start`.

## Upgrading

Re-run the installer (with `PU_WITH_PHONE=1` if you use phone access), then restart the daemon so it uses the new binary. Restarting suspends running agents, and they resume when the daemon comes back:

```sh
pu daemon stop && pu daemon start
pu phone restart   # phone access: waits until Point Guard is idle, then moves to the new version
```

Client and server must speak the same protocol version. `pu daemon status` on the server shows the daemon's, and `pu machine status` on a client reports a mismatch as `incompatible`. Upgrade PurePoint on both sides together.

## Troubleshooting

- **`no usable pu-engine`**: `pu` looks beside itself, then in `~/.pu/bin`. Keep both binaries together (`install.sh`, `cargo install` and the macOS app all do). The error lists why each candidate was refused. To use another build, set `PU_ENGINE_PATH` to its path. The binary must be owned by you (or root) and not writable by group or others.
- **Agents can't find `claude`/`codex`**: the daemon takes agent environments from your login shell (`$SHELL -li`). Make sure your `PATH` is exported from `~/.profile` (or `~/.bash_profile`), not only from `~/.bashrc`.
- **`systemctl --user` fails with "Failed to connect to bus"**: you're in a session without a user manager (e.g. `su`). Log in over SSH directly as that user.
- **`pu phone` says the payload is for another pu version**: phone access runs only with the exact `pu` it was released with. Re-run the installer with `PU_WITH_PHONE=1`, then `pu phone restart`.
- **Point Guard stops when you log out**: enable lingering with `sudo loginctl enable-linger $USER`.
- **Logs**: `journalctl --user -u pu-pointguard`. They never contain credentials, prompts or terminal content.
