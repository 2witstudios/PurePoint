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
