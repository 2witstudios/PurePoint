# Linux phone host

**Maturity: SPECIFIED** | ID Prefix: LPH | Dependencies: `product/point-guard-setup.md`, `architecture/daemon-engine.md`, `architecture/distribution.md`, `architecture/desktop-app-integration.md`, `product/cli.md`

> **Phones reach a host through the mesh (ruling C47, Rev 2.8.7).** Phones and tablets join the mesh as devices (`pu mesh device invite`, `pu mesh device approve`) and reach a computer over its daemon's `pu-device/1` session; their access is a mesh grant (`pu mesh grant`, `pu mesh ungrant`, `pu mesh revoke`). The bridge has no network listener, pairing or device trust of its own. This spec now covers only running Point Guard headless on Linux so that mesh devices get Point Guard chat from the host. The earlier terminal QR, endpoint selection, TLS identity minting, iOS pairing, SSH-machine exposure and device-grant decisions (LPH-007, LPH-008, LPH-010, LPH-011, LPH-012, LPH-013) are retired: device trust and grants are the mesh's (DAEMON-017, PGSET-004, PGSET-012), and a device reaches each computer through that computer's own session.

## Purpose

Run Point Guard on a headless Linux machine running PurePoint, such as a cloud VM or a home server, with no Mac involved, so that mesh devices that reach it get Point Guard chat there. This spec runs the existing Point Guard bridge headless on Linux under `pu phone`.

