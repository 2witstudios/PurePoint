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
| EFF-E | Effort control in the UI (macOS/iPad/iPhone + Windows), model-aware, applies to the next turn | C X O | Apple UI: Effort chip and Options in `AgentChatComposerBox` (macOS/iPad/iPhone): `AgentChatComposerParityTests.testGivenSetEffortAndLevelsShouldShowTheEffortChip`, `testGivenAModelChangeShouldAnnounceWhatHappenedToTheEffort`, `testOptionsRowsFollowTheSettingKinds` |

## Keyboard

| ID | Item | Harness | Evidence |
|---|---|---|---|
| KEY-A | Shift+Tab in the composer matches each harness's verified native TUI behaviour (**LIVE**/docs evidence per harness) | C X O | O: kit 28d89c9 `given_opencode_should_step_through_its_agents_with_shift_tab_in_the_listed_order`, `given_another_acp_agent_should_leave_shift_tab_and_opencodes_own_meta_alone`; docs evidence in `opencode-acp-captures.md` §8 <br> C: driver: kit `cli/claude` b037d7a, `given_a_session_should_cycle_modes_as_claude_codes_own_tui_does` (2.1.335 cycle, `claude-captures.md` §2) <br> Apple UI: `AgentChatComposerParityTests.testShiftTabStepsThroughTheAgentsOrderAndWraps`, `testCodexRefusesAModeChangeWhileItsTurnRuns`, `AgentChatTests` Shift+Tab key routing (hardware keyboard only on iPhone, `UIKeyCommand`) |

## Shared visibility

