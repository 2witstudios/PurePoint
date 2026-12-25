# Simulator

**Maturity: SPECIFIED** | ID Prefix: SIM | Dependencies: `architecture/ipc-api.md`, `architecture/daemon-engine.md`, `product/browser.md`, `product/machines.md`, `product/desktop-app.md`, `product/ipad-app.md`, `product/windows-app.md`, `product/cli.md`

## Purpose

Show a phone simulator live beside a chat, so the person can touch it and agents can drive it. It is an iOS simulator or an Android emulator on the machine where the project's agents run. A pane shows it on any device in the mesh, including devices that cannot run a simulator themselves. It follows the [browser](browser.md): the same panes, the same rule for who drives, the same frame flow.

"Device" already means a paired phone or iPad in the mesh. Text for the person says "simulator" or "phone".

## Conceptual Model

- **Simulator** = an iOS simulator or Android emulator (AVD) on the daemon's machine. It belongs to the machine, not to a project.
- **PurePoint's own** = one simulator per platform that PurePoint makes the first time an agent opens one without naming it ("PurePoint iPhone", "PurePoint Phone"). Any other is the person's, and is used only when named.
- **Claim** = one agent of one project has the simulator. Other agents are refused until it ends.
- **Driver** = who may act: agents, or the person at a pane. Reading (snapshot, screenshot, logs) always works.
- **Pane** = a `sim_attach` stream: frames and state out, the person's input in.

```
agent ── pu sim tap e3 ───────────┐                    ┌─ iOS: simctl, expo-device-hub, agent-device
                                  ├─► machine's daemon ┤
pane (Mac / iPad / iPhone / PC) ──┘                    └─ Android: adb, the emulator's control port
```

## Decisions

! [SIM-D1] **Only the daemon talks to the engines.** Their ports and tokens never reach a pane, a phone or a log.

! [SIM-D2] **iOS uses two pinned npm packages**, `expo-device-hub` 0.30.0 (live screen, touches, keys, outline) and `agent-device` 0.22.13 (text no key types, and the lock), run by a private Node. The hub also carries the small program that settles permissions on the simulator: `simctl` knows none for notifications, and what it grants for photos apps do not see. The first open downloads them (about 200 MB on disk) to `~/.pu/sim/<version set>/`. Every file is checked against a hash built into the daemon, and no install script runs. The person's own Node is never used. Xcode's `simctl` does the rest.

! [SIM-D3] **Android downloads nothing.** The daemon speaks to the emulator's own control port (gRPC on 127.0.0.1, with the emulator's token) for pictures, touches, keys and the clipboard, and uses the SDK's `adb` for the rest. `expo-device-hub` streams Android only as H.264, which the panes do not take. The SDK is found at `ANDROID_HOME`, `ANDROID_SDK_ROOT` or Android Studio's usual place, and must hold the emulator and one phone image. Phones on a cable are not listed. Looking for emulators starts nothing: `adb`, whose server then stays for good, is run only when that server or an emulator's console already listens.

! [SIM-D4] **Frames follow the browser's rules**, in shared code: base64 JPEG, the newest frame wins, at most two unacknowledged, no larger than the largest pane needs (1200 pixels at most).

! [SIM-D5] **A claim ends** when its agent closes it or exits, or after ten minutes without use. The minutes do not count while a person drives.

! [SIM-D6] **The person wins.** Input from a pane takes control at once, and an agent's swipe already under way lifts its finger and stops. Agents' acts are then refused with `SIM_HUMAN_DRIVING`. Control returns to agents when someone hands it back or the last pane leaves.

! [SIM-D7] **An idle simulator is let go of after 15 minutes.** It is turned off only when this boot is one PurePoint started. A boot the person started is never turned off. Simulators stay on when the daemon stops; the next daemon finds the ones PurePoint started.

! [SIM-D8] **Watching is View, driving is Control** (`sim_attach` and `sim` in a grant). Every op on a pane's stream is checked as an op of its own.

! [SIM-D9] **Another machine's member sees only what its projects have.** With a grant for project A it sees PurePoint's own simulators, and those an agent of project A has. While another project's agent has one of PurePoint's own, a peer sees that it is in use, but not by which agent or project, and ops on it answer `SIM_IN_USE`. The person's own, unless an agent of project A has it, answers `SIM_NOT_FOUND`, word for word the same as one that does not exist. It may name only agents of its project (`SIM_NOT_YOUR_AGENT`). An open pane closes as soon as another project's agent claims what it shows, and a read under way answers nothing. PurePoint's own is not wiped between claims: once a claim ends, a peer may see what it left there, such as another project's app, its data and its log.

