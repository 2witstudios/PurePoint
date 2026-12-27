# Chat UI

**Maturity: SPECIFIED** | ID Prefix: CHATUI | Dependencies: `product/conversation.md`, `product/desktop-app.md`, `product/ipad-app.md`, `product/windows-app.md`, `design/rules.md`

## Purpose

How every PurePoint client shows a chat agent: one calm, single-column conversation that reads like a chat, not a log. The approved design is the source of truth (`docs/design/mockups/agent-chat/`, five screens: Welcome, Conversation, Composer, Approvals, States). This spec turns those screens into requirements for macOS, iPad, Windows and iPhone. What the agent sends, and which agent supports what, is in `conversation.md` (protocol 17, CONV-024 to CONV-034).

## Conceptual Model

```
Snapshot (conversation.md)          Client
  session_info  ───────────────►    Header (title, status, context ring, cost) · Usage popover · Model/Mode chips · / menu
  items (+ times, parent_item_id) ► Transcript: user bubbles · assistant text · Thought line · activity groups ·
                                     code blocks · file changes · subagent lines · compaction dividers
  requests      ───────────────►    Approval, question and plan cards (inline, at the end of the transcript)
  turn          ───────────────►    Status pill · Stop · banners (usage limit, lost connection, sign-in)
  queued        ───────────────►    Queued · N above the composer (Send now, remove)
  capabilities  ───────────────►    Which controls exist at all
```

- **Transcript.** A column at most 720 wide, centred. User messages are right-aligned bubbles; each agent turn starts at the leading edge and spans the full column. Screen readers identify the speaker for both user bubbles and agent turns.
- **Activity group.** Consecutive finished thoughts and tools in a turn fold into one summary line that expands to the original steps.
- **Cards.** Approvals, questions and plans are cards: 14-radius, a header row, a body.
- **Composer.** One rounded field with chips for attachments, mode and model, a send button that becomes Stop while the agent works, and the queue above it.
- **Capability gating.** A control exists only when the agent supports it and the data for it has arrived (CONV-005, CONV-024). Nothing is greyed out "because the agent can't": it is not drawn.

## Research Notes

**2026-12-01.** The design was approved by the owner on 2026-12-01 (`docs/design/mockups/agent-chat/README.md`). The live captures of CHAT-1.1 (`docs/research/chat-parity-findings.md`) prove the data behind each element; where an agent sends nothing for an element, the element is hidden for that agent. Reusable pieces found in discovery: `SyntaxHighlightManager.highlightRuns` (tree-sitter), `DiffCardView`, `PiTranscriptScrollCoordinator` (follow while streaming), `ComposerTextView`, `FileIndex.list`, `CommandPalettePanel.filterItems`, Pi's composer queue and `PiAttachmentChip` on Apple; `channelComposer.ts`, `paletteFilter.ts`, CodeMirror/lezer, `AttachmentChip` and `tokens.test.ts` on Windows. `apps/shared/ChatMarkdown/` already compiles into the macOS, iPad and iPhone targets.

## Decisions

