# Push Notifications

**Maturity: SPECIFIED** | ID Prefix: PUSH | Dependencies: `product/daemon.md`, `product/ipad-app.md`, `product/machines.md`, `product/cli.md`

## Purpose

Tell the person on their iPhone or iPad when an agent needs them, even when PurePoint is closed or the device is locked. A question or a permission request pushes by default. A finished turn or an error pushes only if the person turns it on. A tap opens that agent. While the app is running, the iPad's local notifications (IPAD-014) still cover machines that do not push to it.

## Conceptual Model

- **Sender** = each machine's daemon (`pu-engine`). It watches every agent's signal, decides which changes are news, and sends one push per event to each registered device. Apps never send pushes.
- **Device** = one install of the iPhone or iPad app, registered with each daemon it reaches. A registration holds the device id, a label, the relay URL, the relay's ticket, the device's X25519 preview key, the host tag the app uses to name that machine, the kinds it wants and whether it wants previews. Daemons keep up to 32 devices in `~/.pu/push/devices.json` (mode 0600). At start, a daemon drops the ones no mesh member registered: they date from machines over SSH, and their apps can no longer unregister.
- **Relay** = `services/push-relay`, a stateless Vercel function and the only holder of PurePoint's APNs key. `POST /v1/register` trades an APNs token for a **ticket** (the token, topic and environment sealed with the relay's secret). `POST /v1/send` opens a ticket and pushes to Apple. Daemons store tickets but cannot read the token inside one.
- **Direct sender** = optional, and off by default. A daemon that has its owner's own `.p8` key and the relay's ticket secret can open tickets and push to Apple itself, skipping the relay for sending (see the [guide](../guide/push-notifications.md#send-with-your-own-apns-key)).
- **Preview** = the agent name, project, worktree and question text, sealed (`pp1`) on the machine to one device's key. The app's Notification Service Extension opens it, so neither the relay nor Apple can read it.

```
iPhone/iPad ──APNs token──► relay /v1/register ──ticket──► app
     app ──push_register (ticket, preview key, kinds)──► each machine's daemon
         (over the device's mesh session)
daemon ──signal change──► event ──sealed preview──► relay /v1/send ──► APNs ──► device
                                                └─ or, with sender: direct ──► APNs
```

## Decisions

! [PUSH-001] The daemon is the only sender. A push never resolves, reads or answers anything, and notifications have no action buttons. The signal state stays the truth; a tap re-reads it.

! [PUSH-002] Previews are end-to-end encrypted to a per-device key. In the clear, a push carries only the generic alert ("An agent has a question."), the app's host tag, the agent id, the kind and an opaque event id (a SHA-256 prefix). Previews are off until the person turns them on, per device: a command that waits for permission can hold a secret.

! [PUSH-003] Tickets are stateless, with no App Attest and no rate limiting. A ticket reaches only the device that asked for it, and Apple throttles per device.

! [PUSH-004] The device names the relay that issued its ticket. The daemon accepts only https relay URLs (http for loopback only). There is no daemon-side relay setting to keep in step with the app.

! [PUSH-005] Each event goes out once. Dedup keys are per agent and request for questions and permissions, and per agent, turn and kind for outcomes. They are kept across restarts in `~/.pu/push/sent.json`. On a daemon's first look, finished and errored turns are recorded but not sent. Pending questions still go out, because someone is still waiting.

! [PUSH-006] The direct sender is opt-in and reads its secrets from files. `~/.pu/push/sender.yaml` holds paths and ids, never key material. The key and the ticket secret are kept only in memory and never logged. If it cannot load, every push fails with the reason; it does not quietly fall back to the relay.

## Requirements

### Events

- REQ-PUSH-001: Given an agent's current signal with a pending question or permission request of authoritative or source-confirmed confidence, should send one Question or Permission event to every device that wants that kind.
- REQ-PUSH-019: Given an agent that runs `pu trigger stuck`, should send one Question event whose preview is the reason.
- REQ-PUSH-002: Given a trusted completed or errored outcome, should send one Finished or Error event to the devices that turned that kind on. Interrupted turns are not sent.
- REQ-PUSH-003: Given an expired, stale or low-confidence signal, should send nothing.
- REQ-PUSH-004: Given the same request or turn on later ticks or after a daemon restart, should not send it again.

### Payload

- REQ-PUSH-005: Given an event, should send an alert titled "PurePoint" with the kind's generic body, the default sound and `thread-id` set to the agent id, plus `pp` = `{v: 1, h: host tag, a: agent id, k: kind, e: event id}`. With previews on, it should add `s`: the `pp1` box of `{t: title, s: kind, b: body, p: project root, w: worktree}`, sealed to the device key with the event id as associated data.
- REQ-PUSH-006: Given a push, should set the collapse id to `pp-<agent id>` and an expiry one hour ahead.
- REQ-PUSH-007: Given a push the extension can decrypt, should show the agent and project as the title, the kind as the subtitle and the question or request text as the body. Given one it cannot decrypt, should show the generic alert unchanged.

### Delivery

- REQ-PUSH-008: Given a retry answer (Apple throttled or failed, or the relay was unreachable), should try again after 5 s, 30 s and 120 s, then give up.
- REQ-PUSH-009: Given a gone answer (an unregistered or invalid token, or a ticket the relay no longer accepts), should drop the device until it registers again. Each attempt uses the registration held then, and an answer about one replaced meanwhile doesn't drop the new one.
- REQ-PUSH-018: Given a registration a mesh member made, should check that member's `push_register` grant before every attempt to send, retries included. Without it (withdrawn, denied here, certificate expired, off the roster) should send nothing and drop the registration. While the mesh policy can't be read, should send nothing and keep it.
- REQ-PUSH-019: Given a member removing its own registration, should allow it without the grant, and answer with that member's registrations only. A device may always remove its own push ID, registered or not. A machine relaying it for the device needs the grant itself.
- REQ-PUSH-010: Given `~/.pu/push/sender.yaml` with `sender: direct`, should open each ticket with the configured ticket secret and push to APNs over HTTP/2 with the owner's key. It should send the same payload, collapse id and expiry, with `apns-push-type: alert` and priority 10, and classify Apple's answers as the relay does.
- REQ-PUSH-011: Given no `sender.yaml`, or `sender: relay`, should send through the relay named in each registration.

### Apps

- REQ-PUSH-012: Given push on in the app (the default in builds that name a relay), should ask for notification permission, get an APNs token, get a new ticket at each launch from the relay named in the build's `PPPushRelayURL` (the last one stands in while that relay can't be reached), and register with every machine whose daemon speaks protocol 22 or later. An iPhone or iPad in a mesh registers as `device-<its member ID>` with every machine in it whose grants include push, through its open device session.
- REQ-PUSH-013: Given push turned off, or the device revoked on its machine, should unregister the device from every machine, including machines that were offline at the time.
- REQ-PUSH-014: Given a tap, should connect the machine named by the host tag if needed and open the agent on that machine, also when the tap launches the app. For a mesh machine the tag is its member ID. If the open session can't reach that machine, should open one to it directly.
- REQ-PUSH-015: Given a machine that pushes to this device, should not also post local notifications for it (iPad). Given a push while the app is open, should show it unless that agent is on screen.
- REQ-PUSH-016: Given a build without `PPPushRelayURL`, should hide the push settings and register nothing.

### CLI

- REQ-PUSH-017: `pu push devices` lists the devices this machine pushes to, with their kinds, previews and last result. `pu push test <device>` sends one test push now, without retries, and prints the outcome. `pu push remove <device>` stops pushing to a device. All take `--json` and need protocol 22.

## Interfaces

| Daemon request | Fields | Answer |
| --- | --- | --- |
| `push_register` | `device`: `{device_id, label, relay, ticket, preview_key, host_tag, kinds: {question, permission, finished, error}, previews}` | the devices registered: every one for a local client, its own for a mesh member. Re-registering the same id replaces it |
| `push_unregister` | `device_id` | the devices left: every one for a local client, its own for a mesh member |
| `push_devices` | — | devices without their tickets |
| `push_test` | `device_id` | the outcome: `sent`, `gone`, `retry` or `failed`, with a reason |

App settings are kept in `UserDefaults`: `PP_push_enabled`, `PP_push_question`, `PP_push_permission`, `PP_push_finished`, `PP_push_error`, `PP_push_previews`, and the last ticket with its token and relay as `PP_push_ticket`, `PP_push_ticket_token` and `PP_push_ticket_relay`. The preview key is in the Keychain (service `dev.purepoint.push-preview`, readable after first unlock, this device only), shared with the extension through the `PPPushKeychainGroup` access group.

## Verification

- Rust: event selection, dedup and gone handling (`crates/pu-engine/src/push/`); the `pp1` seal against the shared vector `seal_vector.txt`; the direct sender against a relay-issued ticket and a loopback HTTP/2 server.
- Relay: `npm test` in `services/push-relay` (mocked APNs).
- Swift: `apps/shared/Notifications/check-push.sh` opens the daemon's vector with CryptoKit, renews tickets and typechecks the extension. `PushPayloadTests` covers routing, previews and config.
- iPhone: `PhonePushTests` covers the registration and who is told. iPad: `TabletMeshTests` covers those and the tap.
- On-device proof (locked and terminated iPhone and iPad, tap to open, revoke stops pushes) is the owner's.
