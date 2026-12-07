# Design brief: CLI parity in the shared agent chat

Scope: `docs/research/cli-parity-audits/checklist.md`. Surfaces: the shared Apple chat (`apps/shared/AgentChat`,
used on macOS, iPad and iPhone) and the Windows React port (`apps/purepoint-windows/ui/src/views/chat/`).
Extend the existing mockups in `docs/design/mockups/agent-chat/*.dc.html` and the spec `docs/product/chat-ui.md`
(tokens in `AgentChatTheme.swift` / `tokens.css`). Every control is capability-gated per harness:
Claude Code, Codex, OpenCode.

## Agreed with the user (round 1)

1. **Composer:** chips `[Mode ▾] [Model ▾] [Effort ▾] [⚙ ▾]`. Effort (REQ-CHATUI-061) lists the current
   model's levels and re-validates or hides when the model changes. **⚙ Options** is one popover with
   labelled rows for per-harness settings: Claude output style and fast mode; Codex sandbox
   (read-only / workspace-write / full access), speed (Standard / Fast) and reasoning summary
   (auto / concise / detailed / none).
2. **Shift+Tab:** with the composer focused and no `/` or `@` menu open, step to the next mode in
   the harness's native order, even with text typed. The mode chip briefly highlights, and VoiceOver
   and screen readers announce "Mode: Plan". Native orders, verified:
   - Claude: Default → Accept edits → Plan → (Bypass, only if launched with it) → (Auto, only if available).
   - Codex: Default ↔ Plan. It is refused while a turn runs, so show a disabled state or a brief shake.
   - OpenCode: its primary agents in order (Build → Plan → custom).
   Reverse focus out of the composer uses Ctrl+Shift+Tab (Apple) or Esc then Shift+Tab (Windows).
3. **Header ⋯ menu:** Sessions… (popover: title and age, Open, Fork), Fork this chat, Rename…,
   Review… (Codex), Stats and Saved permissions (OpenCode). Open and Fork create a new chat tab in the
   same worktree. OpenCode share is removed in OpenCode 2.1.3 and is not shown.
   **Rewind:** a ↺ button on hover or focus of a user message opens the harness's options, each
   with a one-line description:
   - Claude: "Restore files" (conversation kept) and "Rewind conversation" (files kept).
   - Codex: "Rewind chat" (files not changed).
   - OpenCode: "Undo to here" (messages + tracked file changes; can redo), plus an "Undid N messages ·
     Redo" row afterwards. Undo is disabled while a turn runs.
4. **Status:** the pill shows "Retrying 2/5 · 0:08" or "Overloaded · retry in 8s" (amber), and
   "Compacting · 0:21" (accent). Provider errors are red notice rows in the transcript. An amber
   "Limit 86%" chip sits beside Usage once any window reaches warning. The Usage popover adds:
   - Limits: one bar per window (5-hour and Weekly; both Codex windows), with % and reset time.
   - Claude context breakdown (stacked bar + categories).
   - Reasoning tokens and session totals.
   - MCP rows with Reconnect / Sign in.
   A "N shells" header chip opens a popover of background shells, each with Stop.

## Still to design (round 2)

- Transcript items:
  - Subagent cards with live progress (tokens, tool uses, last tool).
  - Hook output rows.
  - Permission-denied rows.
  - Post-edit diagnostics on edit rows.
  - A per-turn "Changes in this turn · N files +a −b" row (Codex).
  - Reasoning-summary text in Thought rows.
  - Web search result lists.
  - Generated image cards.
- MCP server question (elicitation) form cards, including URL-mode sign-in links.
- The Codex plan card: "Implement plan" / "Keep planning", reusing REQ-CHATUI-027.
- The Review… target picker: uncommitted / base branch (defaults to the worktree's recorded base) /
  commit (searchable) / custom instructions. Review findings render as structured rows.
- iPhone adaptations: popovers become sheets, the ⋯ menu becomes an action sheet, and Shift+Tab works
  only with a hardware keyboard.
- Light appearance, and the keyboard paths for every new control (REQ-CHATUI-051).

## Round 2 decisions

These are the recommended answers to the 20 questions in `docs/design/mockups/cli-parity/design-notes.md`,
adopted so the build can proceed. The user can override any of them. The canvases CP01–CP05 show the
drawn proposals.

1. Codex Speed lists only the model's `serviceTiers` (Standard · Fast). No Flex.
2. Claude fast mode the account can't use shows a one-word "Unavailable" state.
3. Keep the ⇧⇥ hint in the Mode menu header.
4. Drop the "→ control" column from the Codex `/` menu. It shows the name and description, like the other groups.
5. The Codex limit chip warns at 80% or more of either window, the contract's shared rule.
6. OpenCode MCP rows show Sign in and Reconnect. Update chat-ui.md accordingly.
7. Stats cover this project over the last 30 days.
8. Stopping a shell happens immediately, without a confirmation.
9. Rewind (all three harnesses) is disabled while a turn runs.
10. Claude gets a third rewind option, "Restore files and conversation".
11. A declined or cancelled MCP question leaves a quiet line in the transcript.
12. Hook rows with exit 0 are shown, folded.
13. Diagnostics badges appear for errors only. Warnings are listed when the row is opened.
14. After Implement, the plan card collapses to a "Plan" line that opens in place.
15. The Review… commit list shows this branch's commits.
16. The pill reads "Reviewing" during a review.
17. Review… during a turn is a disabled item reading "After this turn".
18. iPhone rewind: long-press and the context menu, plus the visible ↺ on focus.
19. OpenCode undo during a turn on iPhone is a disabled item with its reason.
20. The iPhone Usage sheet opens at medium height and can expand to large.

Decided during the build:

- iPhone ⋯: native Menu (keeps disabled items and toggles). It carries CP05's context header and groups, but stays the system menu rather than an action sheet, so Review… can show "After this turn" and Raw typing stays a toggle.
