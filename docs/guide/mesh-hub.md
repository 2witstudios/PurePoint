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

The new policy reaches the other computers through the current hub. A computer that holds an older policy gets it with `pu mesh policy push` or by file, as before.

## See it working

```sh
pu mesh status            # the hub, and whether this computer is linked
pu mesh hub presence      # who the hub reports online
pu status --mesh          # each computer, reached direct or through the hub
```

If the hub goes away, every computer keeps running its agents and keeps any direct connections. They link again on their own when the hub comes back.

## Limits

The hub bounds what it passes, so a busy or hostile client can't starve the others. The defaults can be changed in the hub's daemon config under `meshHubLimits`: `splices` (64 sessions in all), `memberSplices` (8 to one computer), `sourceSplices` (8 from one address), `pending` (32 waiting for their computer), `spliceMibPerSecond` (16) and `memberMibPerSecond` (32).

## Project mirror

The hub keeps a copy of each project it has a checkout of, made the first time a computer asks for it, so worktrees can start at exact commits without the project's origin. That includes commits nobody has pushed yet, and a mesh with no internet at all. A project the hub has no checkout of gets no mirror: register it on the hub first.

When you run `pu spawn --at <computer>` on a commit that no remote branch here contains, `pu` first puts that commit into the hub's mirror (it prints that it does). Your unpushed work is then on the hub, readable by every computer with `mirror_fetch` on the project, though never pushed to the origin. Pass `--no-publish` to keep it on this computer; the target then has to find the commit some other way, or the spawn is refused. The target computer fetches the commit from the project's remote, or from the hub when the remote doesn't have it or can't be reached.

The hub keeps its copy up to date from the origin of its own checkout, with its own git credentials, every 15 minutes and whenever it is asked for a commit it lacks. It never pushes anything to the origin. It keeps at most 64 mirrors, 64 GiB in all and 8 GiB each, refuses a push that doesn't fit, lets go of pushed commits once a branch contains them or after 30 days, and removes a mirror nobody has used for 30 days.

Computers need grants on the hub for the projects involved. `mirror_fetch` is part of the Control preset and `mirror_push` of Manage, or grant them alone:

```sh
pu mesh grant --from '*computers' --to <hub> --ops mirror_fetch,mirror_push --projects <project ID>
```

`mirror_fetch` lets a computer fetch commits from the mirror; `mirror_push` lets it put commits there. To turn the mirror off, set `hubMirror: false` in the hub's daemon config.
