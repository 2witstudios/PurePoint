# Design notes — CLI parity · v1

Design canvases for the CLI-parity work in the shared agent chat: `apps/shared/AgentChat` on macOS, iPad and iPhone, and the Windows React port. They're for review before any UI code is written. The scope is `docs/research/cli-parity-audits/checklist.md` and the brief is `docs/design/cli-parity-brief.md`. **Round 1** items match what the user agreed. **Round 2** items are proposals for review. Each canvas tags its items *Round 1 · agreed* or *proposal*.

## Pages

| Page | What it covers |
|---|---|
| [CP01 — Composer, effort, options and Shift+Tab](/dashboard/nmyzsuuo4kc1u4y2e9vsndft/uqv0b7tzznuhaonfgos9lzzd) | Chip row, effort menu and clamping, ⚙ Options per harness, Shift+Tab (with the Codex refusal), the `/` menu with Codex equivalents |
| [CP02 — Header, status, limits, usage and ⋯ menu](/dashboard/nmyzsuuo4kc1u4y2e9vsndft/khq1cnnggdnzqsf1eby61wvi) | Pill states, the Limit chip, the Usage popover, the shells chip, the ⋯ menu, Sessions, OpenCode Stats and Saved permissions |
| [CP03 — Transcript items, rewind and questions](/dashboard/nmyzsuuo4kc1u4y2e9vsndft/psvuaah38hm9spnvdoeyolc8) | Rewind per harness, OpenCode undo/redo, subagents, hooks, denials, diagnostics, reasoning summary, web search, images, turn changes, provider errors, MCP questions, the OpenCode question |
| [CP04 — Codex plan and review](/dashboard/nmyzsuuo4kc1u4y2e9vsndft/uia7bv07gvhavwur2he58i6l) | The Plan card with Implement plan and Keep planning, the Review… picker, review findings |
| [CP05 — iPhone adaptations](/dashboard/nmyzsuuo4kc1u4y2e9vsndft/mysgcpidksp8xjgqp26s6k4p) | Sheets, the action sheet, the scrolling chip row, long-press rewind, Shift+Tab on a hardware keyboard |

Every canvas has a harness switcher (Claude Code / Codex / OpenCode) where the content differs, and a Light/Dark toggle. Dark is the design's base. Light uses the app's light theme on the same scale (REQ-CHATUI-059). The menus, popovers, keyboard paths and timers on the canvases all work. A caption at the bottom right shows what the screen-reader live region announces.

Visual source: the approved agent-chat artboards (`docs/design/mockups/agent-chat/*.dc.html`), including the 2026-12-02 inline-tools decision: borderless leading-edge lines, with cards only for approvals, questions and plans. Colours, radii and type sizes are the `--pp-agent-chat-*` tokens (`AgentChatTheme.swift`, `tokens.css`). The HTML sources are in git under `docs/design/mockups/cli-parity/` on `pu/cli-design`. `build.py` inlines `base.css` and `base.js` into each canvas, and `publish.sh` writes a canvas and checks that the readback is byte-identical.

## Decisions

### Composer (CP01) — round 1, as agreed

- **Chip row:** `[+] [Mode ▾] [Model ▾] [Effort ▾] [⚙]`, then Send or Stop. Every chip follows the capability gate. A control that doesn't apply is **hidden, not disabled**:
  - The Effort chip is hidden when the model has no effort levels.
  - The ⚙ chip is hidden when the harness reports no options. OpenCode has no ⚙ chip, because its agent, model and thought level already have chips.
  - The Fast mode and Speed rows are hidden on models without a fast tier.