! [SIM-D10] **Files stay where they may.** A path from another machine's member must lie inside its project after links and `..` are resolved (`SIM_BAD_PATH`), and it opens no `file:` address (`SIM_BAD_URL`): an iOS simulator's apps read the Mac's own files. No screenshot or recording ever replaces a file, whoever asks (`SIM_FILE_EXISTS`).

! [SIM-D11] **Opening changes a few of the simulator's settings, the person's own included.** iOS: accessibility is on, or apps have no outline; smart punctuation, autocorrection, automatic capitals and the double-space period are off, or `--` arrives as a dash. Android: the on-screen keyboard stays closed, or it covers where a swipe begins; and PurePoint's own stays awake. The person's own is woken when it is opened, and sleeps again when they set it to.

## Requirements

- Given a finger or a key a viewer has down, should lift it when that viewer leaves, when agents get control back and when another viewer does something. Should ignore what the viewer still sends of it.
- Given an agent opens a simulator without naming one, should use PurePoint's own on iOS where the machine can run it, else Android, and make it once however many agents ask.
- Given an agent opens one, should show it in the agent's workspace while it starts, with what it is waiting for (`--no-show` leaves it out). Should open it all the same, with a note, when no app is there to show it or the app declines.
- Given an opening that fails, should say why in the pane, with a way to try again, and end the claim that opening made.
- Given a snapshot, should print each thing once, with a ref (`e5`) on it. Refs hold until the next snapshot. A ref whose element moved is tapped where it is now; one that is gone is `SIM_STALE_REF`.
- Given a screen with nothing to read but the app itself, as just after an app comes up, a snapshot or a label should look again for up to 4 s, then answer that it cannot be read yet (`SIM_FAILED`). It never says that the screen is empty, or that the label is not there.
- Given Rotate without an orientation, should turn a quarter clockwise, or to the left when asked. The daemon works out where that is, not the app. An iPhone skips upside down, which its apps refuse. When the screen does not follow, the next Rotate goes on from the orientation last asked for. An orientation asked for by name is always sent as asked.
- Given text from a pane that does not arrive, or a Lock or Shake it pressed that fails, should tell that pane why (`SIM_FAILED`). A Lock or Shake pressed again before the first is done counts once, and one still waiting is dropped when its pane goes or gives control back.
- Given a label, should act on the one thing with that label, and refuse when there are several (`SIM_AMBIGUOUS`). A row and what is inside it count as one. An empty field with no label is found by its placeholder.
- Given text for a field, should replace what is in it, and type any language and emoji as written. When the field still reads as before, the phone refuses the text or its connection ends on the way, should answer `SIM_FAILED`, never `ok`, and not submit.
- Given a scroll, should move the list as far as it says and stop there, without a fling past rows nobody saw. One up or down longer than half the screen is made of two drags, so that none begins above or below the list.
- Given a recording, should save it when it is stopped, when its claim ends or after 30 minutes. Android before 14 stops by itself after three.
- Given a point picked in a pane, should answer with the smallest element there, however the phone is turned, and a picture cut out of a full-size screenshot with 16 points around it. The application itself, and a container that says nothing, are no answer (`SIM_NOT_FOUND`). Picking reads: it takes no control, and works while another drives.
- Given text on standard input (`pu sim type <target> -`), should show it on no command line and in no output, log or error of PurePoint's. On an iPhone, text that no key types (such as é) goes to the test runner in a file that is deleted once it is typed, and Apple's test runner may keep it in logs of its own.
- Given a wait for text to go, should not take a screen that cannot be read yet for one without it.
- Given a permission, a place, a text size or a notification, should answer `ok` only when the phone took it. An app that is not installed is `SIM_NO_APP`, though Apple's tools say nothing of it. What a kind of simulator cannot do is `SIM_UNSUPPORTED`, with the reason.
- Given a turned simulator, should take positions on the upright screen as it looks now, from agents and panes alike.
- Given a simulator that goes off, on or both, here or outside PurePoint, should take touches in its new boot. A pane says it was turned off, and shows it again by itself once it is back on.
- Given a simulator restarted outside PurePoint while another is in use, should refuse to connect to it (`SIM_NOT_READY`) and say to turn it off first: the iOS engine must restart to touch the new boot, and that would interrupt the other one.
- Given Select Element in a pane and a click on the screen, should outline the smallest element there and show a card with its label, and with Add to Chat and Cancel (SIM-31). Nothing is sent to the simulator, no control is taken, and it works while an agent drives. Escape cancels. A pane that may only watch does not offer it. When the screen turns or the simulator goes off, the outline goes.
- Given Add to Chat, should put the element in the message box of the workspace's chat, after what is typed there, and send nothing. With several chats it is the one used last. With none, the pane says so and keeps the selection.
- Given what an element says (its label, value and identifier), should treat it as untrusted: each in double quotes, on one line, no invisible characters, double quotes inside made single, 200 characters at most. The card shows the identifier too, before it is added.
- Given Open Link in a pane's menu, should open the web page or deep link on the simulator (SIM-32). An address without a scheme is a web page: `http` for localhost and numeric addresses, `https` for others.
- Given a pane's More menu, should set or clear the simulator's location and set its text size, and press volume up, volume down and shake, showing only the buttons the simulator lists (SIM-33, SIM-34). What a simulator cannot do, it says in the pane (`SIM_UNSUPPORTED`).
- Given a `.app`, `.ipa` or `.apk` file dropped on a pane, should install it and start it (SIM-35). When the install does not say which app it was, should say that it is installed and start nothing. When the simulator is on another computer, should say so.
- Given a pane with the keyboard, should take the shortcuts of Apple's Simulator (SIM-36): Home (⇧⌘H), Lock (⌘L), rotate left and right (⌘← and ⌘→), screenshot (⌘S) and record (⌘R). They come before PurePoint's own while the pane has the keyboard.
- Given a simulator that is deleted, should end its claim and close its panes (`removed`) within seconds. A list that fails is not a deletion.
- Given a daemon that stops, starts again or dies, should leave none of the engines' processes behind.

