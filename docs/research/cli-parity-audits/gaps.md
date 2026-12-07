# CLI parity: completeness audit gaps

I audited `checklist.md` row by row on `pu/driver-gaps` 26e5d644, with the kit pinned at `cli-parity` 7ff31c2.
Each row was checked against the requirements in `checklist.md`'s header and `README.md`, and against the three audits.

A row is done only when it is complete end to end:
driver → conversation model → daemon IPC → Apple shared chat (**A**) → Windows chat (**W**).
It also needs tests, and a committed live capture wherever the row or its audit asks for **LIVE**.

For every row, the audit checked three things:
- Driver evidence for each harness the row names: **C** Claude, **X** Codex, **O** OpenCode.
- **A** and **W** evidence wherever the row has a user-facing part.
- LIVE evidence where the row or its audit demands it.

Every cited test was opened. Kit tests were read at 7ff31c2.

**What checked out.**
- Every cited kit commit is an ancestor of 7ff31c2, and every cited kit test exists there.
- Every cited Swift and TSX test exists.
- Every cited PurePoint commit except 417c1239 (EFF-A) is in HEAD.

So the gaps are about coverage, about tests that assert less than the row claims, and about stale or wrong notes. They are not about missing names.

**Kinds of gap.**

| Kind | Meaning |
|---|---|
| missing-evidence | No test covers this harness or surface |
| bad-citation | The citation or the row text is wrong or stale |
| weak-test | The cited test exists but does not assert the claim |
| live-missing | The row needs a live capture and there is none |
| live-weak | A live capture exists but does not show the claim: a mock provider without a label, a hand-made shape, or a run that did not go through the daemon |

**Cross-cutting.**
- The header requires LIVE captures to be committed under `crates/pu-core/tests/fixtures/conversation/live/`.
  - These kit captures are not there: `codex-slash`, `codex-sessions`, `opencode-fork`, `codex-status` and `codex-review`.
  - The Claude parity captures and the OpenCode 2.1.3 captures were never driven through the daemon and app (`docs/product/conversation.md:498–499`).
  - Only the Codex set was (`live-verify.md`).
- Several evidence cells repeat the same driver test up to seven times. This hides a missing Apple citation in CL-F and CL-G.

## Gaps

