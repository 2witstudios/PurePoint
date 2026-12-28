# Commit checks

A commit check is a command that must pass before Git commits or pushes in a project. If it fails, Git stops and shows the output, so an agent sees what to fix. Commit checks belong to the project. To wake one chat when something happens, use a [trigger](triggers.md).

## Add checks

List them in the project's `.pu/config.yaml`:

```yaml
commitChecks:
  beforeCommit: ["cargo fmt --check"]
  beforePush: [{ run: "cargo clippy", timeout: 10m }]
```

Checks run in order and stop at the first failure. A check passes when it exits with 0. It may take 5 minutes unless it sets a `timeout` (`90s`, `10m`, `1h`). One that runs out of time counts as failed, everything it started is stopped, and you see its output so far. Anything a check leaves running when it ends is stopped too. Only the last 64 KB of its output is kept.

PurePoint reads the file in the project's own checkout, not a worktree's copy.

## Turn them on

Every check starts off on each machine, because a command that arrives with a project shouldn't run by itself. Turn on the ones you want in Settings, or:

```sh
pu gate list
pu gate on before-commit "cargo fmt --check"
pu gate off before-commit "cargo fmt --check"
```

One exception: a check PurePoint was already enforcing before an update stays on. See [From older versions](#from-older-versions).

The switch is for that exact command. If the command changes, it is off again until you turn it on. An agent with a [role](../roles.md) can't turn one on or off: it asks you to.

## Where they run

While at least one check is on, PurePoint keeps `pre-commit` and `pre-push` hooks in the repository's default hooks folder, and it removes them when the last one is turned off. They run the checks in the project's checkout and in the worktrees PurePoint made. Other worktrees of the repository are left alone.

- **You have your own hook there.** PurePoint doesn't replace it. To run the checks from it, add the line below (`pre-push` in that hook), with your project's path:

  ```sh
  pu gate pre-commit --project-root '/path/to/project' --git-hook || exit 1
  ```

- **`core.hooksPath` names another folder**, as Husky does. PurePoint leaves it alone, and `pu gate list` says so while a check is on. The same line works in those hooks.
- **`core.hooksPath` names the default folder.** That counts as the default. When you turn a check on, a relative path (`.git/hooks`) is rewritten in full, because Git can't find it from a linked worktree.

If PurePoint is no longer on the machine, a hook it left says so and lets Git continue.

To try the checks that are on without committing, run `pu gate pre-commit` or `pu gate pre-push`.

## A check that can't run

An unknown field, an empty command or a time PurePoint can't read makes a check invalid. `pu gate list` shows the reason. An invalid check can't be turned on. If one that is on becomes invalid, the commit or push is refused with the reason, until you fix it or turn it off.

## What a check can read

Checks run in the worktree, with your login environment.

- **Before a commit**, `GIT_INDEX_FILE` names a private copy of the index Git chose, including the temporary one for `git commit -a` or a commit limited to some paths. Git commands in the check use it. The commit is refused if the index changes while checks run.
- **Before a push**, `PU_GIT_PUSH_UPDATES_FILE` names a file with Git's ref updates: local ref, local object ID, remote ref, remote object ID. `PU_GIT_REMOTE_NAME` is the remote's name, when it has one.

`PU_GIT_HOOK` is `pre-commit` or `pre-push`.

## From older versions

`pre_commit` and `pre_push` files in `.pu/triggers/` become commit checks when the daemon starts, and the files are deleted. A check is turned on if this machine was already enforcing it: the project was open in PurePoint here, with PurePoint's own hook in the repository's default hooks folder. Everywhere else it starts off: in a new clone, for a file that comes back later through Git, or where that hook was never installed. If the checks ran from your own hook or a custom hooks folder, turn them on with `pu gate on`.

Retries are dropped. A file that can't become checks stays where it is: one that sends a message, expects an exit code other than 0, or has a mistake in it. So does any in `~/.pu/triggers/`, because commit checks belong to a project; the daemon's log says so when it starts. Those files are listed with the trigger presets as invalid, with the reason.
