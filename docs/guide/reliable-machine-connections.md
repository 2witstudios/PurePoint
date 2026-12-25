# Reliable Machine Connections

Your machines reach each other through the [mesh](../product/machines.md): each machine's daemon holds an encrypted session to the others, directly or through a [hub](mesh-hub.md). The machine that runs an agent owns it, so a dropped connection never stops remote work, and sessions reconnect by themselves. When connections drop more often than you expect, the cause is usually the network or a machine that sleeps. This guide covers both.

To see how each machine is doing, run:

```sh
pu status                 # each machine: whether it answers, and by which route (direct or hub)
pu mesh status            # this machine's membership, and its link to the hub
```

In the desktop app, open **Settings › Machines & devices** and choose the machine. One that can't be reached says why, **What PurePoint tried** lists each address, and its connection log lists the last 50 drops with their cause.

## Why connections drop

- **An address changes.** A TCP connection is tied to the two addresses it was opened between. Moving from Wi-Fi to Ethernet, joining another network or a VPN coming up gives your machine a new address, and every connection on the old one is dead. PurePoint notices the change and reconnects at once, but the drop still happens.
- **Sleep.** A machine that sleeps stops answering. When it's your own machine that slept, its connections are usually gone when it wakes.
- **NAT and firewalls.** A home router lets connections out but not in, so two machines behind different routers can't reach each other directly. A firewall that blocks the mesh port has the same effect.

## Give every machine a stable address

A WireGuard overlay gives each device an address that stays the same on every network. Roaming then changes only the path underneath, and connections over the overlay last through short changes. It also lets machines behind different routers reach each other directly, without opening a port to the internet.

### Tailscale

[Tailscale](https://tailscale.com) is the easiest way: install it on each machine and sign in to the same tailnet.

```sh
tailscale ip -4            # this machine's 100.x.y.z address
tailscale status           # every device in the tailnet
```

With MagicDNS on, each machine is also reachable by name, e.g. `studio` or `studio.<tailnet>.ts.net`.

### Plain WireGuard

Give each peer a fixed address in a private range (e.g. `10.8.0.0/24`), and set `PersistentKeepalive = 25` on the peer that sits behind NAT so the tunnel stays open while idle.

### Tell the mesh the address

A machine that joins with a code already knows the addresses of the machine that made it. For any other machine, or after an address changes, add its overlay name or address on the machine that connects:

```sh
pu mesh peer add studio studio.example.ts.net     # port 47950 unless you add :<port>
```

## Open the mesh port

Each daemon listens on TCP port 47950. For a direct connection, the machine being reached has to accept it:

- **Linux with ufw:** `sudo ufw allow 47950/tcp`. To accept it only over Tailscale, use `sudo ufw allow in on tailscale0 to any port 47950 proto tcp`.
- **A cloud machine:** allow TCP 47950 in the provider's firewall or security group too.

Only members of your mesh can open a session on it.

## Use a hub when machines can't connect directly

If neither machine can accept a connection, make a third one that both can reach the [hub](mesh-hub.md). Each machine keeps one connection to it, and the hub passes on sessions it can't read.

## Keep the machine awake

A machine that sleeps drops every connection to it, and its agents stop until it wakes.

- **macOS:** `sudo pmset -a sleep 0` turns off system sleep. On a laptop, `sudo pmset -c sleep 0` does so only while it is charging. The display can still sleep. Check with `pmset -g`.
- **Linux:** `sudo systemctl mask sleep.target suspend.target hibernate.target hybrid-sleep.target` stops the machine from suspending, whatever a desktop idle timer or a closed lid asks for. `sudo systemctl unmask …` undoes it.
- **Windows:** set **Settings → System → Power → Sleep** to **Never** when plugged in, or run `powercfg /change standby-timeout-ac 0`.

An admin can wake a sleeping machine with `pu mesh wake <machine>`; see [Restart, update or wake a machine](mesh-hub.md#restart-update-or-wake-a-machine).

## Keep the daemon running

Nothing starts a daemon from another machine. Run `pu daemon install --now` on each machine, so its daemon starts at login (or at boot, on a Linux server with lingering on) and restarts after a crash. See [Run PurePoint on a Linux server](linux-server.md#2-keep-the-daemon-running).