| ID | Surface | Gap | Kind |
|---|---|---|---|
| EFF-A | all / IPC | The cited 417c1239 is not in HEAD; it is only on `backup/*`. The commit that landed is ce494a94. | bad-citation |
| EFF-A | daemon | The only test is a serde round trip (`protocol/tests.rs:2999`). `ChatSession::set_effort` (`chat.rs:1553`) is untested: the capability-off refusal, the refusal of a level the agent doesn't offer, and the hand-off to the driver. | weak-test |
| EFF-B | C | The cited tests don't assert the `set_effort` capability. Only the uncited `given_claude_should_offer_the_parity_actions_it_was_proven_to_take` does. | bad-citation |
| EFF-C | C LIVE | The cited range `claude-effort` 13–37 stops at the max-effort send. The reply that shows the effect (a thinking block) is at 38–58. | live-weak |
| EFF-C | C LIVE | The two turns don't ask the same question: line 36 adds "Double-check your reasoning step by step". The per-request `output_config.effort` proof is in an uncommitted transcript (`claude-captures.md` §1). | live-weak |
| EFF-C | C LIVE | No test asserts that the max turn behaved differently; the effort test only checks the `get_settings` read-backs. The run was driver-level, not through the daemon. | live-weak |
| EFF-E | A | No Swift test checks that choosing an effort sends `conversation_set_effort`. The `DaemonProtocol.swift:623` encoding is untested. | missing-evidence |
| EFF-E | A | `testOptionsRowsFollowTheSettingKinds` covers the Options rows (style, fast, sandbox), not effort. | bad-citation |
| EFF-E, VIS-* | A | The cited classes `AgentChatComposerParityTests`, `AgentChatHeaderParityTests` and `AgentChatMcpQuestionTests` live in `AgentChatControlsTests.swift`/`AgentChatTranscriptTests.swift`. No file has those names. | bad-citation |
| KEY-A | X | The test cited for "refused while a turn runs" is `…offer_plan_and_cycle…`. The test that covers it is `given_a_running_turn_should_refuse_to_enter_or_leave_plan`, which is uncited. | bad-citation |
| KEY-A | C X O LIVE | Shift+Tab was never captured live for any harness: C comes from the binary, X from the TUI source, O from the docs and binary. The row allows docs evidence, but nothing was observed. | live-weak |
| KEY-A | A (iPhone) | The hardware-keyboard-only `UIKeyCommand` path is untested. The cited test only maps keys to actions. | missing-evidence |
| VIS-A | W | The reset time isn't checked by the cited tests. The uncited `agentChatControls.test.ts:247` does check it. | missing-evidence |
| VIS-A, VIS-C, VIS-D, VIS-E | C X O LIVE | The captures are not labelled as mock-provider runs: `codex-status` (mock model), `claude-errors` (scripted Messages API), and `opencode-retry`/`opencode-errors` (fake provider). | live-weak |
| VIS-B | W | No Windows test shows a warning on the Codex secondary (weekly) window, or both windows listed under Usage › Limits. The Apple test does. | weak-test |
| VIS-C | W | Only the `retrying` pill is tested in the chat. The `overloaded` pill, which C and O emit, is tested only in the uncited `agentChatSession.test.ts:158`. | missing-evidence |
| VIS-D | W | No Windows evidence is cited. The compacting pill test exists uncited at `agentChatSession.test.ts:169–190`. | missing-evidence |
| VIS-E | X | No Codex evidence. Uncited candidate: `given_codex_updates_should_report_names_notices_search_plans_and_model_capabilities` (`FailureKind::UsageLimit`). | missing-evidence |
| VIS-E | A | No Apple evidence. `AgentChatBannerTests` (`AgentChatTranscriptTests.swift:644–666`) covers the auth and usage-limit banners, uncited. Nothing on Apple shows a generic provider error text. | missing-evidence |
| VIS-E / OC-A | W (O) | The cited retry-on-error test uses a Claude-shaped notice item. OpenCode reports its error through `turn.error` and `turn.failure`, which is covered by the uncited `turnFailureText` tests (`AgentChatView.test.tsx:914+`, `agentChatSession.test.ts:336+`). | weak-test |
| VIS-F | X | No Codex evidence. Uncited candidate: `given_a_rename_should_set_codexs_thread_name_and_show_it_as_the_title`. | missing-evidence |
| VIS-F | A | No Apple evidence. `testTitleAndSubtitle` exists, uncited. | missing-evidence |
| VIS-F | W | The cited rename test only checks that the action is sent, not that the agent's title shows in the header. `AgentChatView.test.tsx:257` checks that, uncited. | weak-test |
| VIS-F | O LIVE | The row claims "LIVE through the daemon" but there is no capture or documented run. `conversation.md:498` says the OpenCode 2.1.3 captures weren't run through the daemon. The route tests use a stub server. | live-missing |
| VIS-G | X | No kit test covers Codex agent questions (`item/tool/requestUserInput`, `codex.rs:3139/3706`). MCP elicitation is covered by the uncited `given_recorded_mcp_elicitations_should_offer_approvals_and_forms_and_deliver_the_answers`. | missing-evidence |
| VIS-G | O | `given_an_opencode_question_should_ask_each_question_once_…` reads `requests.last()` and never asserts that only one request exists. "Once" (no duplicate card) is unproven. | weak-test |
| VIS-G | W | The row cites "`agentChatItems.test.ts` `MCP questions` (6)", but that block has 5 tests. | bad-citation |
| SES-A | X | No Codex evidence cited. Uncited: `given_a_reverted_thread_listed_twice_should_list_it_once_with_its_latest_state`. | missing-evidence |
| SES-A | O | The cited test only checks that `list_sessions` turns true. The test that sends `session/list` and maps titles and times (`given_a_session_list_should_report_each_sessions_title_and_last_update`) is uncited. | weak-test |
| SES-A | C daemon | The note "route pending the kit bump" is stale. The route exists (`read_source.rs:125`, `chat.rs:364`) with an uncited test `given_claude_sessions_on_disk_should_list_them_newest_first_with_claudes_titles`. "`sessions::tests`" names a module, not a test. | bad-citation |
| SES-B | A | No Apple evidence. Only the menu title is tested; nothing performs a fork or opens the new tab. | missing-evidence |
| SES-B | C X → A W | **Forking from a message is unreachable end to end.** The drivers cut at `at_item_id`, but both UIs only send `fork(atItemId: nil)` / `{type:'fork'}` (`AgentChatSessionViews.swift:150, 281`; `AgentChatMore.tsx:135, 383`). | missing-evidence |
| SES-C | C | The note "cut items stay on screen until the kit's remove-items event lands" is stale: 7ff31c2 asserts `ItemsRemoved`. `claude-rewind-off` is used but not cited. | bad-citation |
| SES-D | A | The cited Apple test uses Claude options with `agentName: "Claude"`. The quoted "Rewind chat" string appears nowhere. No Apple test covers the Codex rewind or its "files are not restored" label. | bad-citation |
| SES-D | W | The only Windows citation uses Claude options and only checks that options are disabled during a turn. The Codex conversation-only rewind and its label are untested. | weak-test |
| SES-E / OC-G | O LIVE | The "LIVE through the daemon" claim is prose only. `opencode-server/revert-undo-redo.ndjson` is a direct script against `opencode serve`. It shows undo and redo on the files, but not through the daemon. | live-weak |
| SES-F | O | No OpenCode evidence cited for a C X O row. `opencode_server_tests.rs:677` `given_the_undo_option_should_say_exactly_what_opencode_restores` exists. It only asserts "files" and "redo", not the "Changes made outside OpenCode are not touched" sentence. | missing-evidence |
| CL-A | A | `testShellsChipCountsRunningShellsOnly` doesn't check that Stop sends `stop_task`. Windows does check this. | weak-test |
| CL-D | C LIVE | A failing or blocking hook (exit 2) is proven only by a hand-written frame. `claude-hooks` has no non-zero `hook_response`. | live-weak |
| CL-F | A | No Apple citation, hidden by the driver test repeated seven times. `testOptionsRowsFollowTheSettingKinds` covers the `output_style` row (uncited) but doesn't assert that a change is sent. | missing-evidence |
| CL-F | C | The output-style test asserts only the choices offered and the current style. Setting a style is exercised only implicitly by the replay. | weak-test |
| CL-G | A | Same as CL-F: no Apple citation. The uncited `testOptionsRowsFollowTheSettingKinds` covers the `fast_mode` row. | missing-evidence |
| CL-I | A | The note says "Sign in opens the auth URL", but the test only asserts `.mcpAuthenticate`. The `.authUrl` → open path (`AgentChatSessionViews.swift:721`) is untested. | weak-test |
| CL-J | C LIVE | The page-to-open (url-mode) elicitation is hand-written. `claude-mcp` has only form-mode elicitations. | live-weak |
| CX-A | X LIVE | Every summary capture is mock-provider. No real model's summary text has been seen (`codex-captures.md` §1 says this is unverified). | live-weak |
| CX-B | A | Only the summary line is tested. Nothing tests that the row opens to one diff per file. | weak-test |
| CX-C | X | Leaving Plan while a turn runs is untested: `given_a_running_turn_should_refuse_to_enter_or_leave_plan` only asserts that `set_mode("plan")` errors. | weak-test |
| CX-C | X | The cited `codex-plan:35`/`:43` are the restart and the second Plan turn. "Implement the plan." with `collaborationMode default` is at 57–58. | bad-citation |
| CX-C | A | No Swift test covers `.implementPlan`. The cited tests check only plan-card state, labels and order. | weak-test |
| CX-C | W | The test named "given a running turn or no implement_plan…" never sets `running: true`. | weak-test |
| CX-C | A W | The UI side of "Plan selectable at any time" (the picker offering Plan, the cycle) is uncited. The Apple test `testCodexRefusesAModeChangeWhileItsTurnRuns` exists. | missing-evidence |
| CX-D | X | Only `baseBranch` and `commit` are captured. The `uncommittedChanges` and `custom` shapes are hand-written. The review-end test `given_a_recorded_review_should_end_its_turn_and_leave_nothing_running` is uncited. | weak-test |
| CX-D | A | No Apple test checks that Start review sends `review` with the target, that typing `/review` opens the picker (Windows has this), that `reviewSource` is set, or the iPhone sheet. | missing-evidence |
| CX-E | A | No Apple citation. `testOptionsRowsFollowTheSettingKinds` renders the Codex `sandbox` row, uncited. | missing-evidence |
| CX-E | W | The cited Options test uses the default driver with choice `full`, not Codex's `danger-full-access`. | weak-test |
| CX-F | X | Stale row text: "default / catalog tiers / flex" and "`/fast`, `/flex`". 7ff31c2 asserts `["default","priority"]` and no flex. | bad-citation |
| CX-F | A W | No UI test for the Codex `service_tier` choice (Standard/Fast); only Claude's `fast_mode` is tested. No Apple citation at all. | missing-evidence |
| CX-F | X LIVE | Real-backend acceptance of `priority` is unverified; the captures are mock-only (`codex-captures.md` defers this to a re-check after the quota reset). | live-weak |
| CX-G | X LIVE | Results come only from the scripted `web.run` `/alpha/search` reply. Hosted search returns `results: null`. CX-G was not driven through the daemon. | live-weak |
| CX-H | X | The row labels `codex-image` "(mock model)", but it is a real `thread/items/list` history read. No streamed `imageGeneration` `item/completed` was captured, and live-verify didn't drive images. | bad-citation |
| CX-H | A | The Apple test doesn't assert the bytes read through `conversation_attachment_read`. Only the Windows test does. | weak-test |
| CX-I | X | Stale text: "26 handled, 61 ignored" (the code has 31/56) and "`/fast`, `/flex` run" (there is no `/flex`). | bad-citation |
| CX-I | X | Only 5 of the 19 `NATIVE_EQUIVALENTS` refusals are tested. The `/goal`, `/compact` and `/review` dispatch tests are uncited. | weak-test |
| CX-I | X LIVE | `codex-slash.ndjson` is in the kit only, not in PurePoint's live fixture folder. | live-missing |
| CX-I | X LIVE | The 66-command inventory comes from source and `strings`. Live (mock), only `/fast`, `/compact` and `/plan` were sent as raw text, plus `/fast` and `/rename` via the daemon. The model-side bodies are not in the fixture. | live-weak |
| CX-I | A | No Apple evidence. Apple has no counterpart to Windows' dimming of Codex-refused commands during a turn. | missing-evidence |
| CX-I | A W | No UI test shows a refused native command (for example `/permissions`) displaying the equivalent the driver names. | missing-evidence |
| OC-A | O | The quota-error test uses a hand-made `provider.free-limit` error, and no live capture has one. It is minor, since the row isn't marked LIVE. | live-weak |
| OC-B | W | The cited retry pill test uses `retrying`, but OpenCode emits `Overloaded`. That is covered by the uncited `agentChatSession.test.ts:158–165`. | weak-test |
| OC-B | O | `opencode-retry-cancel` only feeds the generic replay tests. No test asserts that the retry activity clears on cancel. | weak-test |
| OC-C | O LIVE | **The diagnostics shape is still unverified on any version.** Both kit tests graft a hand-made map onto a 1.19.6 frame that recorded `{}`. The 1.19.6 run with `"lsp": true` also gave `{}`. The audit (`opencode.md` item 6) asked for this shape to be verified. | live-missing |
| OC-C | O | No test asserts on the 2.1.3 captures (`opencode-edit-no-lsp`, `-lsp-configured-edit/-write`) that they carry no diagnostics. The "none" test uses the 1.19.6 shape. | weak-test |
| OC-D | O LIVE | Nested subagents (subagent in subagent) come from a synthetic test only. `opencode-subagent` has depth-1 children only. | live-weak |
| OC-D | A | The cited test checks only the progress line and duration. `testSubagentChildrenOnlyAppearInItsCard` and `testNestedSubagentKeepsItsOwnActivityAndReply` are uncited. | weak-test |
| OC-D | W | The cited test checks only the progress text. "given items done under a subagent should show them only in its card" (`agentChatTranscript.test.ts`) and `AgentChatView.test.tsx:473` are uncited. | weak-test |
| OC-F/G/I/J/L | O LIVE | "LIVE through the daemon" rests on prose (`conversation.md:497`). The fixtures are direct protocol captures. Only `mcp-oauth-sign-in.ndjson` records daemon IPC. | live-weak |
| OC-F/G/I/J/L | engine | The `opencode_route_tests.rs` tests run against a hand-made stub server (`SESSION`, `MESSAGES`, `SAVED`), not the live fixtures. Only the pu-core parse tests read the captures. | weak-test |
| OC-G, I, J, K, L | row text | Each row still says "UI not built." while listing Apple and Windows evidence. | bad-citation |
| OC-I | A | Only the menu item is tested. Nothing covers `AgentChatRenamePanel` sending `rename`. | weak-test |
| OC-J | O LIVE | The route requests `stats?tools=detail` (`opencode_server.rs:145`), but the only live frame is `tools=summary`. The `detail` shape is hand-made. | live-weak |
| OC-J | engine | No route test runs `ConversationAction::Stats`, because the stub has no stats endpoint. | missing-evidence |
| OC-J | A | Only the summary model is tested. Nothing opens the Stats action or panel. | weak-test |
| OC-K | engine | `McpReconnect` (`opencode_route.rs:757`) has no route test, only the request builder. The capture's reconnect step (`saved-permissions-and-mcp.ndjson:92`) is unasserted. | missing-evidence |
| OC-K | O | `given_the_live_mcp_sign_in_should_go_from_needs_auth_to_connected_through_the_daemon` only parses the recorded capture. It doesn't run today's route. | weak-test |
| OC-K | W | The test clicks Reconnect but never clicks Sign in or asserts `mcp_authenticate` and the URL handling. | weak-test |
| OC-L | A | Only the menu item is tested. Nothing covers `AgentChatSavedPermissionsPanel` listing rules or sending `revoke_permission`. | weak-test |

## Rows with no gaps

EFF-D, CL-B, CL-C, CL-E, CL-H, OC-E and OC-H.
- **OC-H:** the "Unavailable" reason holds. None of the 146 operations in `openapi.json` is a share op.
- **OC-D:** apart from the gaps above, the `child_update` frames are real 2.1.3 output, and the driver tests are fed them directly.

## Counts

| Kind | Gaps |
|---|---|
| missing-evidence | 24 |
| weak-test | 29 |
| bad-citation | 14 |
| live-weak | 16 |
| live-missing | 3 |
| **Total** | **86** |

The most serious gaps:
1. SES-B: forking from a message is unreachable in both UIs.
2. OC-C: the diagnostics shape has never been seen live.
3. VIS-G: the Codex agent-question path has no test.
4. VIS-F/SES-E/OC-F–L: the OpenCode server rows claim daemon LIVE runs that were never captured.
5. EFF-C: the effort-effect proof is uncommitted and uses a different prompt.
6. CX-I: the slash inventory was never live-verified, and Apple has no Codex command handling.
