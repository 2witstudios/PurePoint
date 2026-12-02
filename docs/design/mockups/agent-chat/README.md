# Agent chat redesign

Source snapshot of the approved design canvas (https://claude.ai/artifact/CtZJTFQ1Wjn4xvHqr8WeyX, owner, 2026-12-01) that every PurePoint client implements for chat agents. Each `*.dc.html` is one 1280-wide artboard; `canvas.json` is the layout and board titles. The artboards load the canvas runtime (`support.js`), which is not checked in, so open them from the canvas for the live rendering; the markup and inline styles read on their own. `purepoint-logo.png` is the PurePoint logo (white silhouette, from `PurePointLogo-Dark.png`) the artboards reference.

The requirements these screens define are in `docs/product/chat-ui.md`.

v0.11.1 removes the logo and overflow menu from the header strip shown in the original artboards. The title starts at the leading padding. The logo marks live agent tabs in the pane tab bar. On every client, "Compact now" is in Usage. "Retry" is on the lost-connection banner and on the failed-message banner that appears after successful sign-in. The header offers Usage when the user can compact a conversation before the agent reports token counts.

**2026-12-02 owner decisions.** Agent replies and the live working indicator begin at the transcript column’s leading edge. Screen readers identify each speaker. The logo remains on the welcome screen, in approval, question and plan cards, in the sign-in banner, and in pane tabs and the sidebar.

The three Inline Tools artboards supersede the bordered activity, command, diff and subagent cards in the original artboards. Tools start closed as borderless lines and expand on demand. Diff counts and rows keep their green and red. Command time ticks in the running line. Approval and question cards show their controls immediately.

| File | Screen |
|---|---|
| `Main.dc.html` | 1 · Welcome — a new chat: the logo centrepiece, "What are we working on?", the composer with attach, mode chip ("Ask first") and model chip |
| `Conversation.dc.html` | 2 · Conversation in progress — header (title, agent · project · branch, Working · elapsed, context ring, cost), user bubble, "Thought · 12s", grouped activity ("Read 3 files, searched 2, ran 1"), highlighted code with Copy, an edit diff card with line numbers, a running command with its duration, the sticky plan panel, and the composer with a queued message ("Send now", remove) and Stop |
| `Composer.dc.html` | 3 · Composer — the `/` menu (Commands, Skills, Saved prompts) and the `@` file menu with an image attachment chip |
| `Approvals.dc.html` | 4 · Approvals, questions, plan sign-off — run a command (Allow, Always allow, Deny), apply an edit (Apply, Apply all edits this session, Deny), a question with choices and "Something else…", and a plan with "Start building" / "Keep planning" |
| `States.dc.html` | 5 · Subagents, limits, usage, errors — a subagent card, the compaction divider ("Earlier messages summarized"), usage-limit, lost-connection and sign-in banners, and the usage popover (context used, input / cached / output / cost, model, MCP, account, Compact now) |
| `InlineTools.dc.html` | Quiet tool disclosures at the leading edge, initially closed and interactive in the canvas |
| `InlineToolsOpen.dc.html` | Open steps, diff lines and command output |
| `InlineToolsWorking.dc.html` | Subagent and edit summaries, a running command and the approval card |