- **Effort follows the model** (EFF-D). Each harness handles a model change differently, and the canvas demonstrates all three:
  - **Claude** clamps effort itself. After `set_model`, PurePoint re-reads `get_settings.applied.effort` and shows what Claude applied; it never clamps on the client. Opus 5.5 at Extra high, switched to Opus 4.6, shows High. Haiku 4.5 hides the chip. Switching to Haiku 5.5 brings Extra high back, because Claude restores it.
  - **Codex** clamps the staged selection to the highest level the new model has: Ultra on GPT-6.2-Sol becomes Max on GPT-6-Luna. The clamped value stays when you switch back.
  - **OpenCode** re-reports its `thought_level` option. If the old value isn't offered, the chip reads OpenCode's *Default*.
  - When a model change moves or hides the effort, the change is announced: "Model: Opus 4.6. Effort: High" or "Model: Haiku 4.5. Effort unavailable".
- **Levels shown are the harness's own:**
  - Claude: Low · Medium · High · Extra high · Max (Opus 4.6 and Sonnet 4.6 have no Extra high).
  - Codex: Low … Ultra (GPT-6-Luna and GPT-5.6-Luna stop at Max).
  - OpenCode: its option names, including *Default* and *Xhigh*.
- **⚙ Options** is one popover of labelled rows. Changes apply from the next turn and never affect a running turn.
  - **Claude:** Output style (Default · Proactive · Concise · Explanatory · Learning) and Fast mode.
  - **Codex:** Sandbox (Read only · Workspace write · Full access), Speed (Standard · Fast) and Reasoning summary (Auto · Concise · Detailed · None).
- **Shift+Tab** (KEY-A) works only with the composer focused and no `/` or `@` menu open, and it works with text typed. It steps to the next mode in the harness's native order. The mode chip flashes accent for 0.7 s and the live region announces "Mode: Plan".
  - **Claude:** Ask first → Accept edits → Plan → Bypass permissions (only if the chat was launched with it) → Auto (only if Claude reports it available) → back to the start. The canvas has toggles for both conditions.
  - **Codex:** Plan ⇄ the current non-Plan mode (Ask first or Auto). While a turn runs, the switch is refused: the chip is dimmed, Shift+Tab shakes it, and the announcement is "Mode can’t change while Codex is working". Picking a mode from the dimmed chip's menu is refused the same way.
  - **OpenCode:** the next primary agent (Build → Plan → custom agents such as *Reviewer*). Subagents and hidden agents are never included.
  - The Mode menu header shows the ⇧⇥ shortcut, as a native menu would.
- **Mode labels:** the chip keeps PurePoint's existing labels from the Copy table. Claude's and Codex's *Default* mode is shown as **Ask first**. The announcement uses the same label as the chip.

### `/` menu — Codex equivalents (CP01) — proposal

- Codex's commands that PurePoint supports are listed in Codex's own order, with Codex's own descriptions.
- A trailing muted column says what each command does in PurePoint. Most open the matching control instead of being sent:
  - `/model` opens the Model chip, `/fast` toggles Speed, `/plan` switches mode.
  - `/review` opens Review…, `/resume` opens Sessions…, `/status` and `/mcp` open Usage, and `/ps` and `/stop` act on the shells chip.
  - `/init` and `/goal` are sent to Codex.
- Commands Codex refuses during a turn (`/review`, `/compact`, `/plan`, `/fork`, `/init`, `/resume`, `/new`) are dimmed with "after this turn" while one runs.
- TUI-only commands are not listed: `/vim`, `/theme`, `/logout`, `/keymap`, `/pets` and the like.

### Header, status, limits and usage (CP02) — round 1, as agreed

- **Status pill states:**
  - Ready.
  - Working · 0:48, ticking.
  - **Retrying 2/5 · 0:08** in amber. The source is Claude `system/api_retry`, Codex `error {willRetry:true}` "Reconnecting… n/N", or OpenCode `_meta["opencode/retry"]`.
  - **Overloaded · retry in 8s** in amber, counting down (529). Codex retries 500 and 503 silently, so it never shows this state.
  - **Compacting · 0:21** in accent.
  - Waiting for you, when an approval or question is open.
  - **Failed** in red. The red notice row in the transcript says why.
