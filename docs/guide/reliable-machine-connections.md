# Reliable Machine Connections

PurePoint reaches other machines over SSH (see [Run PurePoint on a Linux server](linux-server.md) and [Remote machines on Windows](windows.md#remote-machines)). The machine's daemon owns its agents, so a dropped connection never stops remote work, and clients reconnect by themselves. Most connections that drop more often than expected do so because of the network or the server's SSH settings, not PurePoint. This guide covers both, and what to change.

To check a machine, run:

```sh
pu doctor --machine <name>
```

It reports what it found and the exact fix for each problem, and it changes nothing on either machine. See [Check a machine](#check-a-machine-with-pu-doctor) below.

## Why connections drop

- **Your address changes.** A TCP connection is tied to the two addresses it was opened between. Moving from Wi-Fi to Ethernet, joining another network, or a VPN coming up gives your machine a new address, and every connection on the old one is dead, even before ssh notices. PurePoint reconnects, but the drop still happens.
- **Sleep.** A machine that sleeps stops answering. When the client is the one that slept, its connections are usually gone when it wakes.
- **Idle timeouts in NAT and firewalls.** Home routers, carrier NAT and cloud NAT gateways forget a connection that has been silent for a while (often a few minutes), then drop its packets. PurePoint's ssh commands send a keepalive every 15 s, and the server can send its own (`ClientAliveInterval`).
- **Server login limits.** A client that reconnects after a network blip opens several SSH logins at once. sshd's `MaxStartups` (default `10:30:100`) starts dropping new unauthenticated connections at random once 10 are in progress, and fail2ban, sshguard and `ufw limit` (6 connections in 30 s) ban an address that connects too often. The logins that should repair the connection are then refused.

## Give every machine a stable address

A WireGuard overlay gives each device an address that stays the same on every network. Roaming between networks then changes only the path underneath, and SSH over the overlay keeps working through short changes. It also removes the need to open SSH to the internet.

### Tailscale

[Tailscale](https://tailscale.com) is the easiest way: install it on your machine and on each one you connect to, and sign in to the same tailnet on both.

```sh
tailscale ip -4            # on the machine: its 100.x.y.z address
tailscale status           # on your machine: both devices listed
```

With MagicDNS on, each machine is also reachable by name, e.g. `studio` or `studio.<tailnet>.ts.net`.

### Plain WireGuard

Give each peer a fixed address in a private range (e.g. `10.8.0.0/24`), and set `PersistentKeepalive = 25` on the peer that sits behind NAT so the tunnel stays open while idle. Point SSH at the machine's tunnel address.

### Point the machine at the overlay address

`ssh_host` is whatever you pass to `pu machine add`. Use the overlay name or address:

```sh
pu machine remove studio
pu machine add studio me@studio.example.ts.net
```

Or keep the machine's entry and change where its `~/.ssh/config` alias points:

```
Host studio
    HostName studio.example.ts.net   # or 100.x.y.z / 10.8.0.2
    User me
```

`pu doctor --machine studio` shows the host, port and user that ssh actually connects to (the `ssh client` line).

## Server SSH settings

Set these in `/etc/ssh/sshd_config` on the machine. For each keyword sshd uses the first value it reads, and on most distributions `sshd_config` includes `/etc/ssh/sshd_config.d/*.conf` at the top, so a file there (e.g. `/etc/ssh/sshd_config.d/purepoint.conf`) overrides the main file.

```
MaxStartups 30:30:100
ClientAliveInterval 15
ClientAliveCountMax 4
TCPKeepAlive yes
```

- `MaxStartups 30:30:100` lets 30 logins be in progress before sshd starts dropping new ones, enough for a reconnect burst. macOS starts one sshd per connection, so it does not limit logins there.
- `ClientAliveInterval 15` with `ClientAliveCountMax 4` makes the server send a keepalive every 15 s, which keeps NAT state alive from its side too, and closes a session after a minute with no reply.
- `TCPKeepAlive yes` (the default) lets the server notice a client whose network went away.
- `MaxSessions` (default 10) limits how many sessions one SSH connection can carry. The iPad app carries each daemon connection as a session, and opens another connection past this limit.

Check the effective values with `sudo sshd -T | grep -Ei '^(maxstartups|maxsessions|clientalive|tcpkeepalive)'`, then reload sshd: `sudo systemctl reload ssh` on Debian and Ubuntu, `sudo systemctl reload sshd` on most other distributions. On macOS, new connections use the change at once.

If logins are slow (`pu doctor` warns when one takes more than 3 s), set `UseDNS no` in `sshd_config`, and `GSSAPIAuthentication no` for the host in your `~/.ssh/config`. Every reconnect pays for a slow login.

## fail2ban, sshguard and ufw

These protect SSH from password guessing, but they also ban a legitimate client that reconnects often. Keep them, and exempt your own devices.

**fail2ban.** In `/etc/fail2ban/jail.local`, under `[DEFAULT]`, list your machine's address (or your overlay's range) in `ignoreip`, then restart fail2ban:

```ini
[DEFAULT]
ignoreip = 127.0.0.1/8 ::1 100.64.0.0/10
```

```sh
sudo systemctl restart fail2ban
sudo fail2ban-client status sshd             # currently banned addresses
sudo fail2ban-client set sshd unbanip <addr> # lift a ban now
```

`100.64.0.0/10` is the range Tailscale uses. Use your WireGuard subnet, or a single address, otherwise. `pu doctor` prints the address the remote machine sees you connect from.

**sshguard.** Add the address or range to its whitelist file (`WHITELIST_FILE` in `/etc/sshguard/sshguard.conf`; `/etc/sshguard/whitelist` on Debian and Ubuntu), then `sudo systemctl restart sshguard`.

**ufw.** `ufw limit ssh` denies an address that opens 6 connections within 30 s. Replace the limit with an allow rule, adding the new rule before removing the old one so you are never locked out:

```sh
sudo ufw allow 22/tcp
sudo ufw delete limit 22/tcp
```

Use the rule as `sudo ufw status` shows it (`22/tcp`, `OpenSSH`, or your SSH port). If the rule has a source in the `From` column (`22/tcp  LIMIT  192.0.2.7`), keep it in both commands (`sudo ufw allow proto tcp from 192.0.2.7 to any port 22`, then `sudo ufw delete limit proto tcp from 192.0.2.7 to any port 22`), or the new rule lets every address in. `pu doctor` names these commands for you, or says to replace the rule by hand when it cannot restate it. To keep a limit for everyone else, allow your overlay first: `sudo ufw allow from 100.64.0.0/10 to any port 22 proto tcp`.

## Keep the machine awake

A machine that sleeps drops every connection to it, and its agents stop until it wakes.

- **macOS:** `sudo pmset -a sleep 0` turns off system sleep. On a laptop, `sudo pmset -c sleep 0` does so only while it is charging. The display can still sleep. Check with `pmset -g`.
- **Linux:** `sudo systemctl mask sleep.target suspend.target hibernate.target hybrid-sleep.target` stops the machine from suspending, whatever a desktop idle timer or a closed lid asks for. `sudo systemctl unmask …` undoes it.
- **Windows:** set **Settings → System → Power → Sleep** to **Never** when plugged in, or run `powercfg /change standby-timeout-ac 0`.

## Check a machine with `pu doctor`

```sh
pu doctor --machine studio
pu doctor --machine studio --json
```

It runs three ssh commands and changes nothing on either machine:

1. `ssh -G <ssh_host>` shows the options your own ssh config sets for the host. PurePoint passes its own `ConnectTimeout`, `TCPKeepAlive`, `ServerAlive*` and `ControlMaster` options on its connections, so these only affect your other ssh sessions.
2. A timed `ssh -o BatchMode=yes <ssh_host> true` login. If it fails, `pu doctor` reports why and exits with status 1. This is the only case where it exits non-zero.
3. One login running a `/bin/sh` script on the machine that reads `sshd -T`, whether fail2ban or sshguard are running, `ufw status`, the sleep settings, whether `pu` is on the `PATH` PurePoint uses, whether it supports `pu daemon proxy --mux`, and whether the daemon answers. It never starts the daemon.

Each result is `ok`, `warn` with the fix beneath it, or `skip` with the reason. `sshd -T` and `ufw status` need root: `pu doctor` tries `sudo -n`, which never prompts, and if that needs a password the check is reported as `skipped (needs sudo)` rather than passing. Run the command it names on the machine yourself in that case.

On a Windows machine, the checks of the machine itself are skipped: it has no `/bin/sh`. The client and login checks still run.

Example:

```
Checking studio (me@studio). Nothing is changed on either machine.

  ok    ssh client         connects to studio.example.ts.net port 22 as me; your config: ...
  ok    login              logged in in 0.4 s
  ok    remote OS          Linux
  warn  sshd MaxStartups   MaxStartups 10:30:100: once 10 logins are in progress sshd drops new ones, so a reconnect burst gets refused
                           fix: Set `MaxStartups 30:30:100` in /etc/ssh/sshd_config; then reload sshd: ...
  warn  fail2ban           fail2ban is running: it bans an address after repeated failed or dropped logins, ...
                           fix: Add this machine's address (100.101.102.103) to `ignoreip` under `[DEFAULT]` in /etc/fail2ban/jail.local, ...
  skip  ufw                skipped (needs sudo): `ufw status` needs root and `sudo -n` needs a password. ...
  ok    daemon             running

5 ok, 2 to fix, 1 skipped.
```

## What the connection errors mean

When an ssh connection fails, PurePoint names the cause after ssh's own message, e.g. `machine studio (me@studio) is unreachable over ssh: kex_exchange_identification: Connection closed by remote host — The server refused the login (rate limit or MaxStartups). …`

| Message | Cause | What to do |
|---|---|---|
| The server refused the login (rate limit or MaxStartups). | sshd closed or reset the connection before authentication: `MaxStartups`, fail2ban, sshguard or a firewall rate limit. | Raise `MaxStartups` and exempt your address from fail2ban, sshguard and `ufw limit` ([above](#fail2ban-sshguard-and-ufw)). If you are banned now, wait for the ban to expire or lift it from the machine's console. |
| The machine could not be reached over the network (or a firewall such as fail2ban dropped it). | A timeout, no route, a DNS failure, nothing listening on the SSH port, or a connection that dropped mid-session. fail2ban usually drops packets silently, so a ban can look like this too. | Check that the machine is on and awake and that `ssh_host` resolves. Use an overlay address ([above](#give-every-machine-a-stable-address)). If it started after many reconnects, check fail2ban. |
| The server rejected the SSH key. | `Permission denied`: no key the server accepts was offered. | `ssh <ssh_host> true` must log in without a prompt. Load your key with `ssh-add`, or add its public key to `~/.ssh/authorized_keys` on the machine. |
| The machine's host key is unknown or changed. | The host is not in `known_hosts`, or its key changed. | Run `ssh <ssh_host>` once and confirm the key. If the machine was reinstalled, remove the old key with `ssh-keygen -R <host>` first. |
| PurePoint is not installed on the machine. | `pu` was not found there (exit 127, or 9009 on Windows). | Install PurePoint on the machine. `pu` must be in `~/.pu/bin`, `~/.cargo/bin` or on the login `PATH`. |
| The machine is reachable but its daemon is stopped. | The relay reached the machine but no daemon answers (exit 69). | `pu machine start <name>`. |
| The SSH connection failed. | Anything else. | Run `ssh -v <ssh_host> true` to see where it stops. |

Every ssh command PurePoint runs passes `-o ConnectTimeout=10 -o TCPKeepAlive=yes`, so a dial to an unreachable host fails within 10 s. Long-lived connections also pass `-o ServerAliveInterval=15 -o ServerAliveCountMax=3`, so ssh gives up on a silent connection after 45 s and PurePoint reconnects.
