# Shared agent chat (CHAT-3.1)

The chat agent views for macOS, iPad and iPhone (plan DEC-1). Like `../ChatMarkdown/`, every
file here is an explicit file reference in both Xcode projects:

| Target | Project | App sources | Tests |
|---|---|---|---|
| `purepoint-macos` | `apps/purepoint-macos/purepoint-macos.xcodeproj` | all but the `*Tests.swift` files | `AgentChatTests.swift`, `AgentChatTranscriptTests.swift` in `purepoint-macosTests` |
| `purepoint-ipad` | same project | same | the same two in `purepoint-ipadTests` |
| `PurePoint` (iPhone) | `apps/purepoint-mobile/PurePoint.xcodeproj` | same, plus `purepoint-macos/Models/Conversation.swift` in place | the same two in `PurePointTests` |

A new file must be added to all three targets (and the iPhone project's file list), or one of
the builds fails in CI.

## Files

- `AgentChatTheme.swift`: the token scale (spacing, radii, type, colors). Windows mirrors each
  token as `--pp-agent-chat-*` in `apps/purepoint-windows/ui/src/theme/tokens.css`;
  `tokens.test.ts` fails when they drift.
- `AgentChatView.swift`: the shell (header, transcript and composer slots on the chat
  background), the welcome state (logo, "What are we working on?", composer), the transcript
  column and the composer box. Hosts: `purepoint-macos/Views/Chat/AgentChatPane.swift` (macOS,
  iPad); the iPhone opens chat agents here in CHAT-5.2.
- `AgentChatTranscriptModel.swift` (CHAT-3.2, CHAT-3.3): the transcript's pure rules. Items
  become entries (user bubble, agent section, compaction divider) and blocks (text, "Thought ·
  12s", activity group, live line, command, diff and subagent cards, notice); activity summaries
  ("Read 3 files, searched 2, ran 1") and rows (verb · target · meta); durations from the
  daemon's item times ("12s", "2m 14s", "0:14"); diff rows with line numbers from hunks; banner
  derivation (usage limit, lost connection, sign-in) and the follow-while-streaming state.
- `AgentChatTranscriptViews.swift`: the views for those, the scrolling transcript that follows
  new output unless the reader scrolled up (with "Jump to latest"), the banners and "Notify me".
  Hosts pass an `AgentChatTranscriptContext` (agent name, project root, "Open" for diff cards on
  macOS only).
- `AgentConversationControls.swift`: the actions the views call (`retry()`, `compact()`, ...),
  adopted by the conversation sources in CHAT-2.5; a control whose action is missing is not drawn.
- `AgentChatItemViews.swift`: approval/question cards, until CHAT-3.4 replaces them.
- `ChatComposerInput.swift`: pure rules: Return sends, Shift/Option-Return breaks the line, an
  open `/` or `@` menu takes Return/Tab/arrows/Escape, an input method's composition owns every
  key; where a `/` (message start) or `@` (word start) completion begins and what choosing a row
  inserts.
- `ChatComposerTextView.swift`: the text input seam: `NSTextView` on macOS, `UITextView` on
  iOS (hardware-keyboard Return sends; the on-screen Return breaks the line), with
  `ChatComposerController` to apply a completion, insert text or focus.
- `ChatImagePicker.swift`: the attach seam: `NSOpenPanel` on macOS, Photos and Files on iOS.
  Hosts show it only when the agent accepts attachments (CONV-005).
- `ChatRegexHighlighter.swift`: the iPhone's code highlighter. `ChatMarkdownCodeView` takes a
  `ChatCodeHighlighter` (environment `chatCodeHighlighter`): macOS and iPad inject tree-sitter
  (`ChatCodeHighlighter.treeSitter`, `SyntaxHighlightManager.highlightRuns`). The iPhone
  project does not carry the tree-sitter grammars (five are local packages that only the macOS
  CI restructures, and `SyntaxHighlightManager` depends on the Mac app's editor theme, whose
  `Theme` collides with the iPhone's), so it injects this regex highlighter instead.

## Tests

Run the pure tests (composer keys, triggers, highlighter, tokens, transcript model) and an iOS typecheck of the
whole folder without any app build phase:

```sh
python3 apps/shared/AgentChat/check-agent-chat.py
```

CI runs this in the Mobile Swift job, and the same `AgentChatTests.swift` runs inside the
macOS and iPhone test bundles (and compiles in the iPad bundle).
