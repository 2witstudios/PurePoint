# Codex capture scripts

These scripts recorded the byo-agent-kit `tests/fixtures/conversation/live/codex-*` fixtures listed in [../codex-captures.md](../codex-captures.md).

- `cap.py` is a scripted `codex app-server` client that records every frame.
- `mock.py` is a scripted Responses-API provider (SSE, rate-limit headers, HTTP errors, `/alpha/search`). It also writes an isolated `CODEX_HOME` config.
- `scrub.py` turns raw captures into fixtures.
- `mcp_elicit.py` is a stdio MCP server that elicits a form.

Each `m*.py` / `c*.py` / `r*.py` script writes `/tmp/cxcap/raw/<name>.ndjson` and runs in a throwaway repo under `/tmp/cxwork`. `c2_limit.py` and `r1_image.py` use the real signed-in account, read-only for `r1_image.py`. To re-record against real models once the account has quota, drop the `home(...)`/`CODEX_HOME` override in a script.