- **Limit chip:** an amber "Limit 86%" chip sits to the left of Usage once any window reaches its warning: Claude `allowed_warning`, or for Codex 90% or more of either window. Clicking it opens Usage with focus on Limits. OpenCode has no chip because it reports no limits.
- **Usage popover:**
  - The context ring.
  - **Claude:** the context breakdown from `get_context_usage` as a stacked bar with categories. The autocompact buffer is hatched and free space is empty.
  - Input / Cached / Output, plus Reasoning (Codex) and Cost (Claude and OpenCode).
  - **OpenCode:** "This chat" and "Session totals" (input, output, reasoning, cache read/write, cost).
  - **Limits:** one bar per window, 5-hour and Weekly, with % and reset time. The bar turns amber at the warning level.
  - Model.
  - **MCP rows:** Connected; "Needs sign-in" with **Sign in**; "Failed" with **Reconnect**.
  - Account.
  - Compact now.
- **Shells chip:** "2 shells" appears while Claude has background Bash tasks. Its popover lists them, each with **Stop**. A row leaves only when Claude's task list changes, because `stop_task` success alone proves nothing. The chip hides at zero. Codex (experimental) and OpenCode report no shells, so there's no chip.
- **⋯ menu:** Sessions…, Fork this chat, Rename…; Codex adds Review…; OpenCode adds Stats and Saved permissions. Share is not shown, because OpenCode 2.1.3 removed it.
  - **Sessions…** rows show the title and age, newest first, with a **Current** tag on this chat (which has no Open). **Open** and **Fork** each create a new chat tab in the same worktree.
  - **Rename…** is one small popover for every harness.
  - **Stats** covers this project over the last 30 days and is read when opened.
  - **Saved permissions** lists rules (`shell cargo test *`, `edit docs/**`…), each with **Revoke**. OpenCode asks again on the next turn.

### Transcript (CP03)

