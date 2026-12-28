# Shared agent chat (CHAT-3.1–3.6)

The chat agent views for macOS, iPad and iPhone (plan DEC-1). Like `../ChatMarkdown/`, every
file here is an explicit file reference in both Xcode projects:

| Target | Project | App sources | Tests |
|---|---|---|---|
| `purepoint-macos` | `apps/purepoint-macos/purepoint-macos.xcodeproj` | all but the `*Tests.swift` files | `AgentChatTests.swift`, `AgentChatControlsTests.swift`, `AgentChatTranscriptTests.swift`, `AgentChatTriggersTests.swift` and `AgentChatComputerTests.swift` in `purepoint-macosTests` |
| `purepoint-ipad` | same project | same | all five test files in `purepoint-ipadTests` |
| `PurePoint` (iPhone) | `apps/purepoint-mobile/PurePoint.xcodeproj` | same, plus `purepoint-macos/Models/Conversation.swift` in place | all five test files in `PurePointTests` |

A new file must be added to all three targets (and the iPhone project's file list), or one of
the builds fails in CI.

## Files

- `AgentChatTheme.swift`: the token scale (spacing, radii, type, colors). Windows mirrors each
  token as `--pp-agent-chat-*` in `apps/purepoint-windows/ui/src/theme/tokens.css`;
  `tokens.test.ts` fails when they drift.
- `AgentChatView.swift`: the shell (header, transcript and composer slots on the chat
  background), the welcome state (logo, "What are we working on?", composer) and the transcript
  column.
- `AgentChatScreen.swift`: the whole screen. The macOS, iPad and iPhone hosts supply
  `AgentConversationControls` and their transcript content. The screen lays out the header,
  transcript and composer. On iPhone, the plan opens from the header. On larger Apple hosts,
  the plan can sit beside the transcript when the window is at least 1040 wide (`AgentChatLayout`).
- `AgentChatTranscriptModel.swift` / `AgentChatTranscriptViews.swift` (CHAT-3.2–3.3):
  user and agent messages, reasoning and activity groups, diffs, commands, subagents,
  notices and compaction. The transcript follows live output and offers Jump to latest
  when the reader scrolls away. Hosts supply the project context and macOS editor action.
  The banner model handles usage limits, connection failures and sign-in.
- `AgentChatApprovalModel.swift` / `AgentChatApprovalCards.swift` (CHAT-3.4): command, edit,
  question, plan and other approval cards. Labels come from the option kinds (`allow_once` →
  "Allow", "Apply" or "Start building"; `allow_session` on an edit → "Apply all edits this
  session"; `deny`/`cancel` → "Deny" or "Keep planning"); the agent's own label is kept when it
  is specific ("Always allow cargo test"). One accent button per card; Deny is always there.
  Questions show one per page (`AgentChatQuestionCard`): header, "n of m" and progress bars,
  numbered option rows, "Something else…" (masked for a secret), and Skip / Back / Next or
  Answer. An MCP form pages through its fields the same way, with Decline / Cancel and Send.
- `AgentChatHeaderModel.swift` / `AgentChatHeaderBar.swift` (CHAT-3.5): title and subtitle,
  status pill (Ready, "Working · m:ss" from the daemon's turn start, Waiting for you, Failed),
  usage popover ("76k of 200k", Input/Cached/Output/Cost, Model, MCP, Account, Compact now), cost
  (only with `capabilities.cost`), and the plan panel (a header button that opens it in a popover,
  or a sheet on iPhone, when the window is narrow). The row never wraps: `AgentChatHeaderTier`
  (full ≥600, compact <600, tight <440, minimal <320, by the header's own width) shortens the
  status, Limit, plan and shells chips and moves cost, plan and shells into ⋯
  (`AgentChatHeaderOverflow`). The bottom border is the context line (`AgentChatContextLine`):
  the share of the window in use, with a red mark at `usage.compact_at` when the agent reports
  it, never estimated. While the agent compacts, `AgentChatCompactionRow` replaces the typing
  dots; the divider shows `CompactionStats` (`AgentChatCompactionText`).
- Triggers: `TriggerTypes.swift` is the daemon's wire shapes and `AgentChatTriggersModel.swift` the
  words and the Add and Edit rules; the status words are checked against
  `crates/pu-core/tests/fixtures/triggers/rows.json`, which every app reads. `AgentChatTriggers.swift`
  is one chat's store: status brings the counts, and the list is read while the panel
  (`AgentChatTriggersViews.swift`) is open. `CommitChecksModel.swift` is a project's commit checks.
  Settings › Agents › Triggers uses the same fields and rows. Pull request events are behind
  `TriggerCatalog.hasPullRequestEvents`.
- `AgentChatComputer.swift` (HAND-5.7): how much the chat's agent may do with the apps on its
  computer, and which it uses now. The host asks its daemon and hands it to the header through
  `\.agentChatComputer`; `AgentChatLevelPanel` and `AgentChatInUseLine` show it.
- `AgentChatSessionViews.swift` (CLI parity, round 1, `docs/design/mockups/cli-parity/cp02`):
  the header's ⋯ menu (Sessions…, Fork this chat, Rename…, Stats, Saved permissions; Review…
  waits for the round-2 picker), the background shells chip, and the Usage popover's Limits,
  context breakdown and MCP rows with Reconnect / Sign in. The header model also derives the
  status pill's activity states ("Retrying 2/5 · 0:08", "Overloaded · retry in 8s",
  "Compacting · 0:21") and the "Limit 86%" chip. Open and Fork call the host's `openAgent`
  (macOS and iPad: a new tab after this one in the same pane); without it they are hidden.
- `AgentChatComposerModel.swift` / `AgentChatComposerBox.swift` (CHAT-3.6): the `/` menu
  (Commands with `agent` kind folded in, Skills, Saved prompts; best 8 per group), the `@` file
  menu, mentions (sent only while their `@path` is still in the text), attachment chips that
  upload at once, mode, model and effort chips, the ⚙ Options popover (`session.settings`: a
  menu, segmented choice or switch per setting), queue chips (Send now, remove), Send/Stop,
  Escape to stop when the composer is empty. Shift+Tab steps the mode through
  `session.mode_cycle` (refused while a Codex turn runs); Control+Shift+Tab leaves the composer.
- Rewind (`AgentChatTranscriptModel.swift`, `AgentChatTranscriptViews.swift`): a ↺ on hover or
  focus of a user message whose `rewind` IDs match `session.rewind_options`, and the "Undid N
  messages · Redo" row after an undo the agent can redo. Hosts pass `AgentChatRewindActions` in
  the transcript context.
- `ChatFuzzyMatch.swift`: the command palette's ranking (name prefix, name, text, letters in
  order), shared by `CommandPalettePanel` and the composer menus.
- `AgentConversationControls.swift`: what the shared views drive (CHAT-2.5's action names plus
  upload, `@` files and saved prompts): `AgentConversation` on macOS and iPad, `PhoneConversation`
  on iPhone. `canAct` false (iPhone View only) hides the composer and approval controls.
- `ChatComposerInput.swift`: pure rules: Return sends, Shift/Option-Return breaks the line, an
  open `/` or `@` menu takes Return/Tab/arrows/Escape, an input method's composition owns every
  key; where a `/` (message start) or `@` (word start) completion begins and what choosing a row
  inserts.
- `ChatComposerTextView.swift`: the text input seam: `NSTextView` on macOS, `UITextView` on
  iOS (hardware-keyboard Return sends; the on-screen Return breaks the line), with
  `ChatComposerController` to apply a completion, insert text or focus. It draws mention
  chips, hands pasted and dropped images to the composer, and passes Escape to the host.
- `ChatImagePicker.swift`: the attach seam: `NSOpenPanel` on macOS, Photos and Files on iOS.
  Hosts show it only when the agent accepts attachments (CONV-005).
- Apple chat hosts use `ChatCodeHighlighter.treeSitter` with the editor's pinned grammars
  and queries. The shared source checks can run with the regex highlighter independently
  of the Xcode package graph.

## Tests

Run the shared chat tests and typecheck the views for macOS and the iOS simulator without
app build phases.

```sh
python3 apps/shared/AgentChat/check-agent-chat.py
```

CI runs this in the Mobile Swift job, and the three XCTest files are also registered in
the macOS, iPad and iPhone test bundles.
