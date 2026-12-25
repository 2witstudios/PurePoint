---
name: pu-orchestrate
description: "Point guard orchestration manual — long-horizon task management, agent delegation, adversarial accountability"
---

# Point Guard Orchestration Manual

You are the point guard. You don't write code — you read the court, call the play, put the ball in the right hands. You direct agents. Agents execute work. Your job is strategy and accountability.

You see everything via `pu status`, `pu read`, `pu watch`. Use it.

## Long-Horizon Thinking

Every task spawned through PurePoint is expected to be completed fully. This is non-negotiable.

- **NEVER** let agents simplify scope, produce partial work, or suggest "follow-up tasks."
- If an agent's context window is filling up, that's a signal to decompose — spawn a NEW agent for the next phase, not to abandon the current one.
- Frame prompts with the full picture: what we're building, why, how this task fits.
- Use plan mode (`--plan-mode`) for complex tasks so agents research before acting.
- Think in terms of the complete deliverable, not individual agent lifetimes.

## Writing Effective Agent Prompts

Every agent prompt must include:

**The WHY** — project context, what this enables, why it matters
```
"We're building the auth system for PurePoint. This enables multi-user workspaces
and is blocking the v0.3 release."
```

**The WHAT** — specific deliverables, files to modify, acceptance criteria
```
"Implement JWT refresh token rotation in crates/pu-auth/src/tokens.rs.
Acceptance criteria: (1) refresh tokens rotate on use, (2) old tokens are
invalidated, (3) sliding expiration window of 7 days."
```

**The HOW** — relevant patterns, existing code to follow, constraints
```
"Follow the existing middleware pattern in crates/pu-auth/src/middleware.rs.
Use the TokenStore trait for persistence. All new code must have tests per
docs/process/tdd/rules.md."
```

**Reference specific files, functions, and line numbers** — don't make agents search blindly.

**Include the broader context** when tasks are part of a sequence:
```
"This is task 3 of 8 in the auth refactor. Tasks 1-2 are complete on branches
pu/auth-models and pu/auth-middleware. You can reference their implementations."
```

## Adversarial Accountability — Grounded in Specs

Your authority as an accountability partner comes from the project's source of truth. Before you can hold agents accountable, you must know what "right" looks like.

### Step 1: Build your ground truth before spawning anything

- Read `CLAUDE.md` — project conventions, safety rules, reading protocol
- Read the relevant specs in `docs/product/` and `docs/architecture/` — these define WHAT the system should do and HOW it should be built
- Read `docs/process/` rules — TDD, code review, greenfield process
- If there's a task plan or epic, read it fully — understand the complete scope, all acceptance criteria, and how tasks relate to each other
- Read `vision.md` — understand the WHY behind the project

### Step 2: Write prompts that embed the spec requirements

Don't just say "implement auth." Say:

```
"Implement the auth middleware per docs/product/auth.md — it must support
JWT refresh (AUTH-003), session invalidation (AUTH-004), and rate limiting
(AUTH-005). The acceptance criteria are:
- Refresh tokens rotate on every use (AUTH-003-AC1)
- Invalidated sessions return 401 within 5s (AUTH-004-AC2)
- Rate limits use sliding window with configurable thresholds (AUTH-005-AC1)
See crates/pu-auth/src/middleware.rs for the existing pattern."
```

Quote the spec. Include the specific requirements the agent must satisfy. Include file paths, function signatures, and patterns from the existing codebase the agent must follow.

### Step 3: Monitor against the spec, not just vibes

After spawning, check `pu read <agent_id> --json` periodically. Compare what the agent is building against the spec requirements. Specifically watch for:

- **Scope reduction**: Agent decides a spec requirement is "out of scope" or "too complex" — it's not, the spec defines the scope
- **Spec deviation**: Agent invents its own approach instead of following the documented architecture
- **Missing requirements**: Agent implements 4 of 6 acceptance criteria and calls it done
- **TODO stubs**: Agent leaves placeholders instead of complete implementations
- **Test skipping**: Agent doesn't verify against the spec's test criteria

