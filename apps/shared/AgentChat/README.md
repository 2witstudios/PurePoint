# Shared agent chat (CHAT-3.1–3.6)

The chat agent views for macOS, iPad and iPhone (plan DEC-1). Like `../ChatMarkdown/`, every
file here is an explicit file reference in both Xcode projects:

| Target | Project | App sources | Tests |
|---|---|---|---|
| `purepoint-macos` | `apps/purepoint-macos/purepoint-macos.xcodeproj` | all but the `*Tests.swift` files | `AgentChatTests.swift`, `AgentChatControlsTests.swift`, and `AgentChatTranscriptTests.swift` in `purepoint-macosTests` |
| `purepoint-ipad` | same project | same | all three test files in `purepoint-ipadTests` |
| `PurePoint` (iPhone) | `apps/purepoint-mobile/PurePoint.xcodeproj` | same, plus `purepoint-macos/Models/Conversation.swift` in place | all three test files in `PurePointTests` |

A new file must be added to all three targets (and the iPhone project's file list), or one of
the builds fails in CI.

## Files

- `AgentChatTheme.swift`: the token scale (spacing, radii, type, colors). Windows mirrors each
  token as `--pp-agent-chat-*` in `apps/purepoint-windows/ui/src/theme/tokens.css`;
  `tokens.test.ts` fails when they drift.
- `AgentChatView.swift`: the shell (header, transcript and composer slots on the chat
  background), the welcome state (logo, "What are we working on?", composer) and the transcript
  column.
- `AgentChatScreen.swift`: the whole screen. `AgentChatScreen(controls:…)` takes any
  `AgentConversationControls` (the iPhone); `AgentChatScreenContent` takes the snapshot and an
  `AgentChatActions` (macOS and iPad: `purepoint-macos/Views/Chat/AgentChatPane.swift`). It lays
  out the header, the host's transcript with the plan panel beside it when the window is at least
  1040 wide (`AgentChatLayout`), and the composer. A nil action hides its control like a missing
  capability.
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
- `AgentChatHeaderModel.swift` / `AgentChatHeaderBar.swift` (CHAT-3.5): title and subtitle,
  status pill (Ready, "Working · m:ss" from the daemon's turn start, Waiting for you, Failed),
  context ring and usage popover ("76k of 200k", Input/Cached/Output/Cost, Model, MCP, Account,
  Compact now), cost (only with `capabilities.cost`), overflow menu, and the plan panel (a header
  button that opens it in a popover, or a sheet on iPhone, when the window is narrow).
- `AgentChatComposerModel.swift` / `AgentChatComposerBox.swift` (CHAT-3.6): the `/` menu
  (Commands with `agent` kind folded in, Skills, Saved prompts; best 8 per group), the `@` file
  menu, mentions (sent only while their `@path` is still in the text), attachment chips that
  upload at once, mode and model chips, queue chips (Send now, remove), Send/Stop, Escape to stop
  when the composer is empty.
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
- `ChatRegexHighlighter.swift`: the iPhone's code highlighter. `ChatMarkdownCodeView` takes a
  `ChatCodeHighlighter` (environment `chatCodeHighlighter`): macOS and iPad inject tree-sitter
  (`ChatCodeHighlighter.treeSitter`, `SyntaxHighlightManager.highlightRuns`). The iPhone
  project does not carry the tree-sitter grammars (five are local packages that only the macOS
  CI restructures, and `SyntaxHighlightManager` depends on the Mac app's editor theme, whose
  `Theme` collides with the iPhone's), so it injects this regex highlighter instead.

## Tests

Run the shared chat tests and typecheck the views for macOS and the iOS simulator without
app build phases.

```sh
python3 apps/shared/AgentChat/check-agent-chat.py
```

CI runs this in the Mobile Swift job, and the three XCTest files are also registered in
the macOS, iPad and iPhone test bundles.