- ! [CHATUI-001] The chat views are shared SwiftUI in `apps/shared/AgentChat/`, compiled into the macOS, iPad and iPhone targets, with platform seams only for the composer text view (NSTextView / UITextView) and pickers; Windows is a React port of the same views — one design, one behaviour, three hosts (plan DEC-1).
- ! [CHATUI-002] The PurePoint logo is the welcome centrepiece and also appears in approval, question and plan cards and the sign-in banner. Agent sections have no visible logo, name or avatar (owner decision, 2026-12-02). The welcome screen has no prompt-suggestion cards.
- ! [CHATUI-003] No explanatory copy, helper hints, empty-state explanations or disclaimers anywhere in the chat; labels are exactly the design's short ones (Copy table) — owner direction. Icon-only buttons carry an accessibility label, which is not shown as text.
- ! [CHATUI-004] A control the agent does not support is hidden, never disabled or faked (CONV-005); a value the agent has not sent is not shown (CONV-024).
- ! [CHATUI-005] Activity is grouped by the client from the item list, not by the daemon — the model stays one item per thing the agent did, and each client can expand a group to its items.
- ! [CHATUI-006] Durations ("Thought 12s", "Running npm test 0:14", "Working · 0:48", a subagent's "2m 14s") come from the daemon's item and turn times (CONV-026), never a client clock started on arrival — reopening a chat shows the same numbers.
- ! [CHATUI-007] One token scale (spacing, radii, type, colours) from the design, defined once per platform: Swift theme constants for Apple, `theme/tokens.css` for Windows, kept equal by `tokens.test.ts` — the clients must look like one product.
- ! [CHATUI-008] The plan panel is a sticky side panel when the window is wide enough for the transcript and the panel, and a "Plan · 3 of 5" chip above the composer that opens it otherwise — the transcript column never shrinks below its reading width.
- ! [CHATUI-009] The transcript follows new output while the reader is at the bottom and stops following the moment they scroll up; it never jumps while they read.
- ! [CHATUI-010] Tools start closed as quiet, 13-point lines at the leading edge. The disclosure chevron follows the text. Buttons are at least 44 points tall on touch devices. The line has tertiary text at a contrast ratio of at least 4.5:1 in light and dark, with brighter running and focus treatments. Assistive technology reads the summary and disclosure state. Approval and question cards show their answer controls immediately.

## Requirements

### Welcome (Main.dc.html)

- REQ-CHATUI-001: Given a chat agent with no messages, should show the 112-point logo in a ring, the heading "What are we working on?" and the composer, centred, and nothing else in the transcript area.
- REQ-CHATUI-002: Given the welcome screen, should show the platform chat header. Shared full-pane headers show "New chat · {Agent}", the project and branch, and "Ready". Managed iPhone chats follow REQ-CHATUI-058 and REQ-CHATUI-061 through REQ-CHATUI-064.

### Transcript (Conversation.dc.html)

- REQ-CHATUI-003: Given a user message, should show it as a right-aligned bubble (max 80% of the column, radius 18 with a 6 tail corner at bottom right, 15-point text), with its image attachments as thumbnails above the text.
- REQ-CHATUI-004: Given assistant text, should render it as markdown (paragraphs, lists, emphasis, links in the accent-light colour, inline code on a #222227 chip) at 15 points with 1.65 line height. Text, activity rows, code blocks and cards in the agent turn share the transcript column’s leading edge and available width.
- REQ-CHATUI-005: Given a reasoning item, should show "Thought {duration}" when it has ended and "Thinking" with elapsed time while it runs, when timing is available. Reasoning with text expands to that text. Given completed reasoning with only whitespace or no text, should show it only when the item timestamps measure at least one second.
- REQ-CHATUI-006: Given consecutive finished thoughts, reads, searches, commands, file changes or other tools within a turn, should fold them into one quiet line. Assistant messages and subagent lines separate groups. Running steps sit on their own lines until they finish. Hidden reasoning has no effect on activity groups or the welcome screen.
- REQ-CHATUI-007: Given an activity group, should show a closed one-line summary with kinds in order of first appearance, separated by commas and capitalised at the start. Show file counts for edit, create and delete steps. Use green for +N and red for −N and "N failed", omitting zero counts.
- REQ-CHATUI-008: Given an expanded group, should list its steps in transcript order, indented. A step can reveal available detail beneath its line. Preserve the verb, target, and known line, match, result or exit counts, and keep command and tool output in muted text.
- REQ-CHATUI-009: Given a running command or tool, should show a brighter line with elapsed time, such as "Running cargo test 0:14". Activating it reveals its details. When it finishes, fold it into the adjacent group, retaining any detail the reader opened and any group the reader explicitly closed.
- REQ-CHATUI-010: Given a fenced code block, should show it in a card (#101012, radius 12) with the language label and "Copy" in its header and syntax highlighting for known languages (tree-sitter on Apple, lezer on Windows), plain monospace otherwise.
- REQ-CHATUI-011: Given "Copy" on a code block, should copy the block's text exactly, and swap the copy icon for a check mark for two seconds.
- REQ-CHATUI-012: Given a file change, should show a closed line like "Edited agentChat.css +2", using "Created" or "Deleted" when appropriate. Use the full path in the tooltip and accessible name. Omit zero counts and color additions green and removals red. Activating the line reveals the indented syntax-highlighted diff with colored lines, hunk headers and line numbers when reported, "N more lines" for a partial preview, and "Open" where the client has an editor.
- REQ-CHATUI-013: Given a subagent, should show a closed line like "Explore agent, map the browser code, 2m 14s", with the duration ticking while the subagent runs. Activating it reveals its activity and final reply in muted text. The reader’s choice persists when the subagent finishes.
- REQ-CHATUI-014: Given items with a `parent_item_id`, should reveal them only under that subagent’s disclosure.
- REQ-CHATUI-015: Given a compaction item, should show a divider across the column: a line, "Earlier messages summarized", a line.
- REQ-CHATUI-016: Given new output while the reader is at the bottom, should keep the newest line in view; given the reader has scrolled up, should not move.
- REQ-CHATUI-017: Given a notice item (session restarted, version note, a launch flag chat mode cannot honour, Remote Control, why a safety check asks), should show it as one muted line in the column.
- REQ-CHATUI-060: Given a standalone command, should show a closed line like "Ran npm test". Activating the line reveals command output and the reported exit status.

### Banners (States.dc.html)

- REQ-CHATUI-018: Given a turn failed as `usage_limit`, or `rate_limit.status` rejected, should show the amber banner "Usage limit reached · resets at {time}" (the time in the viewer's locale, "Usage limit reached" alone when no reset time is known) with "Notify me" when a reset time is known.
- REQ-CHATUI-019: Given "Notify me", should schedule a local notification at the reset time that names the agent, and hide the button.
- REQ-CHATUI-020: Given a turn failed with `other` because the agent's process ended or the session could not open, should show the red banner "Lost connection to {Agent}" with "Retry", which sends `conversation_retry`. When the failed turn carries the agent's own message (`turn.error`) and the turn has no error notice (OpenCode reports provider errors only this way), the banner shows that message instead, with the same "Retry".
- REQ-CHATUI-021: Given a turn failed as `auth`, or `agent_health.signed_in` false, should show the banner "{Agent} isn’t signed in" with the logo and "Sign in", which opens a terminal running the agent's own login command.
- REQ-CHATUI-022: Given the condition behind a banner clears, should remove the banner. When sign-in succeeds after an auth failure, show "Message failed" with "Retry" for the failed message.

### Approvals, questions and plan (Approvals.dc.html)

- REQ-CHATUI-023: Given a command approval, should show a card with the logo, "Run this command?", the command in a monospace block, and the agent's options: "Allow" (accent, filled), the allow-always option labelled from the agent ("Always allow cargo test"), and "Deny" at the right. When the request carries a reason (`request.reason`: Claude's safety checks, which ask even in bypass permissions, or Codex's approval reason), should show it as a secondary line under the heading in the warning colour, wrapped and selectable. Edit, plan and "{Tool}?" cards show it the same way; question and MCP cards show none. The title is only the plain title, so the card never parses it. With no reason the card is unchanged. The warning notice the driver adds to the transcript stays, as the record once the card is gone. A Claude chat launched in bypass permissions gets no card for a safety check while it is in Bypass Permissions: the driver allows it, and the transcript shows only a warning notice, "Allowed in Bypass Permissions: {reason}" with the command or tool on the next line (shown as any warning notice, wrapped and selectable). In any other mode the card is shown as above.
- REQ-CHATUI-024: Given a file-change approval, should show a card with "Edit", the path and +/− counts, the diff preview with line numbers, and "Apply", "Apply all edits this session" (when the agent offers it) and "Deny".
- REQ-CHATUI-025: Given any other approval, should show "{Tool}?" with the agent's description and its options, "Deny" always present (CONV-019).
- REQ-CHATUI-026: Given a question, should show one question per page (question-card-paginated, direction A): the logo and the question's short header, "n of m" and a progress bar per question when there are several (current accent, answered dimmed accent, the rest the track colour); the question with "Pick any that apply." for multi-select; each option as a plain row with a 1–9 number key (filled accent when picked; a check when picked on multi-select); "Something else…" as the list's last row (typed text replaces a single choice and joins multiple ones); and "Skip" (sends no answers), "Back" from the second page, and "Next" (grey until the page is answered), or "Answer" on the last page (grey until every question is answered). A single-choice pick moves to the next page after 200 ms (never sends from the last page); going Back, or focusing or typing in "Something else…", within that time keeps the page, and a click landing just after the move (a double-click) is not a pick. Keys: 1–9 picks, Enter is Next/Answer, Escape is Back; keys with Ctrl, Cmd or Alt are left to the app, keys typed in "Something else…" are text (Enter still goes on, except while an input method is composing), and no key acts while the answer is sending. Options past the ninth have no number key. The card is named by the question, or by the request's title when there are several. Pages slide in unless reduce motion is on. A device that may only read shows no controls and pages through the questions with the progress bars. A secret question (`Question.secret`, Codex's `isSecret`) masks its typed answer (a password field labelled by the question, no autofill); the transcript keeps only "(hidden)". An MCP server's form pages through its fields the same way, under the server's title, name and message, with "Decline" and "Cancel" in place of "Skip" and "Send" in place of "Answer"; a field without options (text or number) is a typed row labelled by the field.
- REQ-CHATUI-027: Given a plan to sign off, should show "Plan" and the numbered steps, with "Start building" (approve) and "Keep planning" (decline).
- REQ-CHATUI-028: Given a request that is answered, cancelled or expires, should remove its card.

### Header and usage (Conversation.dc.html, States.dc.html)

- REQ-CHATUI-029: Given a conversation, should start the header at its leading padding with the session title or agent's name and the subtitle "{Agent} · {project} · {branch}" (branch omitted outside a worktree). The header also shows the status pill, Usage and cost.
- REQ-CHATUI-067: Given an agent that may use the apps on its computer (HAND-5.7), should show its level in the header as "Ask me first" or "Full". Activating it says what the level means and why the agent has it, and on macOS and Windows leads to Settings › Computer use. A narrow header moves it into ⋯. Show nothing at Off, or while no level can be promised. While nothing on that computer asks the person (HAND-5.11), say "Never asks" after the level, or alone where there is none to show, with what it means.
- REQ-CHATUI-068: Given an agent that uses an app through a tool, should show "Using {app} on {computer}" under the header until a moment after the last step, and announce it to screen readers. The name of the app is the agent's own.
- REQ-CHATUI-030: Given the turn state, should show the pill as "Ready" (green dot) with no turn or a finished one, and "Working · m:ss" (accent, ticking from the turn's start) from the moment the message is sent until the turn ends, a pending request included (its card is the signal).
- REQ-CHATUI-031: Given `usage.context_used` and `usage.context_window`, should show the ring with the percentage and the accessibility label "Context used: {n} percent of {window} tokens". With a token count alone, show the count. On desktop, show a plain "Usage" button when the agent has reported no usage and the user can compact the conversation.
- REQ-CHATUI-032: Given `usage.cost_usd` and the `cost` capability, should show the cost to two decimals ("$0.42", "<$0.01" below a cent); otherwise nothing.
- REQ-CHATUI-033: Given Usage is activated, should open the usage popover with the reported context and metrics. Show the ring with "{used} of {window}" and "context used" when context is available, rows Input, Cached, Output and Cost this chat when reported, a divider before Model (current model's label), MCP ("3 connected", or "2 of 3 connected", with a status dot; omitted with no MCP data), and Account (the plan; omitted with no account). Show "Compact now" when the agent supports `compact` and the user can act.
- REQ-CHATUI-034: Given token counts, should abbreviate them as "48.2k", "1.2M", and exact below 1000.
- REQ-CHATUI-035: Given a todo or plan item with steps and a wide window, should show the sticky plan panel: "Plan", "{done} of {total}", a progress bar in the accent, and each step with a done mark (#B4B4BC text), an active ring (accent, #EDEDEF text) or a todo ring (#9A9AA3 text).
- REQ-CHATUI-036: Given a plan and a narrow window, should show "Plan · {done} of {total}" as a chip above the composer that opens the panel as a popover (macOS, Windows) or sheet (iPad compact, iPhone).

### Composer (Main.dc.html, Conversation.dc.html, Composer.dc.html)

- REQ-CHATUI-037: Given the composer, should show the placeholder "Message {Agent}", grow with its text up to a third of the window, send on Enter (Return on iPhone's send button) and insert a newline on Shift+Enter.
- REQ-CHATUI-038: Given the `attachments` capability, should show the attach button ("+", label "Attach files or images") and accept images by picker, paste and drop, each shown as a chip with a thumbnail, the file name and a remove button ("Remove {name}"); without the capability, none of these.
  - A file or image can be dropped anywhere inside an editable rich-chat pane. Supported images from outside PurePoint stage as attachments. Other external files are uploaded to the receiving agent’s machine and their paths are inserted into the editable draft.
  - A file dragged from either workspace file viewer inserts its original absolute path when the viewer and agent use the same machine. Show an inline explanation when their machines differ. Dropping stages the draft for the next send.
- REQ-CHATUI-039: Given an attached image, should upload it with `attach_file` as soon as it is added and send the message with the returned path; while an upload runs, the send button waits for it.
- REQ-CHATUI-040: Given the `set_mode` capability and `modes`, should show the mode chip (shield icon, the current mode's label, chevron) that lists the agent's modes and sends `conversation_set_mode`; the chip shows the confirmed mode or the staged Codex selection.
- REQ-CHATUI-041: Given the `set_model` capability and `models`, should show the model chip (model label, chevron) that lists the agent's models and sends `conversation_set_model`. Show the confirmed model or the staged Codex selection. With options available and no current model, label the chip “Model” and leave every option unselected.
- REQ-CHATUI-061: Given the `set_effort` capability and a non-empty `efforts`, should show an effort chip beside the model and mode chips (the current effort's label, chevron) that lists the agent's efforts and sends `conversation_set_effort`; the chip shows the confirmed effort or the staged Codex selection. Hidden when the capability is absent or the agent lists no efforts, including after a model change that removes them.
- REQ-CHATUI-042: Given "/" typed at the start of the message, should open the `/` menu above the composer with groups "Commands" (kind `command`), "Skills" (kind `skill`) and "Saved prompts" (`list_templates`), each row the name and its description (a saved prompt's detail is "PurePoint · {file}"), filtered as the person types, the first row highlighted; ↑/↓ move, Enter or Tab choose, Esc closes. Empty groups are not shown.
- REQ-CHATUI-043: Given a command or skill chosen from the `/` menu, should insert "/{name} " into the message; given a saved prompt, should insert its text. At the start of a word later in the draft, `/` opens the same picker with the Skills group. Each selection replaces the skill being typed at the caret, preserving the surrounding draft and allowing multiple skill selections in one message. Given punctuation immediately after the skill being completed, should keep the punctuation and the prose after it, including when there is no intervening space. Tokens with another slash or backslash are treated as paths.
- REQ-CHATUI-044: Given "@" typed after a space or at the start, should open the file menu listing project files from the file index that match the text after "@" (name, then its folder dimmed); choosing one inserts the path as an accent-coloured mention and sends it in `mentions`.
- REQ-CHATUI-045: Given a turn running and an empty composer, should show Stop (square, label "Stop {Agent}") in place of send; given text, should show Send. When `native_follow_up` is available, Send prefers the active turn and the send menu offers **Queue for next turn**. On other adapters, Send while busy queues for the next turn. The explicit actions remain **Steer current turn** for Codex and **Interrupt and send next** for supported Claude sessions.
- REQ-CHATUI-046: Given queued messages, should show one collapsed "Queued · N" disclosure above the composer with the full queue count. Opening it shows a height-capped, independently scrolling list, oldest first, with sender, a one-line text preview, and "Queued" or "Awaiting agent". Sender labels use "You" for explicit UI submissions and "Unattributed" when provenance is missing. A device that can act shows "Send now" when the agent supports `steer` and "Remove queued message" for each visible entry. A phone preview with fewer entries than the total reports "Showing M of N".
- REQ-CHATUI-047: Given **Send now** or **Interrupt and send next** on a queued message, should use its existing queue ID and report the steering outcome from its receipt. Keep an in-flight row visible as awaiting acknowledgement. When the message joins the running turn, show the sent message as confirmation without a separate success label.
- REQ-CHATUI-048: Given the agent is not signed in, should keep the composer usable; the message fails with the sign-in banner.

### Copy and accessibility

- REQ-CHATUI-049: Given any chat screen, should show only the labels in the Copy table and the agent's own content; no hints, helper text, disclaimers or explanations.
- REQ-CHATUI-050: Given an icon-only control, should give it the accessibility label in the Copy table.
- REQ-CHATUI-051: Given keyboard use, should reach every control in reading order, with menus and cards operable by keyboard alone.
- REQ-CHATUI-052: Given the system's larger text sizes (iPad, iPhone) or zoom (macOS, Windows), should scale the type scale proportionally without clipping.
- REQ-CHATUI-065 (Apple): Given an agent reply, should let one drag select a whole run of its paragraphs and headings. Lists, quotes, code blocks, tables, rules and images are selected on their own. Selection does not cross messages.
- REQ-CHATUI-066 (Apple): Given a message, should show its Copy button below it on hover or keyboard focus: leading under an agent reply, trailing under the person's bubble.

### Capability gating

- REQ-CHATUI-053: Given the table in Interfaces → Capability gating, should show each control exactly when its condition holds.
- REQ-CHATUI-054: Given an older daemon (protocol 16), should refuse it before reading any conversation (CONV-006).

### Per client

- REQ-CHATUI-055 (macOS): Given a chat agent pane, should render the shared views with an NSTextView composer, the plan panel at the side when the pane is at least 1040 wide, Esc to stop (when the composer is empty), the app's other shortcuts unchanged, and "Open" in diff cards opening the file in the app's editor.
- REQ-CHATUI-056 (iPad): Given a chat agent, should render the shared views (`purepoint-ipad` target) with a UITextView composer, hardware-keyboard shortcuts as on macOS, pointer hover states, and the narrow layout in compact width and Slide Over.
- REQ-CHATUI-057 (Windows): Given a chat agent, should render the React port in `apps/purepoint-windows/ui/src/views/chat/` from the same tokens (`tokens.css`, checked by `tokens.test.ts`), polling `conversation_poll` (CONV-016), with Esc to stop when the composer is empty. Shift+Tab in the composer steps the mode as on Apple; Esc then Shift+Tab moves focus back out of the composer (Apple uses Ctrl+Shift+Tab), and Esc keeps its other meanings. The CLI-parity controls (`views/chat/AgentChatOptions.tsx`, `AgentChatMore.tsx`, `AgentChatShells.tsx`, `AgentChatRewind.tsx`, `AgentChatItems.tsx`, `AgentChatReview.tsx`, logic in `model/agentChatControls.ts`, `agentChatItems.ts` and `agentChatReview.ts`) follow the Copy and Capability gating tables below; Open and Fork open the spawned agent's chat as a new tab in the same pane.
- REQ-CHATUI-058 (iPhone): Open chat agents over the phone's mesh device session (CONV-033) in the shared transcript and composer. Diff cards omit "Open", and attachments come from Photos and Files. View access can read transcripts, queue previews, and workspace details. The composer, approval buttons, and queue actions require control. The compact header applies to managed agent workspaces on iPhone.
- REQ-CHATUI-061 (iPhone): Show two compact header rows. Back and More flank the centered, single-line project · branch · machine label. Omit the branch at the project root. Keep the full context available to accessibility and More when the visible label truncates. A one-point divider between rows shows a muted fill from the left when both conversation context usage and a positive window are reported. Clamp the fill and update it with the selected conversation. Use the ordinary divider when usage is unknown. Expose a known percentage to accessibility.
- REQ-CHATUI-062 (iPhone): Flatten the owning machine's explicitly saved tabs in pane reading order and then saved tab order. Show them in one horizontally scrolling row with a fixed New Tab button. Tab activation selects the real pane and surface, underlines the selected tab, and scrolls it into view. Keep the full tab name accessible and preserve scrolling without activation. Separate agents in the same worktree stay outside this strip.
- REQ-CHATUI-063 (iPhone): New Tab adds a tab in the selected pane. Split Below adds a real pane and projects its contents into the same strip. New Agent launches a separate chat in the worktree. Restore saved IDs, order, pane membership, and selection on reopen. Save layout changes under the existing workspace management grant. View access can navigate locally. A canceled or failed launch must not allocate a duplicate agent or orphan a tab.
- REQ-CHATUI-064 (iPhone): More groups full workspace context, conversation status and elapsed time when available, real usage, saved tabs, workspace actions, and agent actions. Usage and plan details remain available from More when supported. Keep the agent title in its tab and the status, timer, and usage numbers in More. The menu preserves the existing grants and confirmations, including stopping an agent. Use the genuine PurePoint mark when an agent mark is needed.
- REQ-CHATUI-059 (all): Given light appearance, should use the app's light theme colours on the same scale; the design's colours are the dark appearance.

## Interfaces

### Token scale

From the design. Apple: constants beside the existing theme (`Theme`); Windows: CSS custom properties in `theme/tokens.css`, mirrored and checked by `tokens.test.ts`.

| Token | Value |
|---|---|
| Spacing | 4, 6, 8, 10, 12, 14, 16, 20, 24, 28, 32, 40 |
| Radius | 6 inline code and small chips · 8 small buttons · 10 buttons, chips, menus rows · 12 code blocks · 14 cards, popover, plan panel · 18 user bubble (6 on its tail corner) · 20 composer · full (999) pills, Send now |
| Column | transcript max 720; composer max 760; plan panel 240–260; gap between them 32; transcript padding 32 top, 24 sides |
| Type family | Inter where bundled, else the system UI font; monospace: the platform's (SF Mono, Cascadia Mono), JetBrains Mono in the design |
| Type sizes | 30 welcome heading (600, −0.02em) · 15 messages (user 1.55, assistant 1.65 line height) · 14 header title (600), banners · 13.5 card buttons · 13 secondary text, activity summary, menu rows · 12.5 monospace rows, queue rows · 12 meta, header subtitle, pills, code header · 11.5 smallest labels |
| Background | #141416 |
| Surfaces | #1B1B1F, #1E1E23 (composer, raised), #1A1A1E (card headers, welcome ring), #17171A (card bodies), #19191D (plan panel), #101012 (code), #26262C (user bubble, chips, Send now), #222227 (inline code), #2C2C33 (highlighted menu row) |
| Borders | #232328 (header rule, code), #26262C (cards), #2E2E35 (composer, choices), #33333B (outline buttons) |
| Text | #EDEDEF primary · #E4E4E8 assistant body · #D4D4DA monospace · #C9C9D0 buttons · #B4B4BC secondary · #9A9AA3 tertiary · #8E8E98 muted, line numbers |
| Accent | the existing `Theme.brandAccent` (design #FF8A3D; light-accent text #FFB07A; text on accent #1A0E05) |
| Status | success #56D364 (added lines, Ready, connected) · danger #F47067 (removed lines, lost connection) · warning #F2B84B (usage limit; text #F4D9A6) · info #7CB7FF |
| Diff rows | added background rgba(86,211,100,0.10), text #C9E8CC · removed background rgba(244,112,103,0.10), text #E4C6C3 |
| Code tokens | keyword #FF8F7A · type and member #7CB7FF · comment #8E8E98 · string #C9E8CC · number #F2B84B · other #D4D4DA |
| Elevation | composer and popovers: 0 8 32 rgba(0,0,0,0.35) |

### Copy

Every visible string in the chat. `{Agent}` is the agent's display name (Claude, Codex, OpenCode, or the configured name).

| Where | Text |
|---|---|
| Welcome | "What are we working on?" · header "New chat · {Agent}" |
| Status pill | "Ready" · "Working · 0:48" · "Reviewing · 0:48" (a Codex review turn) · "Retrying 2/5 · 0:08" · "Overloaded · retry in 8s" · "Rate limited · retry in 8s" · "Compacting · 0:21" · "Waiting for you" · "Failed" · "Error" · labels "Status: Ready", "Status: Working", "Status: Reviewing", "Status: Retrying, attempt 2 of 5", "Status: Overloaded, retrying", "Status: Rate limited", "Status: Compacting", "Status: Waiting for you", "Status: Failed", "Status: Error" |
| Composer | placeholder "Message {Agent}" · labels "Attach files or images", "Send message", "Stop {Agent}", "Remove {file}" |
| Mode chip | the agent's mode labels. Claude: Claude Code's own titles: "Manual", "Accept edits", "Plan", "Bypass Permissions" (launched with it) and "Auto" (Claude's classifier mode). Codex: PurePoint's "Ask", "Accept edits", "Auto" · label "Mode: {mode}" · announces "Mode: {mode}" once the agent accepts it · a refusal shows the agent's own reason as the chat's error (Codex: "Wait for Codex to finish before switching Plan mode.") and shakes the chip · leaving the composer announces "Left the message box" |
| Model chip | label "Model: {model}" · announces "Model: {model}. Effort: {level}" / "Model: {model}. Effort unavailable" when a model change moves or hides the effort |
| Effort chip | the agent's effort labels ("Low", "High", "Max", …), "Effort" with none confirmed · label "Effort: {level}" · menu "Effort · {model}" · announces "Effort: {level}" |
| Options | label "Options" (icon only) · popover "Options" · the agent's setting labels, choices and descriptions · announces "{setting}: {value}", "On" / "Off" for a switch |
| Queue | "Queued · N" · sender (including "You" and "Unattributed") · one-line preview · "Queued" / "Awaiting agent" · "Send now" · "Showing M of N" (phone preview) · label "Remove queued message" |
| `/` menu | "Commands" · "Skills" · "Saved prompts" · trailing "after this turn" on the Codex commands refused during a turn (`/review`, `/compact`, `/plan`, `/fork`, `/init`, `/resume`, `/new`), label "/review, {description}, after this turn" · choosing `/review` opens Review… when the agent takes review targets |
| Transcript | "Thinking" · "Thought 8s, read 4 files, searched 2" · "Edited agentChat.css +2" · "Edited 3 files +214 −31, ran 2, 1 failed" · "Created", "Deleted" · "Ran npm test" · "Running cargo test 0:14" · "Explore agent, map the browser code, 2m 14s" · "Open" · "N more lines" · "Copy" · "Earlier messages summarized" |
| Transcript items (round 2) | subagent sub-line "18.4k tokens · 9 tool uses · Grep" (the last tool while it runs), label "{name}, {task}, running" / "{name}, {task}, finished, 2 minutes 14 seconds" · "Hook PreToolUse:Bash" with "exit 0" / "exit 2 · blocked" / "failed" / "cancelled" (label "Hook {event}:{name} · exit {n}"), "Ran N hooks" for a group of hooks · "Denied Bash · touch target/.daemon.lock" (label "Denied {tool} · {target}") · edit badge "2 errors" (label "2 errors after this edit. Show"), list "2 errors, 1 warning and 1 note in {file}" with "48:34", the message and the source · "Changes in this turn · 3 files +42 −9" · web results by title with the domain, list "Results" · "Generated image" (label "Generated image: {revised prompt}. Enlarge"), dialog "Generated image", "Revised prompt: “…”", "Close image", "The image is no longer available." |
| Approvals | "Run this command?" · "Allow" · the agent's always-allow label · "Deny" · "Edit" · "Apply" · "Apply all edits this session" · "{Tool}?" · "Something else…" · "Pick any that apply." · "n of m" · "Skip" · "Back" · "Next" · "Answer" · "Plan" · "Start building" · "Keep planning" · the request's `reason` under the heading |
| Codex plan card | "Plan" · "Implement plan" · "Keep planning" · collapsed line "Plan" · announces "Mode: {mode}" when Codex leaves Plan |
| Review | dialog "Review" · group "Review target": "Uncommitted changes" ("3 files +42 −9", "No changes", "Loading…", "Unavailable") / "Against base branch" / "A commit" / "Custom instructions" · "Base branch" with "{branch} (recorded base)" · combobox "Search commits" · listbox "Recent commits" (short sha, title, age) · "No matching commits" · "Review instructions" · "Cancel" · "Start review" · "After this turn" · line "Reviewing uncommitted changes" / "Reviewing changes against '{branch}'" / "Reviewing commit {sha}: {title}" / "Reviewing with your instructions" (announced) · result "Review · 4 findings" (heading label "Review, 4 findings"; "1 finding"), the explanation, finding label "P1, {title}, {file} line {start}" with "P0"–"P3", "{file}:{lines}" (label "Open {file}:{lines}"), "Parsed from Codex’s result" · announces "Review finished, {n} findings" / "Review finished" |
| Provider error | the provider's message (role alert) · "Retry" on the failed turn's error notice |
| MCP questions | form card named by its title, the server's name, its message, each field by its label, one per page with "n of m" · "Next" · "Back" · "Send" · "Decline" · "Cancel" · sign-in card: the page's domain, "Open sign-in page", "Waiting for sign-in in your browser…", "Open again", the agent's "Done" / "Decline" / "Cancel" · quiet lines (announced) "Sent to {server} · {answers}", "Declined {server}’s request", "Cancelled {server}’s request", "Signed in to {server}", "Sign-in cancelled · {server}", "Answered · {answers}" for an agent's own question, "Declined the question" / "Cancelled the question" without a server; each line comes from the transcript's `question` item (it survives a reload) and is announced when it arrives |
| Banners | "Usage limit reached · resets at 4:00 PM" · "Notify me" · "Lost connection to {Agent}" · the agent's own failure message (`turn.error`, when no error notice says it) · "Message failed" · "Retry" · "{Agent} isn’t signed in" · "Sign in" |
| Header | "Context used: 38 percent of 200k tokens" (label) · "Usage" · "$0.42" · "Limit 86%" (label "Usage limit 86 percent used. Show limits"; "Limit" / "Usage limit reached. Show limits" without a percentage) · "2 shells" (label "2 background shells running") · label "More options" |
| Usage popover | "76k of 200k" · "context used" · "Context" (stacked bar labelled "Context: {category} {tokens}, …, free {tokens}"; "Free space") · "Input" · "Cached" · "Output" · "Reasoning" · "Cost this chat" · "Limits" · the window's label ("5-hour", "Weekly") with "{n}%" and "Resets 4:00 PM" / "Resets Thu 9:00 AM" / "Resets Dec 10, 10:46 PM" (meter "{window} limit") · "Model" · "MCP" · "3 connected" · per server "Connected", "Needs sign-in", "Failed", "Connecting…", "Disabled", "Sign in" (label "Sign in to {server}"), "Reconnect" (label "Reconnect {server}"), announcing "Opening sign-in for {server} in your browser" / "Reconnecting {server}" · "Account" · "Compact now" |
| Background shells | "Background shells" · the command · "Running · 12 min" · "Stop" (label "Stop {command}") · announces "Stopped {command}" |
| ⋯ menu | "Sessions…" · "Fork this chat" · "Rename…" · "Review…" (disabled with "After this turn" while a turn runs) · "Stats" · "Saved permissions" · announces "Forked “{title}” into a new tab" · iPhone: the same items in a "Chat" section of More, each opening a sheet, and "Limit 86%" as a line in More (Usage shows the limits and background shells) |
| Sessions | "Sessions" · the session's label (its title or first message, first line) or "Untitled", newest first by when it last changed (or started), sessions without a time after in the agent's order · its age ("now", "40 min ago", "2 h ago", "Yesterday", "3 days ago", "Dec 4"; elapsed hours and days, as Windows) from when it last changed (or started), none when the agent reports no time · "None" (no sessions) · "Unavailable" (the list could not be read) · "Current" · "Open" (label "Open {title}", or "Open {title}, {age}") · "Fork" (label "Fork {title}") · announces "Opened “{title}” in a new tab" |
| Rename | "Rename" · field "Chat name" · "Cancel" · "Rename" · announces "Renamed to “{name}”" |
| Stats | "Stats · {project} · {period}" · "Sessions" · "Messages" · "Days" · "Tokens" · "Input" · "Output" · "Reasoning" · "Cache read · write" · "Cost" · "Models" · "Tools" · "{n} failed" · "Unavailable" (could not be read) |
| Saved permissions | "Saved permissions · {project}" · the rule's permission and pattern · "Revoke" (label "Revoke {permission} {pattern}") · "None saved." · "Unavailable" (could not be read) · announces "Revoked {permission} {pattern}. {Agent} will ask again" |
| Rewind | ↺ label "Rewind options for this message" · menu "Rewind to before this message" · the agent's option labels and descriptions ("Restore files", "Rewind conversation", "Restore files and conversation", "Rewind chat", "Undo to here") · "Available when {Agent} finishes the turn." (every option while a turn runs) · "Undid N messages" · "Redo" · the same options in the message's context menu (long-press on iPhone) and its accessibility actions · announces "Restored files to before this message", "Conversation rewound. Message is back in the composer", "Restored files and rewound the conversation. Message is back in the composer", "Undid N messages", "Redone. Messages and file changes restored" |
| Fork from here | fork icon label "Fork from here" (tooltip "Fork a new chat from this message"), beside ↺ on a user message, shown on hover or keyboard focus · the new tab holds the conversation before the message, with the message in its message box · announces "Forked into a new tab. The message is in its message box" · not on the first message (unless earlier history is omitted) · a refusal shows as the chat's error |
| iPhone chat | context line label "Project {p}, branch {b}, machine {m}" (opens Usage, hint "Shows usage") · the chip row grouped as "Chat settings", scrolling sideways under an edge fade · user bubble "Your message: {text}. Actions available" · long-press menu "Message actions" with "Copy", then the rewind options, then "Fork from here" where offered · sheets: grabber, medium and large heights, "Done" (Esc with a hardware keyboard); Usage opens at medium |
| Subagent line | "{Agent type} agent, {task}, 0:42" · sub-line "12.4k tokens · 8 tool uses · Read" while it runs · label "{name}, {task}, running" / "{name}, {task} finished, 2 minutes 14 seconds" |
| Hook line | "Hook PreToolUse:Bash · exit 0" (folded to its output) · "Hook {event} · {command} · exit 2" in amber, open · "Hook Stop · failed" |
| Denial line | "Denied Bash · touch target/.daemon.lock", opening to the agent's reason |
| Launch and Remote Control notices (Claude) | "Claude Code ignores --chrome in chat mode, so Claude in Chrome is off for this agent. Spawn it with --terminal to use it." · "Remote Control is on: {session link}" · "Remote Control didn't start: {reason}" · "Remote Control stopped: {reason}" ({reason} is "sign in to Claude Code again (/login)." for a lost sign-in) |
| Safety check (Claude) | a warning line just before the card: "Claude's safety check asks even in Bypass Permissions: {Claude's reason}" (outside bypass: "Claude's safety check: {reason}") · on the card, the reason again as a warning-coloured line under the heading (wrapped, selectable), from the request's `reason`; absent when it has none |
| Diagnostics | "· 2 errors" on the edit line (errors only) · label "2 errors after this edit. Show" · rows "12:4 cannot find 'x' swift" (errors, then warnings) · list "2 errors in {file}" |
| Changes in this turn | "Changes in this turn · 3 files +42 −9", opening to one diff per file |
| Thought | "Thought 12s", opening to the agent's reasoning summary as paragraphs (Codex) or its reasoning text |
| Web search | each result a link named by its title, with its domain |
| Generated image | label "Generated image: {revised prompt}. Enlarge" · dialog "Generated image" with the prompt · "Done" (label "Close image"; Esc) |
| MCP question | card named by the server's title (else its message), the server under it and its message · the server's field labels, one field per page · "Next" · "Back" · "Send" · "Decline" · "Cancel" · URL mode: the page's domain · "Open sign-in page" · "Waiting for sign-in in your browser…" · "Open again" · the agent's "Done" |
| Answered question | a quiet line where the daemon's `question` item sits (after what was newest when it stopped pending; it survives a reload): "Answered · {answers}" · "Sent to {server} · {answers}" · "Declined {server}’s request" · "Cancelled {server}’s request" (cancelled includes the agent withdrawing it) · without a server "Declined the question" / "Cancelled the question" · "Signed in to {server}" · "Sign-in cancelled · {server}" · approvals leave none |
| Plan card (Codex) | "Plan" with the agent's plan · "Implement plan" · "Keep planning" (focuses the composer) · no buttons while a turn runs · a "Plan" line that opens in place once implemented or replaced |
| Review… (Codex) | title "Review" · group "Review target": "Uncommitted changes" (with "3 files · +12 −4") / "Against base branch" / "A commit" / "Custom instructions" · "Base branch" with "{branch} (recorded base)" first · "Search commits" · "Recent commits" (short sha, title, age) · "No matching commits" · "Review instructions" · "Cancel" · "Start review" · "After this turn" while a turn runs |
| Review result (Codex) | while the review turn runs (its user message has a `review` target): "Reviewing uncommitted changes" / "Reviewing changes against '{branch}'" / "Reviewing commit {sha7}: {title}" (or without the title) / "Reviewing with your instructions" · "Review" · "· 2 findings" / "1 finding" · the overall explanation · finding rows: a "P1" badge (P0 red, P1 amber, P2 blue, P3 grey), the title and "src/app.py:2-4" (opens the file), the body opening in place · label "P1, add() subtracts, app.py line 2" · "Parsed from Codex’s result" (Codex's text) · announces "Review finished, 2 findings" · text without findings shows as the agent's message |
| Plan panel | "Plan" · "3 of 5" · chip "Plan · 3 of 5" |

### Capability gating

| Control | Shown when |
|---|---|
| Attach button, paste and drop of images | `capabilities.attachments` (Codex: and the current model's input takes images) |
| Mode chip | `capabilities.set_mode` and `session_info.modes` |
| Model chip | `capabilities.set_model` and `session_info.models` |
| Effort chip | `capabilities.set_effort` and a non-empty `session_info.efforts` |
| ⚙ Options chip | `session_info.settings` with at least one toggle or choice with choices |
| Shift+Tab mode step | Mode chip and a non-empty `session_info.mode_cycle`; every change is sent, and only the agent refuses one (Codex: switching to or from Plan mid-turn), which shakes the chip and shows its reason |
| Status pill activity | `session_info.activity` (kind other than `other`) |
| Limit chip and Limits section | a `session_info.rate_limits` window at warning or limited, or 80% or more used whatever its status (chip; the shared rule, decision 5); any window (section) |
| Context breakdown | `capabilities.context_breakdown`, fetched when Usage opens |
| MCP rows with Reconnect / Sign in | `capabilities.mcp_actions` and `session_info.mcp_servers`; buttons need the device to act |
| Shells chip | a running `session_info.background_tasks` entry of kind `shell`; Stop needs `capabilities.background_tasks` |
| ⋯ menu | at least one item: Sessions… (`list_sessions`), Fork this chat (`fork`, and the host can open the new chat), Rename… (`rename`), Review… (`review_targets`, with the review picker), Stats (`stats`), Saved permissions (`saved_permissions`). View only keeps Sessions…, Stats and Saved permissions, without Open, Fork or Revoke |
| Rewind ↺ | `capabilities.rewind` and the message's `rewind` IDs listed in `session_info.rewind_options`; every option waits while a turn runs (decision 9). A rewind of the conversation puts the message back in the composer unless the agent can redo it |
| Fork from here | `capabilities.fork` on a Claude or Codex chat, and the host can open the new chat; sends `fork {at_item_id}` with the message's ID; hidden on the first user message (nothing comes before it) unless `omitted_items` says earlier history exists. ACP agents copy whole sessions only, so they keep just ⋯ Fork this chat (SES-B) |
| "Undid N messages · Redo" | `capabilities.redo`, after an undo, until the next turn starts |
| `/` menu groups | Commands / Skills: `session_info.commands` of that kind; Saved prompts: templates exist. Codex's turn-bound commands wait while a turn runs |
| Codex plan card | a `plan_proposal` item; Implement plan / Keep planning need `capabilities.implement_plan`, no running turn and nothing sent after it; otherwise collapsed to a "Plan" line once something follows |
| Review… dialog and findings | `capabilities.review_targets` (⋯ Review… or `/review` sent alone); its targets come from `conversation_review_sources` (protocol 20: uncommitted totals, the recorded base, branches, this branch’s commits) on Mac, iPad and iPhone; the Mac falls back to git in the worktree when the daemon cannot say; disabled "After this turn" while a turn runs; findings parsed from a Codex agent message, else ordinary text; "Reviewing" while a turn runs whose user message carries `review` (its target gives the text; survives a reload) |
| Retry on an error notice | the turn failed, the notice belongs to it, and the host allows retry |
| `@` menu | always (mentions are text for any agent; drivers pass them in their own form) |
| Send now | `capabilities.steer` |
| Ordinary Send prefers the running turn | `capabilities.native_follow_up` |
| Remove queued message | always |
| Stop | `capabilities.interrupt` and a running turn |
| Context ring | `session_info.usage.context_used` (ring needs `context_window`) |
| Cost (header and popover row) | `capabilities.cost` and `session_info.usage.cost_usd` |
| MCP row | `session_info.mcp_servers` |
| Account row | `session_info.account` |
| Compact now | `capabilities.compact` |
| Usage-limit banner | turn failure `usage_limit` or `rate_limit.status` rejected; "Notify me" needs `resets_at_ms` |
| Subagent card | a `subagent` item; the sub-line needs `progress` |
| Hook line | a `hook` item: folded into its activity group with exit 0, its own amber line (opened) when it blocked or failed |
| Denied line | a `permission_denied` item |
| Diagnostics badge | a `file_change` with `diagnostics` of severity error; warnings and notes are listed when the edit opens |
| "Changes in this turn" | a `turn_diff` item with changes |
| Reasoning summary | a `reasoning` item with `summary` (rendered as markdown) |
| Generated image card | a `generated_image` item, read with `conversation_attachment_read` index 0 |
| MCP form card | a `question` request with `server` |
| MCP sign-in card | a request with `server` and `url` (Claude sends a question, Codex a tool request) |
| Quiet answered line | a question or MCP request this client answered, after the item newest at the time |
| Compaction divider | a `compaction` item |
| Plan panel | a todo/plan item with steps |
| Approval option buttons | the request's own options |
| Thought line expansion | reasoning text present |
| Line numbers in diffs | the card is open and `hunks` are present |
| "Open" in diff cards | the card is open and the client has an editor |
| Composer and every action (iPhone) | the device grant allows acting (Terminals only, Full) |

Per agent this gives (CHAT-1.1): Claude — everything above. Codex — everything but cost. OpenCode — attachments (vision models read them), mode and model chips, Commands, compact, cost, usage ring, and MCP rows with Sign in and Reconnect through the `opencode serve` connection (decision 6); no Send now, usage-limit banner or account row.

## Edge Cases

| Case | Behaviour |
|---|---|
| Hundreds of commands and skills (plugins) | The `/` menu shows the best 8 per group for the typed text and scrolls; typing narrows it. |
| A command and a skill with the same name | Both listed, each in its group. |
| No `/` or `@` match | The menu closes; the text stays as typed. |
| A queued message is started by the daemon while its row is visible | The row disappears and the message appears as the next turn's bubble; a late remove or Send now is ignored (`NOT_FOUND`). |
| A model change confirmed after the person picked another | Claude and ACP show the last confirmed value. Codex keeps the newest selection staged for the next turn. |
| A diff with thousands of lines | The line starts closed. After the reader opens it, "N more lines" expands the preview up to 400 lines. |
| A very long command or path in an activity row | Truncated in the middle with the full text on hover (macOS, iPad pointer, Windows) or long-press (iPhone). |
| A code block in an unknown language | Plain monospace, label shows the given language or nothing. |
| A turn with only tool items and no text | The group and its live line; no empty text block. |
| The agent speaks unprompted (CONV-016) | A turn section with no user bubble above it. |
| A subagent that never reports completion and the turn ends | The line shows its duration frozen at the turn’s end. |
| Several approvals at once | Cards stacked in arrival order; each answered alone. |
| Reopening a long chat | Opens at the bottom, following; older items load as the reader scrolls up (`omitted_items`). |
| Usage arrives before the window | Token count shown without a ring until the window arrives. |
| Reset time already passed when the banner shows | "Usage limit reached" without a time or "Notify me". |
| The window narrows while the plan panel is open | The panel turns into the chip; nothing reflows inside the transcript. |

## Sum Sheet

oneDesignEveryClient ∧ sharedSwiftViews ∧ windowsPortSameTokens ∧ fullWidthAgentTurns ∧ accessibleSpeakerLabels ∧ noSuggestionCards ∧ noHelperCopy ∧ hiddenNotDisabled ∧ clientGroupsActivity ∧ daemonTimesOnly ∧ followUnlessScrolledUp ∧ planPanelOrChip ∧ capabilityGatesEveryControl ∧ iPhoneOverDeviceSessionUnderGrants.