In scope: packaging, lifecycle, the owner admin channel and headless provider setup. Out of scope: Windows (`guide/linux-server.md` notes its `pu phone` variant), multi-user hosts, mesh enrolment and grants, and agent sandboxing and permissions (the user's responsibility).

## Conceptual Model

```
iPhone/iPad ──pu-device/1 (mesh)──▶ pu-engine (existing systemd user unit)
                                      │  terminates the device session,
                                      │  hands it over ~/.pu/mesh/device.sock
                                      ▼
                                    pu-pointguard (systemd user unit)
                                      ├─ bundled Node + bridge (same code as the Mac)
                                      ├─ Pi child (RPC), native ~/.pi/agent auth/sessions
                                      ├─ parked connections at ~/.pu/mesh/device.sock
                                      ├─ local desktop-chat listener: loopback only
                                      └─ owner admin: Unix socket in a private 0700 dir
owner shell (SSH) ── pu phone … ──▶ owner admin socket
```

- **Host**: a machine running a Point Guard bridge. A Mac host is owned by the Mac app; a **Linux host** is owned by a systemd user unit and administered with `pu phone`.
- **Owner**: on a Mac, the app process holding the admin token. On Linux, the Unix user that runs the unit. Any process running as that uid counts as the owner. Agents run as that uid, so how far to trust them is up to the user (out of scope, see Purpose).
- **Bridge payload**: one versioned directory holding the bundled Node, `bridge/`, production `node_modules`, `support/`, `docs/`, the `pu-point-guard-lock` helper and `runtime-manifest.json`. It ships in lockstep with `pu`/`pu-engine`.
- **Device session**: a mesh device's `pu-device/1` session, terminated by the daemon and handed to the bridge parked at `device.sock`. The bridge serves Point Guard chat on it under the device's grants (PGSET-012). Without the `pu phone` service, the daemon starts its own headless bridge from the same payload, which serves devices everything but Point Guard chat (DAEMON-017).

## Open Questions

! [LPH-001] Ship official nodejs.org glibc Node builds only (glibc ≥ 2.28 and `libatomic.so.1`); musl/Alpine hosts are refused with a clear message — owner chose the best long-term option: PurePoint never maintains its own Node build or depends on an experimental source, and support follows automatically if Node.js publishes official musl builds.
! [LPH-002] A separate opt-in release asset `purepoint-pointguard-<version>-<arch>-linux-gnu.tar.gz` with `.sha256` and a release signature/provenance attestation, unpacked by `install.sh` (`PU_WITH_PHONE=1`) into a new `~/.pu/pointguard/<version>/`; `pu phone` runs only the payload whose manifest `puVersion` equals its own — servers that never use phone access don't pay for Node, and a running version is never modified.
! [LPH-003] A hardened systemd user unit `pu-pointguard.service` written by `pu phone install`, pointing at the exact versioned payload; `pu phone restart` stops only when idle, rewrites the unit for the new version, starts it and prunes payloads nothing runs; `pu phone run` covers hosts without systemd — reuses the proven `pu daemon install` pattern, and all session state lives outside the payload.
! [LPH-004] `${XDG_STATE_HOME:-~/.local/state}/purepoint/point-guard/`, 0700 directories and 0600 files verified with `lstat` — keeps the owner tokens out of `~/.pu`, which has a broader writer set.
! [LPH-005] The command group is `pu phone` — owner decision; it names the user's goal, and the unit can still host Point Guard chat for other clients later.
! [LPH-006] A Unix socket in a directory recreated at 0700 on every start, socket set to 0600 after bind regardless of umask, bearer token still required; `pu` checks directory, socket and token ownership and modes before sending the token — no TCP surface, and other uids are excluded by the filesystem; the owner is the Unix user.
! [LPH-009] `pu phone login` drives the existing `auth.*` admin flows (URLs and device codes printed for another device, no-echo secret prompts, `--api-key-stdin`) — one owner channel that reuses Pi's catalog and stale-commit guards.
! [LPH-014] One bridge with a small platform seam (`platform.js`); only packaging and the owner UI fork — avoids two diverging implementations.

## Research Notes

**Researched: 2026-10-21** against `main` at 2206129.

#### [LPH-001] Node build and libc floor

Option A: official nodejs.org `linux-x64`/`linux-arm64` tarballs (glibc), the same 26.13.0 that the Mac pins.
- Pro: the same upstream, version and SHA256SUMS flow as `node-release.json`; covers Debian/Ubuntu/Fedora/RHEL 8+, Amazon Linux 2023 and Raspberry Pi OS 64-bit.
- Con: needs glibc ≥ 2.28 (Node 26's Linux build floor, unchanged from 22) and `libatomic.so.1`, which Node 26's Linux binaries link and Node 22's did not (the `libatomic1` package on Debian/Ubuntu, `libatomic` on Fedora/RHEL; most installs have it, minimal container images may not). Alpine/musl hosts are unsupported, unlike the static musl `pu` binaries (DIST-004).

Option B: unofficial-builds musl Node.
- Pro: runs on Alpine.
- Con: x64 only for this line, "experimental" tier, a different supply-chain source.

Option C: rely on the system Node.
- Con: breaks PGSET-001's "no external Node" requirement and the pinned-runtime guarantees.

Decided (LPH-001): A. Install detects musl or old glibc and refuses with a clear message; it then runs the bundled `bin/node --version` and refuses, naming glibc ≥ 2.28 and libatomic and quoting the loader's error, if that Node doesn't run (for example without `libatomic.so.1`). Musl support depends on Node.js publishing official musl builds; PurePoint will not build or vendor its own Node.

#### [LPH-002] Packaging and distribution

Option A: a separate release asset `purepoint-pointguard-<version>-<arch>-linux-gnu.tar.gz` plus `.sha256`, installed by `install.sh` only when asked (`PU_WITH_PHONE=1`, or `pu phone install` fetching the matching version). It unpacks to a new `~/.pu/pointguard/<version>/`; the unit names that exact directory, so there is no shared `current` link to race.
- Pro: server users who never use phone access don't download about 40 MB of Node and modules. Versioned dirs let a running bridge keep its files while a new version lands (the same no-overwrite principle as DIST-004's rename install).
- Con: one more asset per arch; install.sh grows an optional path.

Option B: put the payload into the existing `pu` tarball.
- Pro: one download.
- Con: every server pays the size, and a glibc payload sits inside an otherwise static musl tarball that claims "runs on any distribution".

Integrity: the same SHA-256 check as `install.sh:51-58`, plus a release signature or build-provenance attestation that the installer verifies when its tool is present. The bridge payload is code that serves device sessions and holds owner tokens, so it needs at least the guarantees of the `pu` binaries. Lockstep: `runtime-manifest.json` records the `pu` version it was built with. `pu phone` refuses to start or administer a bridge whose manifest version differs from its own, and says to run `pu phone install`.

Decided (LPH-002): A.

#### [LPH-003] Lifecycle

Option A: a dedicated systemd user unit `pu-pointguard.service` written by `pu phone install [--now]`, mirroring `pu daemon install` (`crates/pu-cli/src/service.rs`). `Wants=`/`After=pu-engine.service`, `Restart=on-failure`, `ExecStart=<payload>/bin/node <payload>/bridge/main.js --managed`, an explicit environment, and `KillSignal=SIGTERM` with a `TimeoutStopSec` longer than the bridge's drain. Lingering is reported the same way `pu daemon install` reports it.
- Pro: survives logout and reboot with lingering, reuses the proven service code, and journald collects the (secret-free) logs.
- Con: systemd-only. Non-systemd hosts run `pu phone run` in the foreground under their own supervisor.

Option B: the daemon (`pu-engine`) spawns and owns the bridge.
- Pro: one service.
- Con: Node supply-chain code gets coupled to the daemon's process tree, and DIST-003 "never adopt unknown processes" becomes harder to reason about.

Upgrade: install the new version dir. `pu phone restart` calls admin `runtime.stop` (idle-only), waits for the unit to become inactive, rewrites the unit for the new version dir, starts it, and removes payload dirs nothing runs. Native sessions and the selected provider/cwd live in the state dir and Pi dir, so they survive the switch (PGSET-006). A forced `systemctl --user restart` while busy follows the existing SIGTERM drain and no-replay rules. `runtime.stop` exits 0, so `Restart=on-failure` does not resurrect a deliberate stop.

Decided (LPH-003): A, with `pu phone run` for foreground and non-systemd use. The unit also sets `UMask=0077`, `NoNewPrivileges=yes` and `UnsetEnvironment=` for inherited variables, and `POINT_GUARD_SUPERVISOR=systemd` so a quick restart retries the state lock while its predecessor drains.

#### [LPH-004] State location and modes

Option A: `${XDG_STATE_HOME:-$HOME/.local/state}/purepoint/point-guard/` (runtime.json, owner tokens, admin socket dir).
- Pro: separate from `~/.pu`, which holds daemon metadata shared with project tooling; follows the XDG convention for state that is not config.

Option B: `~/.pu/point-guard/`.
- Pro: one place to look.
- Con: mixes owner tokens into a directory with a broader writer set.

Requirements either way: every directory is created 0700 and verified by `lstat` (not a symlink, owned by the euid, no group/other bits) before use, and files are 0600, as on the Mac (`runtime-state.js`). Native Pi keeps its existing `~/.pi/agent` rules (PGSET: existing native Pi directory permissions). The unit file itself is 0644 and contains no secrets.

Decided (LPH-004): A.

#### [LPH-005] CLI surface

Decided (LPH-005), one `pu phone` group:

| Command | Admin op |
|---|---|
| `pu phone install [--now]` / `uninstall` | unit + payload |
| `pu phone start` / `stop` / `restart` / `status` | systemd + `status` |
| `pu phone run` | foreground `--managed` |
| `pu phone login [provider] [--api-key-stdin]`, `pu phone model <provider>/<id>`, `pu phone cwd <path>` | `providers`, `auth.*`, `model.select`, `runtime.configure` |

Every command works over plain SSH with no TTY features. Devices and their grants are managed with `pu mesh` (C47).

#### [LPH-006] Owner admin channel

There is no app on Linux to hold the admin token or read `admin.json`.

Option A: keep loopback HTTP and the bearer `admin-token` file (Mac parity); `pu` reads both.
- Pro: zero bridge change.
- Con: a TCP listener reachable by every local uid on the host, guarded only by a bearer secret.

Option B: an owner Unix socket at `<state>/admin/admin.sock`. The `admin/` dir is created fresh at each start with mode 0700 and verified with `lstat`, and the socket is set to 0600 with `chmod` right after bind, so its effective mode never depends on umask. The bearer token stays as a second factor and is read from its 0600 file by `pu`. HTTP framing, the `Origin` refusal, size and time limits and the dispatch table (`admin.js`) are reused over the socket.
- Pro: filesystem permissions keep other uids out entirely, and there is no TCP surface. On Linux, `connect(2)` needs write permission on the socket inode, and the 0700 parent covers the window before `chmod`.
- Con: Node has no built-in `SO_PEERCRED`. A peer-uid check needs a small helper (the lock-helper pattern), and the directory check makes it defense in depth only.

Owner authority itself: on Linux the owner is the Unix user. A same-uid process can always reach owner admin, just as it can reach `~/.pu/daemon.sock`.

Decided (LPH-006): B.

#### [LPH-009] Headless provider setup

`ProviderSetup` already exposes Pi's flows as data: `notify` events (auth URLs, codes) and `prompt` with `text`/`secret`/`select`/`manual_code` (`provider.js`). A terminal client can drive them.

Option A: `pu phone login` runs `auth.start`/`auth.status`/`auth.respond` over admin. It prints auth URLs and device codes for the user to open on any device, reads `secret` prompts with echo off, and accepts `manual_code` pastes. `--api-key-stdin` reads a key from a pipe so it never appears in argv or shell history.
- Pro: one owner channel; uses Pi's existing catalog and stale-commit guards (PGSET-003).
- Con: OAuth flows that only finish through a browser redirect to a localhost callback on the host need either a `manual_code` fallback from Pi or an SSH port forward. The CLI lists only the methods the catalog supports headless and labels the rest "needs port-forward".

Option B: run the bundled Pi CLI's own `/login` against the same `~/.pi/agent` (DIST-002 shares native storage).
- Pro: zero new code.
- Con: bypasses the bridge's idle and supersede guards while the bridge is running.

Credentials stay in `~/.pi/agent/auth.json` (0600, existing checks in `native-provider.js`). No credential passes through the bridge state dir, journald or argv.

Decided (LPH-009): A.

#### [LPH-014] Shared vs forked

Shared without a fork: the whole bridge (`runtime.js`, `device.js`, `client.js`, `network.js`, `controller.js`, `core.js`, `rpc.js`, `terminals.js`, `workspace.js`, `daemon.js`, `provider.js`, `native-provider.js`, `lock-helper.js`, `runtime-state.js`, `admin.js`) and the Rust lock helper.

Platform seam: `platform.js` (state dir, host kind and label, admin transport, copy). `runtime.js` takes it as a parameter, not `process.platform` checks spread through the code.

Decided (LPH-014): one bridge with this seam.

Forked: packaging (`package-runtime.py` gains a dir/tarball layout; `sign-runtime.py` stays Mac-only) and the owner UI (the Mac app vs `pu phone`).

## Requirements

- Given a Linux host with phone access installed, `pu phone install --now` should write `pu-pointguard.service` (0644, no secrets) naming the exact versioned payload, enable and start it, and warn when lingering is off.
- Given a payload whose manifest `puVersion` differs from `pu`'s release version, every `pu phone` command that runs or writes the unit should refuse and name the reinstall command.
- Given `pu phone stop` or `restart` while Point Guard is busy, should refuse with the idle message unless `--force`; an idle stop should leave the unit inactive (exit 0, not restarted).
- Given `pu phone restart` after an upgrade, should move the unit to the new payload, keep Point Guard state, and prune only payload versions older than the one kept (never newer ones, the unit's payload or install staging directories).
- Given `pu phone login`, should print auth URLs, device codes and links for use on another device, read secrets without echo or from `--api-key-stdin`, cancel the attempt on any exit except success, and say that a restart applies it.
- Given the running service, should park connections at `~/.pu/mesh/device.sock` so mesh devices reaching this host get Point Guard chat (`device_hello` feature `point_guard`), and open no network listener.
- Given a Linux host, `status` and `admin.json` should carry `hostKind: "linux"` and a `hostLabel` of `[A-Za-z0-9-]{1,63}`, for display only.

## Interfaces

| Interface | Shape |
|---|---|
| Release asset | `purepoint-pointguard-<version>-<x86_64\|aarch64>-linux-gnu.tar.gz` + `.sha256` + GitHub build-provenance attestation |
| Install | `install.sh`: `PU_WITH_PHONE=1` (download) or `PU_PHONE_ARCHIVE=<tarball>` (local); exit 3 for an unsupported libc with `pu`/`pu-engine` still installed |
| Payload | `~/.pu/pointguard/<version>/{bin/node, bin/point-guard-lock, bridge/, node_modules/, runtime-manifest.json}`; manifest `{"schemaVersion":1,"layout":"linux","puVersion":…}` |
| Release version | `pu` compiled with `PU_RELEASE_VERSION=<tag>` in release builds (crate version otherwise); `pu phone` and the manifest must match exactly |
| Unit | `~/.config/systemd/user/pu-pointguard.service`: `ExecStart=<payload>/bin/node <payload>/bridge/main.js --managed`, explicit `Environment=` (`POINT_GUARD_STATE_DIR`, `POINT_GUARD_PU_PATH`, `POINT_GUARD_PU_HOME`, `POINT_GUARD_LOCK_HELPER_PATH`, `POINT_GUARD_SUPERVISOR=systemd`, `HOME`, `PATH`), `UnsetEnvironment=`, `UMask=0077`, `NoNewPrivileges`, `LockPersonality`, `RestrictRealtime`, `RestrictSUIDSGID`, `SystemCallArchitectures=native`, `Restart=on-failure`, `KillMode=mixed` |
| State | `${XDG_STATE_HOME:-~/.local/state}/purepoint/point-guard/` (0700): `runtime.json`, `admin-token`, `desktop-chat-token`, `admin.json` (`adminSocket`, never `adminURL`), `admin/admin.sock` (0600 in a 0700 dir) |
| Owner admin | HTTP/1.1 `POST /admin/v1` over the Unix socket, `Authorization: Bearer <admin-token>`; operations as on the Mac (`point-guard-setup.md` Interfaces) |
| Device sessions | parked connections at `~/.pu/mesh/device.sock`, served by the daemon (DAEMON-017) |

## Security requirements (parity and Linux-specific)

These apply to the Linux host, and those marked (shared) also apply to the Mac bridge.

- Given the bridge, should open no network listener: devices arrive only through the daemon's `device.sock`, which the daemon owns (0600, same-uid peer check). (shared)
- Given any device message or broadcast, should re-ask the device's grants and check the chat, terminals or workspace grant that applies before acting or sending. (shared, PGSET-012)
- Given the owner admin channel on Linux, should listen only on a Unix socket in a freshly created 0700 directory, set the socket's mode explicitly after bind independent of umask, and still require the admin bearer token. (LPH-006)
- Given the state and admin directories, should create them 0700 and their files 0600, and refuse to start (with recovery text) when an existing entry is a symlink, owned by another uid, or group/other-accessible. (LPH-004)
- Given the systemd unit, should launch with an explicit environment that excludes `NODE_OPTIONS`, `NODE_PATH`, `LD_PRELOAD`, `PI_MOBILE_*`, `PU_AGENT_ID`, `PU_PROJECT_ROOT` and owner bootstrap variables, and the bridge should pass no owner `POINT_GUARD_*` variable to the Pi child, as on the Mac.
- Given an installed bridge payload, should verify its checksum and release signature before activation, refuse to run a payload whose manifest version differs from `pu`, and never overwrite the files of a running version in place. (LPH-002)
- Given logs, should never contain credentials, prompts or terminal content. (shared, unchanged)

## Edge Cases

- **Two bridges on one host** (`pu phone run` while the unit is active): the state lock refuses the second (`lock_busy`) and nothing is adopted.
- **No `pu phone` service**: devices reaching the host still get terminals, workspaces and conversations from the daemon's own headless bridge (started from the installed payload), with no Point Guard chat.
- **`pu` upgraded but bridge payload not**: `pu phone` reports the version mismatch and does not administer it until `pu phone install`.
- **musl/Alpine host**: install refuses with a clear "glibc ≥ 2.28 required for phone access" message, and `pu`/`pu-engine` keep working.
- **glibc host without `libatomic.so.1`** (e.g. a minimal container image): the bundled Node doesn't start, so install refuses with a message naming glibc ≥ 2.28, libatomic and its package, followed by the loader's error, and `pu`/`pu-engine` keep working.
- **No lingering**: `pu phone install` warns, as `pu daemon install` does, that the bridge stops at logout.

## Implementation plan

Implemented on `pu/linux-phone-host`. It builds on PR #264 (chat grants) and PR #265 (owner-only daemon socket, explicit `pu-engine` lookup: the bridge runs the `pu` beside the installed `pu-engine`). The user guide is [`guide/linux-server.md`](../guide/linux-server.md#5-point-guard-chat-for-phones-and-ipads-optional).

## Risks

- **Size and supply chain**: a Linux bridge payload ships the bridge's ~175 lockfile production packages (some platform-optional) and a Node runtime to servers. Its integrity guarantees must not be weaker than the `pu` binaries'.
- **glibc-only** support excludes Alpine hosts until Node.js publishes official musl builds (LPH-001).
- **Headless OAuth** coverage depends on which Pi providers offer manual-code or device-code flows. API keys always work.
