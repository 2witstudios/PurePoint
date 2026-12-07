# Codex capture scripts

These scripts recorded the byo-agent-kit `tests/fixtures/conversation/live/codex-*` fixtures listed in [../codex-captures.md](../codex-captures.md).

- `cap.py` is a scripted `codex app-server` client that records every frame.
- `mock.py` is a scripted Responses-API provider (SSE, rate-limit headers, HTTP errors, `/alpha/search`). It also writes an isolated `CODEX_HOME` config.
- `scrub.py` turns raw captures into fixtures.
- `mcp_elicit.py` is a stdio MCP server that elicits a form.

Each `m*.py` / `c*.py` / `r*.py` script writes `/tmp/cxcap/raw/<name>.ndjson` and runs in a throwaway repo under `/tmp/cxwork`. `c2_limit.py` and `r1_image.py` use the real signed-in account, read-only for `r1_image.py`. To re-record against real models once the account has quota, drop the `home(...)`/`CODEX_HOME` override in a script.

## Cleanup and updates

- `mock.home()` writes `check_for_update_on_startup = false` and registers an exit hook. The hook
  stops every process running from that `CODEX_HOME`, warns about leftover `cxhome-*` app-server
  daemons from other runs, and exits 99 if `codex --version` changed during the run.
- The TUI script (`m13_tui_shift_tab.py`) runs Codex's platform binary (`mock.codex_binary()`), not
  the npm wrapper. The TUI starts a detached `codex app-server daemon pid-update-loop`. Left behind
  by an earlier run, those daemons self-updated the global npm `codex` and broke it twice on
  2026-12-07.
- The scripts import `cap.py` and `mock.py` from this folder. `scrub.py` and `m6_tools.py` also read
  a tiny PNG from `/tmp/cxtools/red.b64`.
