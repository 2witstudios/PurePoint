# Triggers

Triggers are event-driven automations. When an event fires, a sequence of actions executes in order.

## Events

| Event | When it fires |
|---|---|
| `agent_idle` | The live root session reports current, authoritative idle state with no pending approval or question. In chat, the root turn must have completed. |

## Actions

Each trigger has an ordered **sequence** of actions. Each action can:

- **Inject** text into a structured conversation's FIFO
- Run a **gate** command (must pass before proceeding)
- Combine both (gate runs first, inject follows on success)

## Creating triggers

```sh
# Simple: inject commands when agent goes idle
pu trigger create post-task \
  --on agent_idle \
  --inject "/simplify" \
  --inject "/review" \
  --inject "/commit-push-pr"
```

## Trigger def format

For complex triggers, write YAML directly to `.pu/triggers/` or `~/.pu/triggers/`:

```yaml
name: gated-flow
description: Review code, gate on tests, then commit
on: agent_idle
sequence:
  - inject: "/simplify"
  - inject: "/review"
    gate:
      run: "cargo test"
      expect_exit: 0
    max_retries: 3
  - inject: "/commit-push-pr"
variables:
  BRANCH: main
```

## Sequence execution

Idle triggers run each action in order. A gate runs in the agent's worktree and must return its configured `expect_exit` code (default: 0). PurePoint rechecks the agent's state before advancing or queuing the injection. If the agent is working or waiting for approval, the completed gate result waits for the same session to become eligible again.

The injection keeps its original queue identity. The trigger advances when the exact receiving turn completes, including when the input was explicitly steered into another turn. A withdrawn, failed, interrupted or uncertain receipt stops the step. If a failed gate has retries left, PurePoint queues a failure message and retries after its receiving turn completes.

After a daemon restart, held messages remain in FIFO with their original identities. PurePoint reconciles their receipts, stops a step whose delivery cannot be confirmed, and does not repeat an interrupted gate. Terminal adapters with authoritative idle evidence support gate-only steps. An injection requires receipt or exact receiving-turn evidence. Adapters that lack it report `unsupported`. Terminal silence, output volume and process exit have no effect on idle eligibility.

## Gate timeouts

- Per-command: 60 seconds
- Total evaluation: 5 minutes

## Trigger state lifecycle

| State | Description |
|---|---|
| `active` | Sequence in progress |
| `gating` | Evaluating a gate command |
| `completed` | All actions executed successfully |
| `failed` | Stopped due to a gate or delivery failure, or because recovery could not confirm the step |
| `unsupported` | The runtime cannot establish idle or the requested injection has no attributable receiving turn. JSON status reports this as `failed` with `trigger_unsupported: true`. |

## Managing triggers

```sh
pu trigger list
pu trigger show post-task
pu trigger delete post-task --scope local
pu trigger assign <agent-id> <trigger-name>  # bind trigger to existing agent
```

## Commands before a commit or push

Those are [commit checks](commit-checks.md), set for the project and not for one agent.

## Variable substitution

Triggers support `{{VAR}}` placeholders in gate commands:

```yaml
variables:
  SCHEME: "MyApp"
sequence:
  - gate:
      run: "xcodebuild test -scheme {{SCHEME}} -quiet"
```

## Disabling triggers per agent

Spawn an agent with `--no-trigger` to skip auto-triggers:

```sh
pu spawn "quick fix" --no-trigger --name hotfix
```
