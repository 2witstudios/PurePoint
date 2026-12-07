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
| EFF-B | Claude driver: parse `initialize.models[].supportedEffortLevels`, current effort, `set_effort` via `apply_flag_settings {effortLevel}`, `set_effort` capability | C | |
| EFF-C | **LIVE**: an effort change applies on the next real Claude turn | C | |
| EFF-D | Selection stays valid when the model changes (re-derive levels, clear or clamp invalid) | C X O | O: kit c2cd709 `given_opencode_model_switches_should_keep_the_effort_list_and_choice_to_the_new_model`, `given_an_effort_the_model_does_not_offer_should_warn_and_keep_the_current_one`; `opencode-sessions` 8–49 |
| EFF-E | Effort control in the UI (macOS/iPad/iPhone + Windows), model-aware, applies to the next turn | C X O | |

## Keyboard

| ID | Item | Harness | Evidence |
|---|---|---|---|
| KEY-A | Shift+Tab in the composer matches each harness's verified native TUI behaviour (**LIVE**/docs evidence per harness) | C X O | O: kit 28d89c9 `given_opencode_should_step_through_its_agents_with_shift_tab_in_the_listed_order`, `given_another_acp_agent_should_leave_shift_tab_and_opencodes_own_meta_alone`; docs evidence in `opencode-acp-captures.md` §8 |

## Shared visibility

| ID | Item | Harness | Evidence |
|---|---|---|---|
| VIS-A | Usage-limit % used, reset time and a warning before blocking | C X | |
| VIS-B | Both Codex limit windows (primary and secondary) | X | |
| VIS-C | Retry / overloaded status visible during a pause | C X O | O: kit e4ce537 `given_opencode_retrying_an_overloaded_provider_should_show_it_until_the_next_try`, `given_opencode_retries_then_a_reply_should_end_the_turn_with_no_activity_left`; `opencode-retry`, `opencode-retry-cancel` |
| VIS-D | Compaction-in-progress status visible | C X O | O: kit 64ee16b `given_opencode_compacting_should_show_it_running_then_its_summary`, `given_a_compaction_that_fails_should_say_why`; `opencode-sessions` 20–31, `opencode-errors` 10–13 |
| VIS-E | Error status visible (provider errors) | C X O | O: kit e4ce537 `given_a_provider_error_should_fail_the_turn_with_the_providers_own_message`, `given_a_provider_quota_error_should_fail_the_turn_as_a_usage_limit`, `given_a_provider_that_refuses_the_key_should_fail_the_turn_as_not_signed_in`; `opencode-errors`, `opencode-retry` 22 |
| VIS-F | Session titles carried into the UI | C X O | O: kit 4f5205a `given_an_opencode_turn_that_ends_should_look_up_the_session_title`, `given_a_generated_title_should_show_it_and_stop_looking`, `given_a_reopened_opencode_session_should_show_the_title_it_already_has` (+4); `opencode-title`, `opencode-title-id` |
| VIS-G | Agent questions and answer delivery reliable; OpenCode questions fixed | C X O | O: kit 0d4b564 `given_an_opencode_question_should_ask_each_question_once_with_its_choices_and_an_answer_of_its_own`, `given_answers_to_an_opencode_question_should_send_them_and_show_the_reply_that_uses_them`, `given_typed_answers_…`, `given_a_skipped_…`; `opencode-question` |

## Sessions

| ID | Item | Harness | Evidence |
|---|---|---|---|
| SES-A | Session listing | C X O | O: `session/list` through `Driver::list_sessions` (`given_an_agent_that_lists_sessions_should_offer_the_list_sessions_action`); `opencode-sessions` 50–52, 69–71 |
| SES-B | Session forking | C X O | O: kit 35059c5 `given_a_fork_action_should_ask_the_host_for_a_chat_on_a_copy_of_this_session`, `given_a_fork_to_open_should_copy_the_session_and_load_the_copy_with_its_history`, `given_a_fork_from_a_message_should_refuse_it_because_acp_forks_whole_sessions`; `opencode-fork`. Whole sessions only (ACP has no cut point) |
| SES-C | Claude rewind with file restoration (`rewind_files`, checkpointing) | C | |
| SES-D | Codex conversation-history rewind (`thread/rollback`/revert), labelled as not restoring files | X | |
| SES-E | OpenCode undo/redo (server API `session.revert` / `unrevert`) | O | |
| SES-F | Each rewind action describes what it does and does not restore | C X O | |

## Claude

| ID | Item | Evidence |
|---|---|---|
| CL-A | List background shells and stop one (`stop_task`) | |
| CL-B | Context-window breakdown (`get_context_usage`) | |
| CL-C | Live subagent cards/progress (`task_progress`) | |
| CL-D | Hook output (`hook_started`/`hook_response`) | |
| CL-E | Permission denials | |
| CL-F | Output-style setting | |
| CL-G | Fast-mode setting | |
| CL-H | MCP reconnect | |
| CL-I | MCP sign-in (`mcp_authenticate`) | |
| CL-J | MCP server questions (elicitation answered, not refused) | |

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
