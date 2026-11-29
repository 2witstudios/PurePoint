# Machine Connection Hardening Epic

**Status**: IMPLEMENTED (2026-11-29), awaiting Windows CI and an Xcode build and test run before COMPLETED
**Goal**: Remote machines stay connected through network blips, roaming and sleep on every client, and recover within seconds when a link really drops.

## Overview

Users see remote machines go offline and terminals die far more often than their network actually fails, and most often on Windows. Each Windows daemon connection is its own `ssh.exe` login, so one idle machine logs in many times a minute. On a blip every stream retries at the same moment, and sshd's `MaxStartups`, fail2ban or `ufw limit` then refuse the logins that should have repaired the connection. On every platform a terminal stops reconnecting after 20 attempts (about 30 s, and the count is never reset). Reconnects wait out a backoff of up to 60 s instead of reacting to wake and network changes. Fixing these turns most "disconnects" into short pauses, and ones that are left visibly recover by themselves.

---

## Spec Decisions

Record the hardening decisions in `docs/product/machines.md` (and `windows-app.md` WINAPP-013) before any code, so later tasks implement a SPECIFIED contract.

**Requirements**:
- Given the multiplexed relay, should define its framing, versioning and fallback to the per-connection relay as new MACH decisions with Given/should requirements.
- Given the retry and wake rules below, should state them once as cross-platform requirements that the macOS, iPad and Windows tasks cite.

---

## Failure Classification

Classify every failed SSH attempt by its cause and show that cause on the machine, so users and later tasks can tell what is failing.

**Requirements**:
- Given ssh stderr like `kex_exchange_identification: Connection closed by remote host` or `Connection reset by peer` before authentication, should report "the server refused the login (rate limit or MaxStartups)" rather than plain offline.
- Given a timeout, `Network is unreachable` or a DNS failure, should report the network as the cause.
- Given repeated failures, should keep a short per-machine connection log (time, cause, time to recover) that the user can open from the machine's menu.

---

## Terminals Never Give Up While Their Agent Lives

Change attach retry on macOS, iPad and Windows so a pane waits for its machine instead of spending a fixed retry budget.

**Requirements**:
- Given an attach that succeeds after retrying, should reset its retry count.
- Given an attach failing because the machine's connection is down, should wait until the machine reports connected and then reattach, however long the outage lasts.
- Given a reattach, should keep replaying the daemon's buffer (`replay: snapshot`) so no output is lost across the gap.
- Given `AGENT_NOT_FOUND` or the stream closing on agent exit, should still end the session as today.

---

## Retries Follow the Machine's State

Make status, grid and project subscriptions, the project refresh and file and git requests for a remote machine pause while it is offline and resume together once it is back.

**Requirements**:
- Given a machine that went offline, should stop its subscriptions' independent retries (today 0.5–5 s on Windows) and start no new SSH logins except the supervisor's.
- Given the machine reconnects, should resubscribe its streams with random jitter spread over about 1 s, not all at once.
- Given a local daemon, should keep its current retry behaviour.

---

## Multiplexed Relay

Add `pu daemon proxy --mux`, which carries many logical daemon connections over one stdio stream, so a Windows machine needs one long-lived `ssh.exe` instead of one per connection.

**Requirements**:
- Given `--mux`, should exchange a version header, then carry length-prefixed frames to open, send data on, close and ping numbered channels, each channel bridged to its own `~/.pu/daemon.sock` connection.
- Given a channel's socket closing, should close only that channel and leave the others running.
- Given no daemon answering when a channel opens, should refuse that channel with the relay's "no daemon" status, not exit, and never start a daemon (MACH-003).
- Given a remote `pu` that predates `--mux`, should be detected from the header exchange so the client can fall back to the per-connection relay.
- Given a channel that stops reading, should apply backpressure to that channel only and never buffer without limit.

---

## Windows Uses the Multiplexed Relay

Give each Windows machine one supervised `ssh.exe --mux` session, and open every probe, request, subscription and attach for it as a channel on that session.

**Requirements**:
- Given a connected machine, should hold exactly one `ssh.exe` for it, however many projects, panes and requests are open.
- Given no ping reply within 10 s twice in a row, should treat the session as dead, end `ssh.exe` and reconnect, rather than waiting for ssh's 45 s keepalive.
- Given a remote `pu` without `--mux`, should fall back to today's per-connection relay and say on the machine that upgrading PurePoint there improves reliability.
- Given `pu --machine` on Windows, should keep the per-connection relay, since each invocation is short-lived.

---

## Reconnect on Wake and Network Change

Reconnect immediately when the device wakes, its network changes or the app returns to the foreground, instead of waiting out the backoff.

**Requirements**:
- Given a wake from sleep or a network path change (`NWPathMonitor` and `NSWorkspace.didWakeNotification` on macOS, `NWPathMonitor` on iPad, power-resume and network-change notifications on Windows), should reset the backoff and probe or reconnect every machine at once.
- Given a network change while a connection still looks alive, should probe it right away and replace it if the probe does not answer within the probe timeout.
- Given no usable network path, should show machines as waiting for the network and make no SSH attempts until one returns.

---

## Backoff and SSH Option Tuning

Retune reconnect pacing and SSH options consistently on every client.

**Requirements**:
- Given repeated connect failures, should back off 1, 2, 4, 8, then every 15 s, with full random jitter, on macOS, iPad and Windows alike (macOS and Windows go up to 60 s today).
- Given a reconnect on macOS, should reuse the remote home directory resolved on the first connect rather than spending an extra SSH login on it each time.
- Given any SSH command, should pass `ConnectTimeout=10` and `TCPKeepAlive=yes` alongside `ServerAliveInterval=15` and `ServerAliveCountMax=3`.

---

## Machine Readiness Check

Add `pu doctor --machine <name>`, also offered after Add Machine, to check the remote machine for settings that cause drops.

**Requirements**:
- Given a reachable machine, should report its effective `MaxStartups`, `MaxSessions`, `ClientAliveInterval` (from `sshd -T` when readable), whether fail2ban, sshguard or a `ufw limit` rule covers ssh, and whether the machine sleeps when idle.
- Given a setting that will cause drops, should name the exact line to change and why, without changing anything itself.
- Given a check it cannot run without root, should say it was skipped instead of reporting it as passing.

---

## Reliable Connections Guide

Write `docs/guide/reliable-machine-connections.md`, covering a WireGuard overlay (Tailscale or plain WireGuard) for roaming, the sshd settings the readiness check recommends, and keeping the remote machine awake.

**Requirements**:
- Given a user on changing networks, should explain that a stable overlay address lets SSH survive Wi-Fi roams and IP changes, and how to point `ssh_host` at it.
- Given a user who sees "the server refused the login", should lead them from that message to the sshd and fail2ban fix.

---

## Fault-Injection Tests

Add tests that run the relay and clients through a fault-injecting proxy and fake ssh (`PU_SSH`), so recovery is measured rather than assumed.

**Requirements**:
- Given the link dropped for 2 s, 60 s and 10 min, should show every client recover its streams and terminals once the link returns, with terminals replayed rather than ended.
- Given a link that stops answering without closing, should replace the connection within the documented detection time.
- Given a server that refuses logins above a set rate, should show a Windows machine with many panes reconnect without tripping it.

---
