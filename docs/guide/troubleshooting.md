# Troubleshooting

Common issues and their solutions.

## `pu` command not found

The `pu` binary lives at `~/.pu/bin/pu`. Add it to your PATH:

```sh
export PATH="$HOME/.pu/bin:$PATH"
```

Add this line to `~/.zshrc` or `~/.bashrc` and reload your shell.

If the binary is missing, open the PurePoint macOS app. It installs the CLI on launch.

## Daemon won't start

Check the daemon log:

```sh
cat ~/.pu/daemon.log
```

Don't post a copy from v0.21 anywhere if the web address of one of your tools had a key in it: the key can be in the log. The first start of a newer version empties the log once. If it can't, the log says so in a line with `the daemon's log isn't as it should be`, and what was in it is still there. Look through any log before you share it.

Common causes:
- **Already running**: `pu-engine already running for ~/.pu/daemon.sock; exiting` in the log is normal. Only one daemon may own the socket (it holds an exclusive lock on `~/.pu/daemon.sock.lock`), and extra launches exit. A stale socket or PID file from a crashed daemon needs no cleanup: the kernel releases the lock when a daemon dies, and the next daemon replaces both files.
- **More than one daemon**: `pgrep -fl pu-engine` should list a single `pu-engine` (agent shells are its children). Older builds without the lock could leave several, each with agents the others cannot reach; quit the app, `pkill pu-engine`, and relaunch.
- **Port/socket permissions**: Ensure `~/.pu/` is writable

## Agent stuck in "waiting"

An agent shows `waiting` when:
- A shell prompt is detected (`$ `, `% `, `# `, `> `)
- The agent has been idle for more than 30 seconds
- The agent is suspended

Check if it's suspended:

```sh
pu status --json | grep -A 5 "ag-{id}"
```

If `suspended` is `true`, resume it:

```sh
pu play ag-{id}
```

If the agent is genuinely idle, send it more work:

```sh
pu send ag-{id} "continue working on the task"
```

`pu send` confirms delivery for Claude agents and exits non-zero if the text did not arrive intact, so do not follow it with an empty `pu send` to nudge the agent.

## Agent shows "broken" or "failed"

`pu status` shows an agent whose process ended as `done` when it exited 0, `failed (exit N)` with another code, and `broken` when it ended with no exit code (it was lost when a daemon stopped). In `--json` all three are `"status": "broken"`, with `exit_code` beside it. Check the exit code and output:

```sh
pu logs ag-{id} --tail 5000
pu status --agent ag-{id} --json
```

Common causes:
- Agent CLI tool not installed or not in PATH
- API key not set (check your `.env` files)
- Agent hit a fatal error

## Worktree conflicts

If `pu spawn` fails with a branch conflict, the branch `pu/{name}` already exists. Either:
- Use a different name: `pu spawn "task" --name different-name`
- Clean the conflicting worktree: `pu clean --worktree wt-{id}`
- Delete the stale branch: `git branch -D pu/{name}`

## macOS app doesn't see agents

The macOS app watches `.pu/manifest.json` for changes. If agents exist but don't appear:
1. Check that the daemon is running: `pu health`
2. Ensure you're looking at the right project
3. Try spawning a new agent from the command palette (`Cmd+N`)

## A commit or push is refused by a commit check

The message names the command and shows its output.

- **It timed out.** Give the check its own `timeout` in `.pu/config.yaml`, or move it from `beforeCommit` to `beforePush`.
- **It can't run.** Fix what the message says in `.pu/config.yaml`.
- **You don't want it on this machine.** Turn it off with the `pu gate off` command, or in Settings.

If a check that is on never runs, `pu gate list` says whether the Git hooks are installed. See [Commit checks](workflows/commit-checks.md).

## Terminal rendering issues

PurePoint uses PTY-based terminal emulation. If output looks wrong:
- Ensure your terminal size is set correctly (the app auto-sizes)
- Some TUI applications may not render correctly in all pane sizes
- Try resizing the pane or detaching/reattaching

## Remote machine keeps disconnecting

Run `pu status`. It shows each machine, whether it answers, and whether the session is direct or through the hub. The usual causes are sleep, a changed address and a firewall; [Reliable machine connections](reliable-machine-connections.md) covers each one.

## Getting help

- File issues at [github.com/2witstudios/purepoint/issues](https://github.com/2witstudios/purepoint/issues)
- Check daemon logs: `~/.pu/daemon.log`
- Use `--json` flag for detailed machine-readable output
- Use `pu health --json` to verify daemon state
