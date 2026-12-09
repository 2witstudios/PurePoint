# PurePoint push relay

A stateless function that sends PurePoint's push notifications to Apple (APNs)
on behalf of PurePoint daemons. Only it holds PurePoint's APNs signing key, so
the key never ships inside an app or a daemon.

It stores nothing and logs no payloads. Notification previews are encrypted on
the host for one device before they reach the relay, so the relay and Apple see
only ciphertext.

## Operations

`POST /v1/register` with `{ "apnsToken", "topic", "environment" }` returns
`{ "ticket" }`. The iOS app calls this after iOS gives it an APNs token, then
hands the ticket to each daemon it is paired with. `topic` is the app's bundle
id (allowed: `dev.purepoint.ios`, `com.2witstudios.PurePoint.ipad`), and
`environment` is `production` or `development` (Xcode debug builds).

A ticket is the token, topic and environment sealed with AES-256-GCM under a
key derived from `TICKET_SECRET`. A daemon can store and present a ticket but
cannot read the APNs token inside it or make one for another device.

`POST /v1/send` with `{ "ticket", "payload", "priority"?, "collapseId"?, "expiration"? }`
sends one alert push. `payload` is the APNs JSON (with `aps`, at most 4 KiB).
The answer is `{ "result", "status", "reason"? }`, where `result` is:

| result | meaning | what the daemon does |
| --- | --- | --- |
| `sent` | Apple accepted the push | nothing (acceptance is not display) |
| `gone` | the token is no longer valid | drops that device |
| `retry` | Apple throttled, failed or was unreachable | tries later, with backoff |
| `failed` | Apple rejected this push | gives up on this push |

A forged or foreign ticket gets `401`, a malformed request `400`, and a relay
missing its configuration `503`.

## Deploy (owner)

1. In the Apple Developer account (team `M96WTV3CKX`), create a key with
   **Apple Push Notifications service (APNs)** enabled. Download the `.p8`
   once and note its Key ID.
2. Create a Vercel project with **Root Directory** `services/push-relay`.
   Hobby is enough.
3. Set these environment variables (Production):

   | variable | value |
   | --- | --- |
   | `APNS_KEY_P8` | the `.p8` file's contents (escaped `\n` newlines are fine) |
   | `APNS_KEY_ID` | the key's Key ID |
   | `APNS_TEAM_ID` | `M96WTV3CKX` |
   | `TICKET_SECRET` | 32+ random characters, e.g. `openssl rand -base64 48` |
   | `TICKET_SECRET_PREVIOUS` | optional: the old secret while rotating |
   | `APNS_TOPICS` | optional: comma-separated bundle ids, defaults to the two apps |

4. Deploy, and note the deployment URL: daemons send to it (`push.relay_url`).

Changing `TICKET_SECRET` invalidates every ticket. To rotate, move the old value
to `TICKET_SECRET_PREVIOUS`; apps re-register on their next launch, after which
the previous secret can be removed.

There is no rate limiting or App Attest yet (plan decision PUSH-DEC-2): a
ticket only reaches the device that asked for it, and Apple throttles per
device.

## Test

```sh
npm test
```

The tests need no network, Apple account or Vercel. They mock APNs and run a
local HTTP/2 server.
