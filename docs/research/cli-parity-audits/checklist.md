# CLI parity: completion checklist

Every row ships in the one `pu/opencode-features` PR. A row is done only when it works end to end:
driver → conversation model → daemon IPC → macOS/iPad/iPhone shared chat (`apps/shared/AgentChat`)
→ Windows chat (`apps/purepoint-windows/ui`), with tests and, where marked **LIVE**, a live capture
committed under `crates/pu-core/tests/fixtures/conversation/live/`.

The Evidence column gets the commit, the test names and the fixture or capture file.

Harnesses: **C** = Claude Code (stream-json driver `claude.rs`), **X** = Codex (app-server driver
`codex.rs`), **O** = OpenCode (ACP driver `acp.rs` plus the new `opencode serve` server-API connection).

## Effort

| ID | Item | Harness | Evidence |
|---|---|---|---|
| EFF-A | `conversation_set_effort` IPC (Tony Archibald's work) committed | all | 417c1239 |
| EFF-B | Claude driver: parse `initialize.models[].supportedEffortLevels`, current effort, `set_effort` via `apply_flag_settings {effortLevel}`, `set_effort` capability | C | driver: kit `cli/claude` b037d7a, `parity_tests::given_the_effort_capture_should_offer_the_models_levels_and_show_what_claude_applied`, `given_the_default_effort_should_send_null_and_keep_default_selected` |
| EFF-C | **LIVE**: an effort change applies on the next real Claude turn | C | **LIVE** `claude-effort.ndjson` 13–37 (low then max on the same question, applied on the next turn) |
| EFF-D | Selection stays valid when the model changes (re-derive levels, clear or clamp invalid) | C X O | C: driver: kit `cli/claude` b037d7a, `given_opus_4_6_should_offer_its_levels_without_extra_high`, `given_a_model_without_effort_should_offer_none_and_clear_the_selection` (`claude-effort` 69–87) |
| EFF-E | Effort control in the UI (macOS/iPad/iPhone + Windows), model-aware, applies to the next turn | C X O | |

## Keyboard

| ID | Item | Harness | Evidence |
|---|---|---|---|
| KEY-A | Shift+Tab in the composer matches each harness's verified native TUI behaviour (**LIVE**/docs evidence per harness) | C X O | C: driver: kit `cli/claude` b037d7a, `given_a_session_should_cycle_modes_as_claude_codes_own_tui_does` (2.1.335 cycle, `claude-captures.md` §2) |

## Shared visibility

| ID | Item | Harness | Evidence |
|---|---|---|---|
| VIS-A | Usage-limit % used, reset time and a warning before blocking | C X | C: driver: kit `cli/claude` b037d7a, `given_a_rate_limit_event_should_keep_each_window_it_names`, `given_the_startup_capture_should_show_its_window` |
| VIS-B | Both Codex limit windows (primary and secondary) | X | |
| VIS-C | Retry / overloaded status visible during a pause | C X O | C: driver: kit `cli/claude` b037d7a, `given_overloaded_retries_should_show_them_and_then_the_error` (`claude-errors`) |
| VIS-D | Compaction-in-progress status visible | C X O | C: driver: kit `cli/claude` b037d7a, `given_compaction_should_show_it_running_until_claude_says_it_is_done` |
| VIS-E | Error status visible (provider errors) | C X O | C: driver: kit `cli/claude` b037d7a, `given_overloaded_retries_should_show_them_and_then_the_error` (synthetic error → error notice) |
| VIS-F | Session titles carried into the UI | C X O | C: driver: kit `cli/claude` b037d7a, `given_the_sessions_capture_should_show_claudes_titles_and_rename_it`, `given_a_first_turn_without_a_title_should_ask_claude_for_one_once` |
| VIS-G | Agent questions and answer delivery reliable; OpenCode questions fixed | C X O | C: driver: kit `cli/claude` b037d7a, `given_an_mcp_form_question_should_ask_it_and_answer_as_recorded` (`claude-mcp` 43–69) |

## Sessions

| ID | Item | Harness | Evidence |
|---|---|---|---|
| SES-A | Session listing | C X O | C: kit `claude::sessions` (`sessions::tests`); pu-engine route pending the kit bump |
| SES-B | Session forking | C X O | C: driver: kit `cli/claude` b037d7a, `given_a_fork_should_cut_where_the_person_asked`, `given_a_forked_launch_should_take_the_new_session_id_from_claude` (`claude-fork`, `claude-fork-at`) |
| SES-C | Claude rewind with file restoration (`rewind_files`, checkpointing) | C | driver: kit `cli/claude` b037d7a, `given_the_rewind_capture_should_restore_files_then_rewind_the_conversation`, `given_checkpoints_off_should_report_claudes_reason`, `given_both_should_restore_files_and_then_rewind_the_conversation` (`claude-rewind`, `claude-rewind-settings`); cut items stay on screen until the kit's remove-items event lands |
| SES-D | Codex conversation-history rewind (`thread/rollback`/revert), labelled as not restoring files | X | |
| SES-E | OpenCode undo/redo (server API `session.revert` / `unrevert`) | O | |
| SES-F | Each rewind action describes what it does and does not restore | C X O | C: driver: kit `cli/claude` b037d7a, `given_rewind_options_should_say_exactly_what_each_restores` |

## Claude

| ID | Item | Evidence |
|---|---|---|
| CL-A | List background shells and stop one (`stop_task`) | driver: kit `cli/claude` b037d7a, `given_a_background_shell_should_list_it_stop_it_and_drop_it` |
| CL-B | Context-window breakdown (`get_context_usage`) | driver: kit `cli/claude` b037d7a, `given_a_context_breakdown_request_should_answer_with_claudes_categories` |
| CL-C | Live subagent cards/progress (`task_progress`) | driver: kit `cli/claude` b037d7a, `tests::given_the_tools_capture_should_show_hunks_a_nested_subagent_and_the_agents_own_times` |
| CL-D | Hook output (`hook_started`/`hook_response`) | driver: kit `cli/claude` b037d7a, `given_tool_hooks_should_show_what_they_said_and_not_silent_ones`, `given_a_failing_hook_should_show_it_failed_even_when_silent` |
| CL-E | Permission denials | driver: kit `cli/claude` b037d7a, `given_denied_tool_calls_should_show_each_once`, `given_a_denial_only_the_result_lists_should_show_it_then` |
| CL-F | Output-style setting | driver: kit `cli/claude` b037d7a, `given_output_styles_should_offer_them_and_show_the_one_applied` |
| CL-G | Fast-mode setting | driver: kit `cli/claude` b037d7a, `given_a_model_with_fast_mode_should_offer_the_toggle_and_say_why_it_is_unavailable` |
| CL-H | MCP reconnect | driver: kit `cli/claude` b037d7a, `given_mcp_actions_should_report_claudes_answers_and_refresh_the_servers` |
| CL-I | MCP sign-in (`mcp_authenticate`) | driver: kit `cli/claude` b037d7a, `given_mcp_actions_should_report_claudes_answers_and_refresh_the_servers` (`authUrl`) |
| CL-J | MCP server questions (elicitation answered, not refused) | driver: kit `cli/claude` b037d7a, `given_an_mcp_form_question_should_ask_it_and_answer_as_recorded`, `given_an_mcp_page_to_open_should_offer_done_decline_and_cancel` |

## Codex

| ID | Item | Evidence |
|---|---|---|
| CX-A | Request and display reasoning summaries | |
| CX-B | Whole-turn diff (`turn/diff/updated`) | |
| CX-C | Plan mode selectable at any time, with an explicit approve-plan → execute step | |
| CX-D | `/review` against a base branch or a commit | |
| CX-E | Sandbox control | |
| CX-F | Fast service-tier control | |
| CX-G | Web-search results rendered | |
| CX-H | Generated images rendered | |
| CX-I | **LIVE**: full slash-command inventory verified; supported equivalents exposed | |

## OpenCode

| ID | Item | Evidence |
|---|---|---|
| OC-A | Provider errors shown | |
| OC-B | Overload/retry status (`_meta["opencode/retry"]`) | |
| OC-C | **LIVE**: post-edit LSP diagnostics shown | |
| OC-D | **LIVE**: subagents rendered as subagent cards (child-session updates) | |
| OC-E | Session usage totals and reasoning tokens | |
| OC-F | `opencode serve` server-API connection, managed alongside ACP, on the same sessions | |
| OC-G | Undo/redo (via server API) | |
| OC-H | Share | |
| OC-I | Rename | |
| OC-J | Stats | |
| OC-K | MCP sign-in | |
| OC-L | Saved permissions (view/revoke) | |