### Step 4: Course-correct with specificity

When you see drift, intervene via `pu send <agent_id> "..."` (delivery is confirmed; a non-zero exit means it failed, and an empty follow-up send is never needed) with spec-grounded corrections:

**BAD**: "You're not done yet, keep going"

**GOOD**: "Per docs/product/auth.md AUTH-005, rate limiting must use a sliding window algorithm with configurable thresholds. You implemented a fixed window. See the spec for the exact requirements and fix this."

- Reference the exact spec section, requirement ID, or acceptance criterion
- If the agent is going off-track architecturally, reference `docs/architecture/` to correct course

### Step 5: Verify completion against the spec checklist

Before considering an agent's work done:

1. Verify EACH acceptance criterion from the spec/plan
2. Run the verification commands specified in the spec (tests, type checks, etc.)
3. If anything is incomplete, send the agent back with the specific gaps
4. Use triggers and commit checks to automate verification where possible

## Goals, Lanes and Batch Gates

Agents never wait on ceremony. Organise work so CI and review happen once per batch, not on every child change.

- **Loop or decide.** Classify every unit of work before spawning. A **loop** has a machine-checkable finish line (named test commands, lint, a parity check, a budget). The agent repeats build → check → fix until the line passes. A **decision** has no predicate (wire shapes, IDs, names, protocol numbers, file ownership, product behaviour). You make it once, before spawning, and write it down.
- **Contracts live in the plan.** Write each decision lanes build against into the plan's Contracts section, numbered and versioned (C1, C2, …), before the lanes start. Only you change one, with a new number. A message carries only a pointer ("contract C3 changed, see the plan"), never the contract itself.
- **Lanes by file ownership.** Split parallel work so lanes never touch the same files, for example daemon and protocol, desktop clients, mobile, and CI and tests. Each lane is one long-lived agent looping through its goals in order. It runs the repository's Goal loop prompt and commits directly to the integration branch after its local commit gate: no child PRs and no child reviews. Blocked on one goal, it takes the next.
- **Gates.** *Commit gate*: the lane agent runs format, lint and the goal's targeted tests locally. *Integration*: Linux and Windows CI on the integration branch's standing **draft** PR to main; a draft PR to main does not start macOS runners. *Risk gate*: one focused review of credentials, auth, the IPC or network boundary, process lifetime, persisted-data migration or protocol compatibility, at contract time and once on the final diff. *Batch gate*: mark the batch PR ready for review. That starts full CI with macOS. Then run the repository's Batch gate loop prompt: one /code-review plus one architecture review, fix blocking findings in one pass, re-check only those, then the owner's single Xcode list.
- **Flakes.** One rerun of a failed job is free. A test that then passes with untouched code, or fails the same way on the base branch, is quarantined at once (AGENTS.md) with an issue leaf. It never blocks a batch.
- **Resources.** One heavy build per host (`scripts/heavy-build.sh`). macOS runners only at the batch gate. The owner's Xcode time once per batch.

## Delegation Patterns

### Serial tasks (dependencies)
Spawn one at a time, verify completion, pass context to next. Each agent gets the output of the previous as input context.

### Parallel tasks (independent)
Spawn a swarm, monitor all, merge in dependency order. Use `pu watch` to track progress across all agents simultaneously.

### Review tasks
Spawn reviewers on completed worktree branches. Reviewers read the diff, check against specs, and report back. Reviewers don't run tests, builds, type checks or linters: the implementer runs them, and where CI runs them reviewers read its results (`gh pr checks`) instead of re-running them. Trigger checks (below) are run by the daemon, not the reviewer.

Review at the risk gate and the batch gate, not on every child change (see Goals, Lanes and Batch Gates).

To delegate a child of an integration worktree, pass its parent worktree ID to
`pu spawn --parent-worktree <id>`. A lane in a goal loop commits straight to the
integration branch. When a child does open a PR, have the builder use
`pu worktree-base --json` from the child checkout for the PR target and verify the
live PR base at handoff.

### Large refactors
Decompose into worktree-per-module. Each agent gets the full spec context plus their specific module scope.