## Interfaces

- CLI: [`pu sim`](cli.md). Wire: [IPC reference, Simulator](../reference/ipc-api.md#simulator). Protocol 27.
- Files on the daemon's machine: `~/.pu/sim/screenshots/`, `~/.pu/sim/recordings/`, `~/.pu/sim/<version set>/`, and `sim/` in each daemon's own state folder.
- Workspace: a tab of kind `simulator`, opened with `show_sim`. Showing one whose pane's stream has ended connects it again. To a daemon older than protocol 27, the Mac and iPad describe such a tab as a page: it can't read the word, and would end the project's workspace stream.

## Limits

- **iOS paste**: text a person pastes in a pane that no key types (é, emoji) makes iOS ask "Allow Paste", every time, and arrives once they allow it. While nobody answers, the pane says nothing. Agents' text does not. The first time an agent types such text, or uses the lock, a test runner starts on the simulator, which takes about half a minute.
- **Android paste**: such text goes through the phone's clipboard, and replaces what was there.
- **Android outlines** cannot be read while something on the screen keeps moving. Take a screenshot instead. Each look starts `uiautomator` on the phone anew, so a snapshot takes seconds (median 2.7 s, at most 8.7 s on CI's emulator), and so does anything that finds an element by ref or label, or waits for a text. Taps on a point do not wait for it.
- **Empty fields on Android 14**: a field shows its hint as its text while it is empty, and that Android does not say which it is. The outline then adds `(maybe its hint)` to the field's value, typed or not. An Android that names the hint reads an empty field as empty. `type` with a ref or a label replaces the text either way.
- **Android app names** are package names: its shell does not tell what an icon is called.
- **An emulator the person started without its control port** has to be turned off and opened from PurePoint.
- **Volume on iOS**: what `expo-device-hub` sends for an iPhone simulator's volume buttons has no effect (tried on iOS 18.5 and 26.3 with Xcode 27.2), so `sim.buttons` leaves them out. Xcode 27.2's `devicectl` can set a simulator's volume to a level, which PurePoint does not use yet.
- **Lock on an always-on iPhone** (an iPhone 17) takes about two seconds longer: it is done once the screen is off. Unlocked before that, iOS leaves the screen dimmed and keys do not reach the app.
- **Push on Android**: only Google's servers deliver one, to an app that registered with them, so it is `SIM_UNSUPPORTED`.
- **Permissions**: iOS ends an app whose permission changes, and Android one that loses a permission. An Android app can be given only what its manifest asks for. Android before 13 has no permission for notifications.
- **Clearing the location** leaves an iOS simulator without one. An Android emulator always says it is somewhere, so it goes back to where a new one starts (37.422, -122.084).
- **Text sizes** are 0.85, 1, 1.15, 1.3 and 2 times the usual on Android, and the nearest of iOS's own steps there. An app that ignores the phone's setting does not change.
- **A daemon that is a systemd service** (Linux) takes the emulators it started with it when the service stops: systemd ends everything the service started.
- Real phones, audio, pictures for the camera, and biometrics are not there.

## How it is tested

- Every rule above runs against fake engines (`crates/pu-engine/src/sim/tests.rs`), and the Android control port against a fake gRPC server.
- `crates/pu-cli/tests/sim_e2e.rs` drives real ones through `pu sim` and a pane, with a daemon on a socket and in a home of its own. **Android** runs in CI (`simulator.yml`) whenever simulator code changes. **iOS** builds its own small test app with Xcode's compiler, and is run by hand on a Mac: `cargo test -p pu-cli --test sim_e2e ios -- --ignored --nocapture`.
