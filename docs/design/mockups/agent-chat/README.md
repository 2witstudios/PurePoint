# Agent chat redesign

Source snapshot of the approved design canvas (https://claude.ai/artifact/CtZJTFQ1Wjn4xvHqr8WeyX, owner, 2026-12-01) that every PurePoint client implements for chat agents. Each `*.dc.html` is one 1280-wide artboard; `canvas.json` is the layout and board titles. The artboards load the canvas runtime (`support.js`), which is not checked in, so open them from the canvas for the live rendering; the markup and inline styles read on their own. `purepoint-logo.png` is the PurePoint logo (white silhouette, from `PurePointLogo-Dark.png`) the artboards reference.

The requirements these screens define are in `docs/product/chat-ui.md`.

On every client, activity groups, commands, live tools, file diffs, and subagents start closed
with a one-line header. A diff shows its action, path, and counts. A running command or
subagent shows its live duration. Readers activate a header to reveal output, diff lines,
or child activity. The expanded cards on the artboards show what readers see after opening them.
Approval and question cards show their answer controls immediately.

v0.11.1 removes the logo and overflow menu from the header strip shown in the original artboards. The title starts at the leading padding. The logo marks live agent tabs in the pane tab bar. On every client, "Compact now" is in Usage. "Retry" is on the lost-connection banner and on the failed-message banner that appears after successful sign-in. The header offers Usage when the user can compact a conversation before the agent reports token counts.

**2026-12-02 owner decision.** The archived artboards show a logo beside agent replies. In the app, agent replies and the live working indicator begin at the transcript column’s leading edge. Replies, activity rows, code blocks and cards can use the full column width. Screen readers identify each speaker. The logo remains on the welcome screen, in approval, question, plan and subagent cards, in the sign-in banner, and in pane tabs and the sidebar.

| File | Screen |
|---|---|
| `Main.dc.html` | 1 · Welcome — a new chat: the logo centrepiece, "What are we working on?", the composer with attach, mode chip ("Ask first") and model chip |
| `Conversation.dc.html` | 2 · Conversation in progress — header (title, agent · project · branch, Working · elapsed, context ring, cost), user bubble, "Thought · 12s", grouped activity ("Read 3 files, searched 2, ran 1"), highlighted code with Copy, an edit diff card with line numbers, a running command with its duration, the sticky plan panel, and the composer with a queued message ("Send now", remove) and Stop |
| `Composer.dc.html` | 3 · Composer — the `/` menu (Commands, Skills, Saved prompts) and the `@` file menu with an image attachment chip |
| `Approvals.dc.html` | 4 · Approvals, questions, plan sign-off — run a command (Allow, Always allow, Deny), apply an edit (Apply, Apply all edits this session, Deny), a question with choices and "Something else…", and a plan with "Start building" / "Keep planning" |
| `States.dc.html` | 5 · Subagents, limits, usage, errors — a subagent card, the compaction divider ("Earlier messages summarized"), usage-limit, lost-connection and sign-in banners, and the usage popover (context used, input / cached / output / cost, model, MCP, account, Compact now) |
