# A mesh hub

A mesh hub lets your computers reach each other when they can't connect directly, for example a laptop on a phone hotspot and a desktop behind a home router. Every computer keeps one connection to the hub, and the hub passes sessions between them.

The hub never sees what passes through it. Each session is encrypted end to end between the two computers, and the hub only reads which computer the session is for. A hub that misbehaves can drop or delay a session, but it can't read it, change it, or pretend to be another computer.

## Choose a hub

Pick a computer that stays on and that every other computer can reach: a home server, a small cloud machine, or a desktop with a router port forward. It keeps running its own agents as usual.

On that computer, in the daemon config (`~/.pu/agent-settings.yaml`), say where the others reach it:

```yaml
hubAddresses:
  - hub.example.net:47950
```

Then, on a mesh admin:

```sh
pu mesh hub on --address hub.example.net:47950   # this computer is the hub
pu mesh hub set studio --address hub.example.net:47950   # or name another computer
pu mesh hub off
```

### A hub nobody logs into

On a server with no desktop session, have the daemon run as a service that starts at boot and restarts after a crash:

```sh
pu mesh hub on --headless --address hub.example.net:47950
```

It installs the service first and only then names this computer the hub, so a hub that couldn't start at boot is never named. Running it again is harmless. The daemon is restarted under the service; its agents are suspended and resume. Run it as the user the hub runs as: it refuses root and `sudo`, and on Windows an elevated prompt for another account.

- **Linux:** a systemd user unit, with lingering turned on so it starts at boot. If your system only lets root turn lingering on, run `sudo loginctl enable-linger $USER` and run the command again.
- **macOS:** a launchd agent. It starts when your user's session does, so turn on automatic login for that user for it to start after a reboot. Automatic login isn't available with FileVault on, so a Mac with FileVault isn't a hub that comes back by itself after a reboot: someone has to log in. This is a known gap (MESH-HEADLESS follow-up); a Linux or Windows hub doesn't have it.
- **Windows:** a scheduled task that starts at boot as you, without a stored password, and restarts the daemon after a crash. Registering it needs an elevated prompt once (Run as administrator) opened as your own account. The command then starts the task, which runs the daemon as you, not elevated; it never starts the daemon from the elevated prompt. If the daemon doesn't answer, run `pu daemon start` from a normal terminal. The task replaces the logon entry `pu daemon install` adds. A task that runs without your password can't open secrets Windows protects with it, so the mesh root (`root.key`) is protected for the computer instead, in a file only you, SYSTEM and administrators can read; the headless hub can approve joins. (Not yet checked on Windows hardware.)

`pu mesh status` shows the service and whether it starts at boot. `pu daemon uninstall` removes it.

The new policy reaches the other computers through the current hub. A computer that holds an older policy gets it with `pu mesh policy push` or by file, as before.

## See it working

```sh
pu mesh status            # the hub, and whether this computer is linked
pu mesh hub presence      # who the hub reports online
pu status --mesh          # each computer, reached direct or through the hub
```

If the hub goes away, every computer keeps running its agents and keeps any direct connections. They link again on their own when the hub comes back.

## Restart, update or wake a computer

From an admin, look after any computer in the mesh without logging into it:

```sh
pu mesh restart studio          # restart its daemon
pu mesh update studio           # install the latest release, then restart
pu mesh wake studio             # wake it from sleep with Wake-on-LAN
```

Settings › Devices has the same actions under each computer: Restart Daemon… and Update… while it's online, Wake while it's offline. A restart stops the computer's agents; resume them once its daemon is back, a few seconds later.

- **Update** works on a computer installed from a release (`pu` and `pu-engine` in `~/.pu/bin`). Give `--version 0.9.2` for a particular release. A Mac running the app updates from the app.
- **Wake** needs Wake-on-LAN turned on for the sleeping computer's network adapter, and another computer in the mesh on the same network, online: the hub, or any other. The sleeping computer must have been online once since joining, so the mesh knows its adapter's address. Give `--via <computer>` to choose which computer sends the packet.

There is no remote reboot.

## Limits

The hub bounds what it passes, so a busy or hostile client can't starve the others. The defaults can be changed in the hub's daemon config under `meshHubLimits`: `splices` (64 sessions in all), `memberSplices` (8 to one computer), `sourceSplices` (8 from one address), `pending` (32 waiting for their computer), `spliceMibPerSecond` (16) and `memberMibPerSecond` (32).

**Windows root key = machine DPAPI + DACL.** On Windows the mesh root (`root.key`) is sealed for the computer, so the boot task can open it. The file's permissions are then what keeps it from other accounts: only you and SYSTEM can open it, and administrators can read it, as they could anyway. That is the same protection as the owner-only file on macOS and Linux. Anyone holding a copy of the disk, or of a backup of `~/.pu`, can recover the key without your password unless the disk is encrypted (BitLocker), which a seal for your account alone would have needed. A root key sealed for your account by an older version is sealed for the computer the first time it is used. (Not yet checked on Windows hardware.)