| ID | Item | Harness | Evidence |
|---|---|---|---|
| VIS-A | Usage-limit % used, reset time and a warning before blocking | C X | C: driver: kit `cli/claude` b037d7a, `given_a_rate_limit_event_should_keep_each_window_it_names`, `given_the_startup_capture_should_show_its_window` <br> Apple UI: `AgentChatHeaderParityTests.testLimitChipAppearsOnceAnyWindowWarns`, `testResetAndDurationFormats` |
| VIS-B | Both Codex limit windows (primary and secondary) | X | Apple UI: `AgentChatHeaderParityTests.testCodexWarnsAtEightyPercentOfEitherWindow` (both windows in Usage › Limits) |
| VIS-C | Retry / overloaded status visible during a pause | C X O | O: kit e4ce537 `given_opencode_retrying_an_overloaded_provider_should_show_it_until_the_next_try`, `given_opencode_retries_then_a_reply_should_end_the_turn_with_no_activity_left`; `opencode-retry`, `opencode-retry-cancel` <br> C: driver: kit `cli/claude` b037d7a, `given_overloaded_retries_should_show_them_and_then_the_error` (`claude-errors`) <br> Apple UI: `AgentChatHeaderParityTests.testGivenATransientActivityShouldShowItInThePill` |
| VIS-D | Compaction-in-progress status visible | C X O | O: kit 64ee16b `given_opencode_compacting_should_show_it_running_then_its_summary`, `given_a_compaction_that_fails_should_say_why`; `opencode-sessions` 20–31, `opencode-errors` 10–13 <br> C: driver: kit `cli/claude` b037d7a, `given_compaction_should_show_it_running_until_claude_says_it_is_done` <br> Apple UI: `AgentChatHeaderParityTests.testGivenATransientActivityShouldShowItInThePill` (Compacting) |
| VIS-E | Error status visible (provider errors) | C X O | O: kit e4ce537 `given_a_provider_error_should_fail_the_turn_with_the_providers_own_message`, `given_a_provider_quota_error_should_fail_the_turn_as_a_usage_limit`, `given_a_provider_that_refuses_the_key_should_fail_the_turn_as_not_signed_in`; `opencode-errors`, `opencode-retry` 22 <br> C: driver: kit `cli/claude` b037d7a, `given_overloaded_retries_should_show_them_and_then_the_error` (synthetic error → error notice) |
| VIS-F | Session titles carried into the UI | C X O | O: kit 4f5205a `given_an_opencode_turn_that_ends_should_look_up_the_session_title`, `given_a_generated_title_should_show_it_and_stop_looking`, `given_a_reopened_opencode_session_should_show_the_title_it_already_has` (+4); `opencode-title`, `opencode-title-id`. Rename and the title re-read through the `opencode serve` sidecar: ab4e31be `given_rename_should_patch_the_title_and_show_it`, `given_a_finished_turn_should_read_title_usage_and_mcp_into_session_info_and_offer_undo`; **LIVE** through the daemon (OpenCode's own title, then the rename) <br> C: driver: kit `cli/claude` b037d7a, `given_the_sessions_capture_should_show_claudes_titles_and_rename_it`, `given_a_first_turn_without_a_title_should_ask_claude_for_one_once` |
| VIS-G | Agent questions and answer delivery reliable; OpenCode questions fixed | C X O | O: kit 0d4b564 `given_an_opencode_question_should_ask_each_question_once_with_its_choices_and_an_answer_of_its_own`, `given_answers_to_an_opencode_question_should_send_them_and_show_the_reply_that_uses_them`, `given_typed_answers_…`, `given_a_skipped_…`; `opencode-question` <br> C: driver: kit `cli/claude` b037d7a, `given_an_mcp_form_question_should_ask_it_and_answer_as_recorded` (`claude-mcp` 43–69) |

## Sessions

| ID | Item | Harness | Evidence |
|---|---|---|---|
| SES-A | Session listing | C X O | O: `session/list` through `Driver::list_sessions` (`given_an_agent_that_lists_sessions_should_offer_the_list_sessions_action`); `opencode-sessions` 50–52, 69–71 <br> C: kit `claude::sessions` (`sessions::tests`); pu-engine route pending the kit bump <br> Apple UI: `AgentChatHeaderParityTests.testSessionRowsKeepTheAgentsOrderWithThisChatCurrent`, `testMoreMenuItemsFollowCapabilitiesAndAccess` |
| SES-B | Session forking | C X O | O: kit 35059c5 `given_a_fork_action_should_ask_the_host_for_a_chat_on_a_copy_of_this_session`, `given_a_fork_to_open_should_copy_the_session_and_load_the_copy_with_its_history`, `given_a_fork_from_a_message_should_refuse_it_because_acp_forks_whole_sessions`; `opencode-fork`. Whole sessions only (ACP has no cut point) <br> C: driver: kit `cli/claude` b037d7a, `given_a_fork_should_cut_where_the_person_asked`, `given_a_forked_launch_should_take_the_new_session_id_from_claude` (`claude-fork`, `claude-fork-at`) |
| SES-C | Claude rewind with file restoration (`rewind_files`, checkpointing) | C | driver: kit `cli/claude` b037d7a, `given_the_rewind_capture_should_restore_files_then_rewind_the_conversation`, `given_checkpoints_off_should_report_claudes_reason`, `given_both_should_restore_files_and_then_rewind_the_conversation` (`claude-rewind`, `claude-rewind-settings`); cut items stay on screen until the kit's remove-items event lands <br> Apple UI: `AgentChatRewindTests.testRewindingTheConversationPutsTheMessageBackInTheComposer`, `testRestoringFilesAndConversationPutsTheMessageBackInTheComposer`, `testGivenARunningTurnShouldDisableRewindForEveryAgent` |
| SES-D | Codex conversation-history rewind (`thread/rollback`/revert), labelled as not restoring files | X | |
| SES-E | OpenCode undo/redo (server API `session.revert` / `unrevert`) | O | See OC-G: ab4e31be, 4c607b44, 74752361; `opencode-server/revert-undo-redo`. **LIVE** through the daemon. <br> Apple UI: `AgentChatRewindTests.testGivenAnUndoTheAgentCanRedoShouldCountTheTopLevelMessagesItRemoves`, `testGivenTheAgentRemovesTheUndoneItemsShouldDropThemAndKeepRedo`, `testRedoLastsUntilTheNextTurnStarts` |
| SES-F | Each rewind action describes what it does and does not restore | C X O | C: driver: kit `cli/claude` b037d7a, `given_rewind_options_should_say_exactly_what_each_restores` <br> Apple UI: `AgentChatRewindTests.testGivenARewindableMessageShouldListOnlyItsOptionsInTheAgentsOrder` (each option with its description) |

## Claude

| ID | Item | Evidence |
|---|---|---|
| CL-A | List background shells and stop one (`stop_task`) | driver: kit `cli/claude` b037d7a, `given_a_background_shell_should_list_it_stop_it_and_drop_it` <br> Apple UI: `AgentChatHeaderParityTests.testShellsChipCountsRunningShellsOnly` |
| CL-B | Context-window breakdown (`get_context_usage`) | driver: kit `cli/claude` b037d7a, `given_a_context_breakdown_request_should_answer_with_claudes_categories` <br> Apple UI: `AgentChatHeaderParityTests.testContextBreakdownScalesToTheWindowAndCountsFreeSpace` |
| CL-C | Live subagent cards/progress (`task_progress`) | driver: kit `cli/claude` b037d7a, `tests::given_the_tools_capture_should_show_hunks_a_nested_subagent_and_the_agents_own_times` <br> Apple UI: `AgentChatTranscriptItemTests.testSubagentProgressTicksThenFreezesAtItsOwnDuration` |
| CL-D | Hook output (`hook_started`/`hook_response`) | driver: kit `cli/claude` b037d7a, `given_tool_hooks_should_show_what_they_said_and_not_silent_ones`, `given_a_failing_hook_should_show_it_failed_even_when_silent` <br> Apple UI: `AgentChatTranscriptItemTests.testHookLinesFoldTheirOutputAndWarnWhenTheyBlock`, `testRoundTwoItemsGetTheirOwnLinesBetweenActivity` |
| CL-E | Permission denials | driver: kit `cli/claude` b037d7a, `given_denied_tool_calls_should_show_each_once`, `given_a_denial_only_the_result_lists_should_show_it_then` <br> Apple UI: `AgentChatTranscriptItemTests.testDenialLinesNameTheToolTargetAndRule` |
| CL-F | Output-style setting | driver: kit `cli/claude` b037d7a, `given_output_styles_should_offer_them_and_show_the_one_applied` |
| CL-G | Fast-mode setting | driver: kit `cli/claude` b037d7a, `given_a_model_with_fast_mode_should_offer_the_toggle_and_say_why_it_is_unavailable` |
| CL-H | MCP reconnect | driver: kit `cli/claude` b037d7a, `given_mcp_actions_should_report_claudes_answers_and_refresh_the_servers` <br> Apple UI: `AgentChatHeaderParityTests.testUsagePopoverAddsReasoningLimitsAndMcpRowsWithActions` |
| CL-I | MCP sign-in (`mcp_authenticate`) | driver: kit `cli/claude` b037d7a, `given_mcp_actions_should_report_claudes_answers_and_refresh_the_servers` (`authUrl`) <br> Apple UI: `AgentChatHeaderParityTests.testUsagePopoverAddsReasoningLimitsAndMcpRowsWithActions` (Sign in opens the auth URL) |
| CL-J | MCP server questions (elicitation answered, not refused) | driver: kit `cli/claude` b037d7a, `given_an_mcp_form_question_should_ask_it_and_answer_as_recorded`, `given_an_mcp_page_to_open_should_offer_done_decline_and_cancel` |

## Codex

| ID | Item | Evidence |
|---|---|---|
| CX-A | Request and display reasoning summaries | Apple UI: `AgentChatTranscriptItemTests.testReasoningSummaryOpensToItsParagraphs` |
| CX-B | Whole-turn diff (`turn/diff/updated`) | Apple UI: `AgentChatTranscriptItemTests.testTurnDiffLineCountsFilesAndLines`, `testRoundTwoItemsGetTheirOwnLinesBetweenActivity` |
| CX-C | Plan mode selectable at any time, with an explicit approve-plan → execute step | |
| CX-D | `/review` against a base branch or a commit | |
| CX-E | Sandbox control | |
| CX-F | Fast service-tier control | |
| CX-G | Web-search results rendered | Apple UI: `AgentChatTranscriptItemTests.testWebResultsAreTitledLinksWithTheirDomain` |
| CX-H | Generated images rendered | Apple UI: `AgentChatTranscriptItemTests.testGeneratedImageIsNamedByItsRevisedPrompt` (bytes through `conversation_attachment_read` index 0) |
| CX-I | **LIVE**: full slash-command inventory verified; supported equivalents exposed | |

## OpenCode

| ID | Item | Evidence |
|---|---|---|
| OC-A | Provider errors shown | kit e4ce537 (see VIS-E); `opencode-errors` 14 |
| OC-B | Overload/retry status (`_meta["opencode/retry"]`) | kit e4ce537 (see VIS-C); `opencode-retry` 13–16 |
| OC-C | **LIVE**: post-edit LSP diagnostics shown | kit 8551b22 `given_lsp_diagnostics_after_an_opencode_edit_should_show_the_ones_for_that_file`, `given_no_lsp_diagnostics_after_an_opencode_edit_should_show_none` (1.19.6 shape). **LIVE not possible on 2.1.3**: no LSP client, even with explicit `lsp` config (`opencode-edit-no-lsp`, `opencode-lsp-configured-edit`/`-write`; captures §3) <br> Apple UI: `AgentChatTranscriptItemTests.testDiagnosticsBadgeCountsErrorsOnlyAndListsEverything` |
| OC-D | **LIVE**: subagents rendered as subagent cards (child-session updates) | kit 237c91f `given_an_opencode_subagent_with_child_updates_should_show_it_as_a_subagent_with_its_own_items`, `given_an_opencode_subagent_without_child_updates_should_still_keep_its_output_out_of_the_reply`, `given_a_subagent_inside_a_subagent_should_nest_it_under_the_inner_tool_call`; `opencode-subagent`, `opencode-subagent-no-opt-in` <br> Apple UI: `AgentChatTranscriptItemTests.testSubagentProgressTicksThenFreezesAtItsOwnDuration` (subagent line with its steps) |
| OC-E | Session usage totals and reasoning tokens | kit 653a575 `given_several_opencode_turns_should_add_their_tokens_up_to_the_session_total`; reasoning tokens from `thoughtTokens` (`opencode-sessions` 19) <br> Apple UI: `AgentChatHeaderParityTests.testUsagePopoverAddsReasoningLimitsAndMcpRowsWithActions` (Reasoning row) |
| OC-F | `opencode serve` server-API connection, managed alongside ACP, on the same sessions | Daemon side. Layer 9e943e7e, manager cc8ea85b, route ab4e31be, health in `agent_health`/`pu doctor` 0a6802de. Tests: `given_chats_in_one_worktree_should_share_one_sidecar_and_stop_it_after_the_last`, `given_a_dead_sidecar_should_restart_it_on_the_next_use`, `given_a_booting_location_should_retry_503_until_it_answers`, `given_a_symlinked_worktree_should_run_in_and_report_the_canonical_path`, `given_a_finished_turn_should_read_title_usage_and_mcp_into_session_info_and_offer_undo`, `given_a_followed_chat_should_report_its_sidecar_in_agent_health`. Fixtures: `opencode-server/same-session-symlinked-cwd`, `busy-turn`, `openapi.json`. **LIVE** through a private daemon on 2.1.3, which also found that `opencode acp` runs its own `serve` child (conversation.md, verification). UI not built. |
| OC-G | Undo/redo (via server API) | ab4e31be, with the transcript update (ItemsRemoved, re-emit on redo) in 4c607b44 and the driver-ID mapping in 74752361. Tests: `given_undo_then_redo_should_stage_the_prompt_with_files_then_clear_it`, `given_a_running_turn_should_refuse_undo_and_redo_without_calling_the_server`, `given_an_undo_should_still_show_the_undone_transcript_after_a_daemon_restart`, `given_two_undos_then_redos_should_restore_one_exchange_at_a_time`, `given_a_driver_message_id_should_find_the_user_message_that_started_it`. Fixture: `opencode-server/revert-undo-redo`. **LIVE** through the daemon: `b.txt` went two→one→two and the transcript followed (conversation.md, verification). UI not built. <br> Apple UI: `AgentChatRewindTests.testGivenTheAgentRemovesTheUndoneItemsShouldDropThemAndKeepRedo`, `testRedoLastsUntilTheNextTurnStarts` |
| OC-H | Share | **Unavailable**: OpenCode 2.1.3 removed session sharing (keymap "Deprecated: session sharing was removed"; no share op among the 146 in `opencode-server/openapi.json`; no CLI share command). `share` stays false (e9072446; `opencode-server-captures.md`). No control is shown. |
| OC-I | Rename | ab4e31be. Test: `given_rename_should_patch_the_title_and_show_it`. Fixture: `opencode-server/same-session-symlinked-cwd` (rename seen by ACP `session/list`). **LIVE** through the daemon. See VIS-F. <br> Apple UI: Rename… panel (`AgentChatRenamePanel`); `testMoreMenuItemsFollowCapabilitiesAndAccess` |
| OC-J | Stats | ab4e31be, scoped to the session's project, `tools=detail`. Test: `given_stats_should_read_totals_and_tool_reliability`. Fixture: `opencode-server/revert-undo-redo` (stats). **LIVE** through the daemon. UI not built. <br> Apple UI: `AgentChatHeaderParityTests.testStatsSummaryShowsOnlyWhatTheAgentReported` |
| OC-K | MCP sign-in | ab4e31be (`mcp_authenticate`, attempt followed in the background; `mcp_reconnect`). Tests: `given_an_oauth_start_should_read_the_url_mode_and_attempt`, `given_oauth_statuses_should_map_each`, `given_the_live_mcp_sign_in_should_go_from_needs_auth_to_connected_through_the_daemon`. **LIVE** 46abd809: local OAuth MCP server (`opencode-server/mcp-oauth-server.py`) went `needs_auth`→`connected` through the re-read, with both notices (`opencode-server/mcp-oauth-sign-in`). UI not built. <br> Apple UI: `AgentChatHeaderParityTests.testOpenCodeMcpRowsOfferSignInAndReconnect` |
| OC-L | Saved permissions (view/revoke) | ab4e31be, scoped by project. Tests: `given_saved_permissions_should_list_them_for_the_project_and_revoke_one`, `given_saved_permissions_should_read_action_and_pattern`. Fixture: `opencode-server/saved-permissions-and-mcp`. **LIVE** list through the daemon (no rules saved there). UI not built. <br> Apple UI: Saved permissions panel with Revoke (`AgentChatSavedPermissionsPanel`); `testMoreMenuItemsFollowCapabilitiesAndAccess` |
