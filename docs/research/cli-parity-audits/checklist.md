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
| EFF-D | Selection stays valid when the model changes (re-derive levels, clear or clamp invalid) | C X O | O: kit c2cd709 `given_opencode_model_switches_should_keep_the_effort_list_and_choice_to_the_new_model`, `given_an_effort_the_model_does_not_offer_should_warn_and_keep_the_current_one`; `opencode-sessions` 8–49 <br> C: driver: kit `cli/claude` b037d7a, `given_opus_4_6_should_offer_its_levels_without_extra_high`, `given_a_model_without_effort_should_offer_none_and_clear_the_selection` (`claude-effort` 69–87) |
| EFF-E | Effort control in the UI (macOS/iPad/iPhone + Windows), model-aware, applies to the next turn | C X O | |

## Keyboard

| ID | Item | Harness | Evidence |
|---|---|---|---|
| KEY-A | Shift+Tab in the composer matches each harness's verified native TUI behaviour (**LIVE**/docs evidence per harness) | C X O | O: kit 28d89c9 `given_opencode_should_step_through_its_agents_with_shift_tab_in_the_listed_order`, `given_another_acp_agent_should_leave_shift_tab_and_opencodes_own_meta_alone`; docs evidence in `opencode-acp-captures.md` §8 <br> C: driver: kit `cli/claude` b037d7a, `given_a_session_should_cycle_modes_as_claude_codes_own_tui_does` (2.1.335 cycle, `claude-captures.md` §2) |

## Shared visibility

| ID | Item | Harness | Evidence |
|---|---|---|---|
| VIS-A | Usage-limit % used, reset time and a warning before blocking | C X | C: driver: kit `cli/claude` b037d7a, `given_a_rate_limit_event_should_keep_each_window_it_names`, `given_the_startup_capture_should_show_its_window` |
| VIS-B | Both Codex limit windows (primary and secondary) | X | |
| VIS-C | Retry / overloaded status visible during a pause | C X O | O: kit e4ce537 `given_opencode_retrying_an_overloaded_provider_should_show_it_until_the_next_try`, `given_opencode_retries_then_a_reply_should_end_the_turn_with_no_activity_left`; `opencode-retry`, `opencode-retry-cancel` <br> C: driver: kit `cli/claude` b037d7a, `given_overloaded_retries_should_show_them_and_then_the_error` (`claude-errors`) |
| VIS-D | Compaction-in-progress status visible | C X O | O: kit 64ee16b `given_opencode_compacting_should_show_it_running_then_its_summary`, `given_a_compaction_that_fails_should_say_why`; `opencode-sessions` 20–31, `opencode-errors` 10–13 <br> C: driver: kit `cli/claude` b037d7a, `given_compaction_should_show_it_running_until_claude_says_it_is_done` |
| VIS-E | Error status visible (provider errors) | C X O | O: kit e4ce537 `given_a_provider_error_should_fail_the_turn_with_the_providers_own_message`, `given_a_provider_quota_error_should_fail_the_turn_as_a_usage_limit`, `given_a_provider_that_refuses_the_key_should_fail_the_turn_as_not_signed_in`; `opencode-errors`, `opencode-retry` 22 <br> C: driver: kit `cli/claude` b037d7a, `given_overloaded_retries_should_show_them_and_then_the_error` (synthetic error → error notice) |
| VIS-F | Session titles carried into the UI | C X O | O: kit 4f5205a `given_an_opencode_turn_that_ends_should_look_up_the_session_title`, `given_a_generated_title_should_show_it_and_stop_looking`, `given_a_reopened_opencode_session_should_show_the_title_it_already_has` (+4); `opencode-title`, `opencode-title-id` <br> C: driver: kit `cli/claude` b037d7a, `given_the_sessions_capture_should_show_claudes_titles_and_rename_it`, `given_a_first_turn_without_a_title_should_ask_claude_for_one_once` |
| VIS-G | Agent questions and answer delivery reliable; OpenCode questions fixed | C X O | O: kit 0d4b564 `given_an_opencode_question_should_ask_each_question_once_with_its_choices_and_an_answer_of_its_own`, `given_answers_to_an_opencode_question_should_send_them_and_show_the_reply_that_uses_them`, `given_typed_answers_…`, `given_a_skipped_…`; `opencode-question` <br> C: driver: kit `cli/claude` b037d7a, `given_an_mcp_form_question_should_ask_it_and_answer_as_recorded` (`claude-mcp` 43–69) |

## Sessions

| ID | Item | Harness | Evidence |
|---|---|---|---|
| SES-A | Session listing | C X O | O: `session/list` through `Driver::list_sessions` (`given_an_agent_that_lists_sessions_should_offer_the_list_sessions_action`); `opencode-sessions` 50–52, 69–71 <br> C: kit `claude::sessions` (`sessions::tests`); pu-engine route pending the kit bump |
| SES-B | Session forking | C X O | O: kit 35059c5 `given_a_fork_action_should_ask_the_host_for_a_chat_on_a_copy_of_this_session`, `given_a_fork_to_open_should_copy_the_session_and_load_the_copy_with_its_history`, `given_a_fork_from_a_message_should_refuse_it_because_acp_forks_whole_sessions`; `opencode-fork`. Whole sessions only (ACP has no cut point) <br> C: driver: kit `cli/claude` b037d7a, `given_a_fork_should_cut_where_the_person_asked`, `given_a_forked_launch_should_take_the_new_session_id_from_claude` (`claude-fork`, `claude-fork-at`) |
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
| OC-A | Provider errors shown | kit e4ce537 (see VIS-E); `opencode-errors` 14 |
| OC-B | Overload/retry status (`_meta["opencode/retry"]`) | kit e4ce537 (see VIS-C); `opencode-retry` 13–16 |
| OC-C | **LIVE**: post-edit LSP diagnostics shown | kit 8551b22 `given_lsp_diagnostics_after_an_opencode_edit_should_show_the_ones_for_that_file`, `given_no_lsp_diagnostics_after_an_opencode_edit_should_show_none` (1.19.6 shape). **LIVE not possible on 2.1.3**: no LSP client, even with explicit `lsp` config (`opencode-edit-no-lsp`, `opencode-lsp-configured-edit`/`-write`; captures §3) |
| OC-D | **LIVE**: subagents rendered as subagent cards (child-session updates) | kit 237c91f `given_an_opencode_subagent_with_child_updates_should_show_it_as_a_subagent_with_its_own_items`, `given_an_opencode_subagent_without_child_updates_should_still_keep_its_output_out_of_the_reply`, `given_a_subagent_inside_a_subagent_should_nest_it_under_the_inner_tool_call`; `opencode-subagent`, `opencode-subagent-no-opt-in` |
| OC-E | Session usage totals and reasoning tokens | kit 653a575 `given_several_opencode_turns_should_add_their_tokens_up_to_the_session_total`; reasoning tokens from `thoughtTokens` (`opencode-sessions` 19) |
| OC-F | `opencode serve` server-API connection, managed alongside ACP, on the same sessions | |
| OC-G | Undo/redo (via server API) | |
| OC-H | Share | |
| OC-I | Rename | |
| OC-J | Stats | |
| OC-K | MCP sign-in | |
| OC-L | Saved permissions (view/revoke) | |
