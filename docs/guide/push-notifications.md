# Push notifications on iPhone and iPad

PurePoint can buzz your iPhone or iPad when an agent asks a question or needs permission. It works even when the app is closed or the device is locked. Each machine's daemon sends the push; tap it to open that agent.

## Turn it on

Push is on by default in builds that support it. The first time the app connects to a machine, allow notifications when iOS asks. To choose which events push, or to turn push off:

- **iPad:** Settings › General › **Push notifications**.
- **iPhone:** **Devices** › **Notifications**.

Questions and permission requests are on by default. Finished turns and errors are off; turn them on there if you want them. The app registers itself with every machine it is connected to, and with any machine it connects to later. The iPhone registers through its paired machine.

A notification says only "An agent has a question." at first. Turn on **Show previews** to see the agent, its project and the question, or the command that needs permission. They can then show on the lock screen too, and a command can hold a secret; iOS decides that under Settings › Notifications › **Show Previews**.

Previews are encrypted on the machine for your device alone. With or without them, the PurePoint relay and Apple see the kind of event, the IDs of the agent and the machine, the device it goes to and the time. The relay also sees the network address of the machine that sent it.

Machines need PurePoint with daemon protocol 22 or later. An older machine is skipped until it is updated.

## Check it from the machine

```sh
pu push devices                 # the devices this machine pushes to
pu push test <device-id>        # send one test notification now
pu push remove <device-id>      # stop pushing to a device
```

`pu push test` prints what happened:
- `sent`: Apple accepted it.
- `gone`: the device's registration is no longer valid; open the app to register again.
- `retry`: Apple or the relay was busy or unreachable.
- `failed`: the push was rejected, with a reason.

Turning push off in the app removes the device from every machine. Revoking an iPhone on its machine removes it too.

## Send with your own APNs key

By default, a machine hands each push to the PurePoint relay, which holds the APNs key. If you run your own relay, you can have the daemon send to Apple directly with your own key instead. It sends the same notifications, and each one goes from the machine to Apple without passing through the relay. This is off unless you turn it on.

The apps still register with a relay to get their tickets. The daemon opens those tickets with the relay's ticket secret, so you need both:

- the APNs auth key (`.p8`) that Apple issued for your team, with its Key ID and your Team ID;
- the relay's `TICKET_SECRET` (see [`services/push-relay`](../../services/push-relay/README.md)).

1. Put the key and the secret in files only you can read:

   ```sh
   mkdir -p ~/.pu/push
   cp ~/Downloads/AuthKey_ABC123DEFG.p8 ~/.pu/push/
   printf '%s\n' "$TICKET_SECRET" > ~/.pu/push/ticket-secret
   chmod 600 ~/.pu/push/AuthKey_ABC123DEFG.p8 ~/.pu/push/ticket-secret
   ```

2. Create `~/.pu/push/sender.yaml`:

   ```yaml
   sender: direct
   keyPath: ~/.pu/push/AuthKey_ABC123DEFG.p8
   keyId: ABC123DEFG
   teamId: YOURTEAMID
   ticketSecretPath: ~/.pu/push/ticket-secret
   ```

   Paths may start with `~/`, be absolute, or be relative to `~/.pu/push`. The file holds only paths and ids. Never paste the key itself into it; the daemon rejects any field it doesn't know.

3. Restart the daemon (`pu daemon stop`, then `pu daemon start`, or quit and reopen the app). The daemon reads `sender.yaml` once, at start.

4. Run `pu push test <device-id>`. It should print `sent`.

If the key or the secret can't be read, every push fails with a reason that names the file, never its contents, and `pu push test` shows it. The daemon doesn't fall back to the relay, so a mistake is visible rather than silent. It also warns in its log when either file is readable by other users.

To go back to the relay, delete `sender.yaml` (or set `sender: relay`) and restart the daemon.

## Troubleshooting

- **No push settings in the app:** this build doesn't name a relay (`PPPushRelayURL`). Push is available only in builds that set one.
- **`pu push devices` is empty:** open the app on the device with push turned on, and check that it's connected to this machine.
- **Pushes stop after a relay secret change:** changing `TICKET_SECRET` invalidates every ticket. Apps get a new ticket each time they start, so close the app and open it again.
