# Run PurePoint on a Linux server

The PurePoint daemon (`pu-engine`) can run on any Linux machine: a cloud VM, a home server, a build box. It owns that machine's projects, worktrees and agents, and keeps running when you disconnect. You drive it from another machine in your mesh, with the PurePoint app or `pu --machine`, or with `pu` in a shell on the server.

## 1. Install

On the server:

```sh
curl -fsSL https://raw.githubusercontent.com/2witstudios/PurePoint/main/scripts/install.sh | sh
```

This puts static `pu` and `pu-engine` binaries (x86_64 or aarch64) in `~/.pu/bin`. Set `PU_VERSION=1.2.3` to pin a release. Before installing, the script checks the release signature against the PurePoint key it embeds (using `minisign`, or OpenSSL 3, which most distributions ship), and, if the GitHub CLI is installed and signed in, the build provenance with `gh attestation verify`. If it can't verify the download it stops; set `PU_INSTALL_SKIP_VERIFY=1` to install anyway (it warns). A failed check always stops the install. Add `~/.pu/bin` to your `PATH` in `~/.profile`, or call it by full path.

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

## 4. Connect from your machine

The server and the machine you work on have to be in the same [mesh](../product/machines.md). From then on, on your machine:

```sh
pu status                                     # each machine, and whether it answers
pu --machine server --project ~/src/my-repo status
```

In the PurePoint app the server's projects appear in the sidebar next to your own.

Machines talk to each other on TCP port 47950. If the server is behind a firewall, open that port, or put a [hub](mesh-hub.md) between them. Nothing starts the server's daemon from outside, so keep it running as a service (step 2). If you connect from more than one network, give the server a stable address with Tailscale or WireGuard. See [Reliable machine connections](reliable-machine-connections.md).

## 5. Phones and iPads (optional)

Phones and iPads join your mesh as devices: show an invite with `pu mesh invite --phone`, then approve the join with `pu mesh approve` on an admin. They reach this server through the mesh, talking to the daemon itself, so nothing else needs installing. What each device may do is its mesh grant: set it when approving (`--preset view|control|manage`) or change it with `pu mesh grant` / `pu mesh ungrant`, and remove a device with `pu mesh revoke`.

To answer the questions that only you can answer on this server, or to turn on Never ask me there, from your phone or another machine, confirm it once on the server: `pu mesh confirm`.

## Upgrading

Re-run the installer, then restart the daemon so it uses the new binary. Restarting suspends running agents, and they resume when the daemon comes back:

```sh
pu daemon stop && pu daemon start
```

Client and server must speak the same protocol version. `pu daemon status` on the server shows the daemon's, and the app shows a mismatch as an incompatible machine. Upgrade PurePoint on both sides together.

## Troubleshooting

- **`no usable pu-engine`**: `pu` looks beside itself, then in `~/.pu/bin`. Keep both binaries together (`install.sh`, `cargo install` and the macOS app all do). The error lists why each candidate was refused. To use another build, set `PU_ENGINE_PATH` to its path. The binary must be owned by you (or root) and not writable by group or others.
- **Agents can't find `claude`/`codex`**: the daemon takes agent environments from your login shell (`$SHELL -li`). Make sure your `PATH` is exported from `~/.profile` (or `~/.bash_profile`), not only from `~/.bashrc`.
- **`systemctl --user` fails with "Failed to connect to bus"**: you're in a session without a user manager (e.g. `su`). Log in over SSH directly as that user.
- **Logs**: `journalctl --user -u pu-engine` when the daemon runs under systemd, otherwise `~/.pu/daemon.log`.
