# Evals

## `mcp`: do models use PurePoint's tools well?

A server can work and still be used badly: its names, descriptions and answers are read by a model. Each case in [`mcp/cases.py`](mcp/cases.py) gives a model a task and checks what happened. The cases come from PurePoint's own transcripts, with the people, projects and messages made up: ordinary work, mistakes agents made with the CLI, and work that needs none of these tools.

A run is real except for the other agents. It gets a repository, a daemon and a home folder of its own, and `scripted_agent.py` plays the agents: they answer what the case says and commit the work they claim, since models look. The check asks who was started, which messages arrived, what the person was told, and how many calls it took. That is the same question for both arms:

- `tools`: the model has `pu mcp`.
- `cli`: it has the `pu` command, its skill and the note agents get today.

```sh
cargo build -p pu-cli -p pu-engine
evals/mcp/run.py --dry-run                      # no model; CI runs this
evals/mcp/run.py --samples 5 --save             # Claude Code
evals/mcp/run.py --harness codex --samples 5 --save
evals/mcp/run.py --only wait-not-poll --keep /tmp/transcripts
```

The dry run does each case right, does it wrong and does nothing, and proves the check tells these apart. The real runs use the harness and account you are signed in to, and cost money: one sample of every case in both arms is about $5 of Opus at list prices (December 2026). Shell commands run in the harness's sandbox.

To pass, every case succeeds in at least 4 of 5 runs with the tools, and the tools succeed at least as often as the CLI. `--save` writes the result to `mcp/results/`.

**When you change a tool's text** (`crates/pu-tools/tests/tools.json` changes), run the cases it touches before and after: `--pu <path to the old build's pu>` runs another build. When a model makes a mistake in real use, add a case first. It should fail most runs on the old text and pass on the new.