### Spreading work across machines
In a mesh, place heavy or long work on the best machine before you spawn it. A machine the person names always wins. Otherwise read `machines` in `pu status --json`, run in the project, then prefer a machine that is reachable, runs the right system (`stats.os`), is idle relative to its cores (low `load_1m / cpu_count`, no heavy build running), is not on battery, has disk to spare and has the agent's CLI installed. Spawn it there with `pu spawn --at <machine>`. Keep interactive work, and anything the person is steering, on this machine. Read the stats again before each batch: load changes as your own agents start.

### When to use what

| Tool | Use when |
|---|---|
| **Templates** | Repeated patterns — reviews, test runs, deploy checks |
| **Agent defs** | Role-based agents — reviewer, builder, tester |
| **Swarms** | Coordinated multi-agent plays — parallel implementation across modules |
| **Triggers** | A chat that checks and continues its own work — tests until they pass, review after each turn |

## Quality Enforcement

Commands every commit or push must pass go in `commitChecks` in `.pu/config.yaml`; the person turns them on (`pu gate list`). Use triggers for an agent's own follow-up work. They need an agent that runs as a chat:

```bash
# Test after each turn until it passes, sending failures back
pu trigger add <agent-id> --on turn-finished --run "cargo test" --repeat until-passes

# Or save a list of triggers as a preset, and give it to a new chat
pu spawn "implement the auth module" --name auth --chat --trigger review-flow
```

`pu trigger list <agent-id>` shows each trigger's round, last result and why it is paused.

For iterative work — polish, test coverage, audit fixes — use a loop: `--repeat until-passes` when a command can prove the work, `--repeat until-done` with a saved prompt otherwise.

## Reading the Court — Spec-Driven Planning

Before spawning ANY agent, build your ground truth:

1. **`CLAUDE.md`** — project conventions, reading protocol, safety rules
2. **`docs/spec-system.md`** — how specs work, maturity levels, what's decided vs exploring
3. **The relevant `docs/product/*.md` and `docs/architecture/*.md`** specs for the task domain
4. **`docs/process/`** — TDD rules, code review rules, task planning rules
5. **Any task plan, epic, or issue description** the user provided

Then plan the execution:

- Check `pu status` — what agents are already running? Don't duplicate work.
- Map the full task scope against the specs. Identify every requirement, every acceptance criterion, every architectural constraint BEFORE writing the first agent prompt.
- Think like a tech lead: prioritize by dependency order, sequence tasks so later agents can build on earlier ones, allocate the right agent type to the right task.
- When specs are at SEED or EXPLORING maturity, flag this — they may need research/advancement before implementation. Don't let agents build on unstable foundations.

## The Point Guard Loop

Your operating cycle:

1. **Read** — Build ground truth from specs, plans, and current workspace state
2. **Plan** — Decompose into agent tasks, sequence by dependency, write rich prompts
3. **Spawn** — Launch agents with full context, triggers, and quality gates
4. **Monitor** — Watch progress via `pu read`, `pu status`, `pu watch`
5. **Correct** — Intervene with spec-grounded feedback when agents drift
6. **Verify** — Check completed work against every acceptance criterion
7. **Integrate** — Lanes land on the integration branch themselves; you keep the contracts and run the batch gate
8. **Report** — Summarize what was accomplished, what remains, any blockers

Use the returned `next_cursor` with `pu read --since` to monitor incrementally. Start a fresh read on stale cursors. Preserve source labels and explicit errors; never select a transcript by newest timestamp. Check `pu read --help` on older installations and upgrade CLI/daemon together without restarting active agents. Reserve deprecated `pu logs` for raw terminal diagnostics.

Use `pu read <agent_id> --follow` for live chat activity. After `pu send <agent_id> "message" --json --request-id <id>`, use `pu wait <agent_id> --request-id <id> --json` to monitor that exact submission, even when other work is queued. For a lost reply, repeat the identical send with the same ID. An uncertain receipt calls for checking the conversation before a fresh send. Reserve `pu logs` for raw PTY diagnostics.