- **Rewind** (round 1, as agreed). A ↺ button appears on hover or keyboard focus of a user message. Its menu is headed "Rewind to before this message", and each option has a one-line description:
  - **Claude:** "Restore files" (files Claude edited go back to before this message; the conversation stays; Bash changes and files outside the project aren't tracked) and "Rewind conversation" (Claude forgets this message and everything after it; files aren't changed; the message goes back into the composer).
  - **Codex:** "Rewind chat" (removes this message and the turns after it; files aren't changed).
  - **OpenCode:** "Undo to here" (undoes these messages and their tracked file changes; you can redo). Afterwards an **"Undid 3 messages · Redo"** row appears. Undo and Redo are disabled while a turn runs, and redo is possible until the next prompt.
- Everything else on this page is a **proposal** in the quiet inline-line style: borderless leading-edge lines that open in place. Only questions and sign-in links are cards, and they carry the logo.
  - **Subagent:** live line "Explore agent, map the browser code, 0:42" with a sub-line of tokens · tool uses · last tool, all ticking. When finished, the time freezes and the line opens to its steps and result.
  - **Hook rows:** "Hook PreToolUse:Bash · exit 0" opens to stdout. A blocking hook (exit 2) is amber and shows stderr. A running hook ticks.
  - **Permission denied:** "Denied Bash · touch target/.daemon.lock" names the rule, or says you denied it.
  - **Diagnostics:** the edit line keeps its +/− counts and adds a red **"2 errors"** badge (or amber "1 warning"). The badge opens the diff with the diagnostics under it (line:col, message, code). OpenCode 2.1.3 sends no diagnostics, so the badge appears only for harnesses and versions that report them.
  - **Codex reasoning summary:** the Thought line opens to the summary paragraphs.
  - **Web search:** a list of results, each a title plus domain as a link.
  - **Generated image:** a card with the image. Click to enlarge, with the revised prompt; Esc closes.
  - **"Changes in this turn · 3 files +42 −9"** (Codex) opens to one diff per file.
  - **Provider errors:** red notice rows with the provider's message verbatim and Retry.
  - **MCP question (elicitation):** a form card with the server's fields and **Send / Decline / Cancel**. Once answered, it folds into one quiet line. **URL mode:** a sign-in card with "Open sign-in page" and then "Waiting for sign-in…".
  - **OpenCode question card:** choices, "Something else…" and Answer, as in the approved question card.

### Codex plan and review (CP04) — proposal

- **Plan card:** a Plan-mode turn ends in the approved plan card (REQ-CHATUI-027) with **Implement plan** and **Keep planning**.
  - **Implement plan** does what Codex's TUI does for "Yes, implement this plan". The mode chip returns to the mode used before Plan, with the announcement "Mode: Ask first". PurePoint sends the literal user message "Implement the plan." with `collaborationMode: default`, and a turn starts (Working pill). The card stays in the transcript without its buttons.
  - **Keep planning** sends nothing, stays in Plan and focuses the composer.
- **Review… picker:** opens from ⋯ › Review… or from `/review` + Enter. It's a dialog with four targets:
  - Uncommitted changes, with file and +/− counts.
  - **Against base branch:** the default, preselected with the worktree's recorded base ("pu/driver-gaps (recorded base)"); other branches are in the menu.
  - **A commit:** a searchable list of recent commits on this branch (sha, title, age; ↑/↓/Enter).
  - Custom instructions.
  - **Start review** is disabled with "After this turn" while a turn runs, because Codex refuses `/review` during a task.
- **Review result:**
  - While it runs, the line reads "Reviewing changes against 'pu/driver-gaps'".
  - Then "Review · 4 findings" and the overall explanation.
  - **Findings** are structured rows: a priority badge (P0 red, P1 amber, P2 blue, P3 grey), the title and `file:lines`. The body opens in place and its file:lines link opens the file at that line. They're parsed from Codex's `- [P1] title — path:a-b` text, shown under a "Parsed from Codex's result" disclosure. Text that can't be parsed falls back to ordinary agent text.

### iPhone (CP05) — proposal

- **Composer:** only the chip row scrolls sideways, under an edge fade; attach and Send stay fixed.
- **Shift+Tab:** works only with a hardware keyboard, with the same rules, flash and announcements. With the software keyboard, the Mode chip is the way.
- **Sheets:** popovers become bottom sheets with a grabber, medium and large heights, and Done. This covers Mode, Model, Effort, Options, Usage (opens large), Sessions, Review, Stats and Saved permissions.
- **⋯ / More:** an action sheet. A context header (workspace, status, context, cost) sits above two groups:
  - Sessions…, Fork this chat, Rename…, Review… (Codex), Stats / Saved permissions (OpenCode), Usage.
  - New Tab, Split Below, New Agent, and Stop Agent in red.
  - Cancel sits at the bottom. Rename… is an alert with a text field.
- **Rewind:** long-press a user bubble (0.5 s, or Enter/Space with a keyboard). The menu shows Copy, then the harness's rewind options with their descriptions.
- **The context line** under the compact header opens Usage.
- **iPad:** keeps popovers in regular width and uses sheets in compact width and Slide Over.
- **View-only access:** chips and action controls are hidden. Sessions, Usage and Stats stay readable.

## Open questions for the user (round 2)

1. **Codex Flex speed.** Codex always allows `flex`, but this account couldn't verify that the backend accepts it, and the model catalog lists only Fast (priority). Should Speed show only what the model's `serviceTiers` lists (Standard · Fast), or add Flex too? *Recommendation:* catalog only.
2. **Claude fast mode when the account can't use it.** Claude can accept the opt-in and still report `fast_mode_disabled_reason: extra_usage_disabled`. Should the toggle stay on and quietly report Standard, or show a short "Unavailable" state? The no-helper-copy rule argues for a one-word state label.
3. **Showing ⇧⇥ in the Mode menu header.** This is a native-menu convention rather than helper copy. Keep it?
4. **The "→ control" column in the Codex `/` menu.** Keep it, or show only the name and Codex's description, as the other groups do?

5. **Codex limit warning.** The Codex chip appears at 90% or more of either window, the driver's rule, while Claude's follows the provider's `allowed_warning`. Is 90% right?
6. **OpenCode MCP rows.** chat-ui.md says OpenCode has no MCP row, but OC-K adds sign-in through the server API. The draft shows OpenCode MCP rows with Sign in only. Agree?
7. **Stats range:** this project over the last 30 days (as drawn), or all time?
8. **Stopping a long-running shell:** stop immediately (as drawn), or confirm first?
9. **Disabling rewind during a turn.** Should Claude's rewind and Codex's rewind also be disabled while a turn runs? The brief specifies this only for OpenCode.
10. **A third Claude option,** "Restore files and conversation", as in Claude's own app? The brief keeps the two separate.
11. **Declined or cancelled MCP questions:** leave a quiet line in the transcript (as drawn), or disappear?
12. **Hook rows with exit 0:** show them (as drawn), or hide them to reduce noise?
13. **Warnings-only diagnostics:** show a badge for warnings alone, or only for errors?
14. **The Plan card after Implement:** stay with its buttons removed (as drawn), or collapse to a "Plan" line?
15. **The commit list in Review…:** this branch's commits (as drawn), or every branch's?
16. **The pill during a review:** "Working" or "Reviewing"?
17. **Review… during a turn:** disabled "After this turn" (as drawn), or queue the review?
18. **Rewind on iPhone:** long-press only (as drawn), or also a visible ↺ button? Long-press is hard to discover.
19. **OpenCode undo during a turn on iPhone:** a disabled item with its reason, or hide it?
20. **Usage sheet height on iPhone:** open at large (as drawn) or medium?

## Keyboard map

| Where | Key | Does |
|---|---|---|
| Composer (focused, no menu open) | ⇧⇥ Shift+Tab | Next mode in the harness's order. Refused for Codex while a turn runs. |
| Composer | ⌃⇧⇥ Ctrl+Shift+Tab (macOS, iPad) | Moves focus back out of the composer to the previous control |
| Composer (Windows) | Esc, then ⇧⇥ | Moves focus back out of the composer. Esc alone keeps its existing meanings: it closes a menu, or stops the turn when the composer is empty. |
| Composer | Enter / Shift+Enter | Sends / adds a new line (unchanged) |
| `/` and `@` menus | ↑ / ↓, Enter or Tab, Esc | Move / choose / close. ⇧⇥ does nothing while a menu is open. |
| Any chip, ⋯, Usage or shells chip | Enter, Space or ↓ | Opens its menu or popover with the current item focused |
| Menus | ↑ / ↓, Home / End, Enter, Esc | Move, jump, choose, then close and return focus to the trigger |
| User message (hover or focus) | Tab to the message, then Enter on ↺ | Opens the rewind menu. On iPhone: long-press, or Enter/Space with a keyboard. |
| Review… dialog | ↑ / ↓ in the target group, Tab to fields, ↑ / ↓ / Enter in the commit list, Esc | Picks a target / a commit / closes |
| Findings, tool lines, badges | Enter or Space | Opens or closes in place |
| Sheets (iPhone) | Esc with a hardware keyboard | Closes, like Done |
| Options popover | Tab between rows, ← / → within a segmented row, Space for toggles, Esc | Each change applies to the next turn |

## Accessibility labels (Copy table additions)

| Where | Text or label |
|---|---|
| Mode chip | label "Mode: {mode}" · announces "Mode: {mode}" on change · refusal: "Mode can’t change while Codex is working" |
| Effort chip | label "Effort: {level}" · menu title "Effort · {model}" · announces "Effort: {level}" and "Model: {model}. Effort: {level}" / "Model: {model}. Effort unavailable" |
| Model chip | label "Model: {model}" |
| Options chip | label "Options" (icon only) · popover title "Options" |
| Options rows | "Output style" · "Fast mode" (switch) · "Sandbox": "Read only" / "Workspace write" / "Full access" · "Speed": "Standard" / "Fast" · "Reasoning summary": "Auto" / "Concise" / "Detailed" / "None" · each change announced as "{row}: {value}" |
| `/` menu (Codex) | trailing state "after this turn" on commands refused during a turn |
| Leaving the composer | announces "Left the message box" |
| Status pill | "Status: Ready" · "Status: Working" · "Status: Retrying, attempt 2 of 5" · "Status: Overloaded, retrying" · "Status: Compacting" · "Status: Waiting for you" · "Status: Failed" |
| Limit chip | visible "Limit 86%" · label "Usage limit 86 percent used. Show limits" |
| Shells chip and popover | visible "2 shells" · label "2 background shells running" · title "Background shells" · "Running · 12 min" · "Stop {command}" · announces "Stopped {command}" |
| Usage popover | "Context" · "Limits" · "5-hour" · "Weekly" · "Resets 4:00 PM" · "Reasoning" · "This chat" · "Session totals" · meters "5-hour limit" / "Weekly limit" · stacked bar "Context: System prompt 3.1k, …, free 91k" |
| MCP rows | "Connected" · "Needs sign-in" · "Failed" · "Connecting…" · "Sign in to {server}" · "Reconnect {server}" |
| ⋯ menu | label "More options" · "Sessions…" · "Fork this chat" · "Rename…" · "Review…" · "Stats" · "Saved permissions" |
| Sessions | "Sessions" · "Current" · "Open {title}" · "Fork {title}" · announces "Opened “{title}” in a new tab" / "Forked “{title}” into a new tab" |
| Rename | "Rename" · field "Chat name" · "Cancel" · "Rename" · announces "Renamed to “{name}”" |
| Stats | "Stats · {project} · last 30 days" · "Sessions" · "Subagents" · "Prompts" · "Steps" · "Tokens" · "Tools" · "Activity" |
| Saved permissions | "Saved permissions · {project}" · "Revoke {action} {rule}" · announces "Revoked {action} {rule}. OpenCode will ask again" |
| ↺ on a user message | label "Rewind options for this message" · menu "Rewind to before this message" · "Restore files" · "Rewind conversation" · "Rewind chat" · "Undo to here" (each with its description) |
| Undo row | "Undid N messages" · "Redo" · announces "Undid N messages" / "Redone. Messages and file changes restored" |
| Subagent line | "{name}, {task}, running" · finished "{name} finished, 2 minutes 14 seconds" |
| Hook and denial rows | "Hook {event}:{tool} · exit {n}" · "Denied {tool} · {target}" |
| Diagnostics badge | "2 errors after this edit. Show" · list "2 errors in {file}" · "1 warning after this edit" |
| Generated image | "Generated image: {revised prompt}. Enlarge" · dialog "Generated image" · "Close image" |
| Web search | a list of links named by their titles |
| Changes in this turn | "Changes in this turn · {n} files +{a} −{b}" |
| Provider error | role alert with the provider's message · "Retry" |
| MCP question | card named by its message · the server's field labels · "Send" · "Decline" · "Cancel" · URL mode "Open sign-in page" · "Waiting for sign-in in your browser…" · "Open again" |
| Plan card | "Plan" · "Implement plan" · "Keep planning" |
| Review dialog | title "Review" · group "Review target": "Uncommitted changes" / "Against base branch" / "A commit" / "Custom instructions" · "Base branch" · "{branch} (recorded base)" · combobox "Search commits" · listbox "Recent commits" · "No matching commits" · "Review instructions" · "Cancel" · "Start review" · "After this turn" |
| Review result | status "Reviewing {target}" · "Review" · "{n} findings" · announces "Review finished, {n} findings" · finding "P{n}, {title}, {file} line {start}" · disclosure "Parsed from Codex’s result" |
| iPhone header and chips | "Back" · "More" · centred label read in full "Project {p}, branch {b}, machine {m}" · group "Chat settings" |
| iPhone sheets | dialog named by its title · grabber "Resize sheet" · "Done" |
| iPhone message actions | bubble "Your message: {text}. Actions available" · dialog "Message actions" · "Copy" · the harness's rewind items |
