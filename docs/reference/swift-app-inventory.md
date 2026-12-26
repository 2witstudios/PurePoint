# Swift App Inventory

> **Out of date.** This inventory covers 121 of the 256 Swift files in `apps/purepoint-macos/purepoint-macos/` (at `b275081`). For the complete file list, with each file's Windows counterpart, see the [Windows parity matrix](windows-parity-matrix.md), which `scripts/check-parity-matrix.mjs` keeps in step with the source.

Source map of the macOS desktop app (`apps/purepoint-macos/purepoint-macos/`).

## App Lifecycle

| File | Purpose |
|---|---|
| purepoint_macosApp.swift | SwiftUI app entry point — creates AppState + TerminalViewCache, injects via .environment() |
| ContentView.swift | Root content view (sidebar + detail layout) |

## Models

| File | Purpose |
|---|---|
| AgentStatus.swift | 3-state enum (Streaming, Waiting, Broken) — normalizes legacy values, derives nsColor/isAlive from `normalized` |
| AgentVariant.swift | Struct with Kind enum (.agent, .terminal, .worktree) — static properties for built-in variants (Claude, Codex, etc.) with icon/subtitle |
| Definitions.swift | SavedPrompt, AgentDefinition, SwarmDefinition — what the Agents & skills page holds besides skills and presets |
| OwnTools.swift | The person's own tools: the daemon's words, what a row and a page say, and the draft of a changed one (pure) |
| LibraryList.swift | The Agents & skills page's list: sections, groups, rows and Find (pure) |
| ChatMessage.swift | ChatMessage, ContentBlock, ToolUseStatus, PulseEvent, PulseSummary |
| CommandPaletteItem.swift | Enum: .builtIn(AgentVariant), .agentDef(AgentDefinition), .swarm(SwarmDefinition), .files, .file(PaletteFileEntry) — palette items with displayName/icon |
| ContentBlockSplitter.swift | Parse streamed content into code blocks, text, tool calls |
| Conversation.swift | Multi-agent session metadata (sessionId, AgentSource, title, projectPath, gitBranch, timestamps) — supports Claude, Codex, OpenCode |
| DiffModel.swift | Git diff representation |
| KeyBinding.swift | HotkeyAction enum (17 actions), HotkeyCategory (4 categories), KeyBinding, KeyModifier, SpecialKey |
| ManifestModel.swift | Manifest JSON decoding (mirrors pu-core Rust types) |
| PRModel.swift | Pull request data |
| SidebarItem.swift | SidebarNavItem enum (.dashboard, .agents), SidebarSelection enum (nav/workspace/worktree/project — deliberately no agent case), SidebarNode class (NSOutlineView wrapper) |
| StreamEvent.swift | Daemon stream events (assistant, contentBlockDelta, toolResult, result, error) |
| TriggerItem.swift | TriggerEvent enum (agentIdle, preCommit, prePush), TriggerItem struct |
| Workspace.swift | Workspace value type (one sidebar row = one pane layout: geometry-only split tree + per-pane tab stacks), Pane, Surface/SurfaceContent, WorkspaceContainer, and WorkspaceReconciler — the pure, total function mapping (stored layout, manifest) to the canonical workspace list |
| WorkspaceModel.swift | Worktree/agent view models (WorktreeModel, AgentModel) |

## State

| File | Purpose |
|---|---|
| AgentConfigState.swift | Per-agent configuration loading, launch args management via daemon |
| DefinitionsState.swift | Saved prompts, agents and swarms: load, save, delete, start |
| ToolsState.swift | The person's own tools on every machine: lists that follow, changes and sign-ins |
| LibraryState.swift | The Agents & skills page: its lists, selected item and unsaved edits |
| DefinitionSession.swift | One edited prompt, agent, swarm or preset, and its text |
| AppState.swift | @Observable @MainActor — multi-project container with projects array, pendingSelectAgentId/pendingSelectWorkspaceId/pendingSelectWorktreeId, activeProjectRoot, sidebar selection, daemon error |
| PointGuardCleanup.swift | Deletes, at launch, what Point Guard saved on this device before it was removed |
| AgentConversation.swift | One chat agent's conversation (`ConversationSnapshot` subscription, draft, send, interrupt, answers) |
| AgentConversation+Composer.swift | The composer's uploads (`attach_file`), `@` files (`FileIndex`) and saved prompts for a chat agent's workspace |
| DiffState.swift | Diff viewing state |
| WorkspaceRegistry.swift | @Observable — the canonical workspace list per project. Reconciles the manifest against the stored layout so every agent occupies exactly one tab, of one pane, of exactly one workspace; the sidebar renders these and nothing else |
| KeyBindingState.swift | Hotkey-to-key mappings, delegates to HotkeyMonitor |
| ProjectState.swift | @Observable @MainActor — per-project: rootAgents, worktrees, manifest watcher, weak refs to registry/appState |
| SessionListState.swift | Session list grouping and search (legacy chat, unused by the app) |
| SettingsState.swift | User preferences: appearance, font sizes, agent naming |
| SpawnTargetResolver.swift | Resolves spawn targets for command palette agent creation |
| StreamAccumulator.swift | Accumulates streaming content for chat display (legacy chat, unused by the app) |
| TriggersState.swift | Triggers list management, CRUD operations via daemon IPC |

## Services

| File | Purpose |
|---|---|
| SignInReturn.swift | Where the browser comes back to after a sign-in to one of the person's own tools: 127.0.0.1, for one answer |
| TextHost.swift | Lets the file editor open and save a text that is not a file (a prompt's) |
| CheckForUpdatesViewModel.swift | Sparkle auto-update integration, check-for-updates UI |
| CLIInstaller.swift | Copy pu + pu-engine (temp file, then rename) and plugin from app bundle to ~/.pu/bin and ~/.claude/plugins/purepoint on launch (mod-date freshness check) |
| ClaudeConversationIndex.swift | Two-phase session loading for Claude (fast index + slow JSONL scan) |
| ClaudeProcess.swift | Spawn claude CLI process for streaming conversations |
| CodexConversationIndex.swift | Session index for Codex conversations |
| DaemonAttachSession.swift | Streaming attach session for live PTY output |
| DaemonClient.swift | NDJSON-over-Unix-socket client for daemon IPC |
| DaemonConnection.swift | Connection state management for daemon socket |
| DaemonWorkspaceSubscription.swift | Receive workspace commands from the daemon and send the app's answers on the same connection |
| DaemonLifecycle.swift | Daemon auto-start, health check, graceful shutdown |
| DaemonProtocol.swift | Full daemon request/response protocol types (DaemonRequest, DaemonResponse, payloads) |
| DaemonStatusSubscription.swift | Subscribe to workspace status updates from daemon |
| DaemonWorkspaceService.swift | WorkspaceService implementation backed by daemon IPC |
| GitService.swift | Git operations (branch, status, PR diff, cached gh binary path) |
| HotkeyMonitor.swift | OS-level hotkey registration via NotificationCenter |
| ManifestWatcher.swift | DispatchSource file watcher on .pu/manifest.json (triggers daemon refresh) |
| NSView+Constraints.swift | Layout constraint helpers |
| OpenCodeConversationIndex.swift | Session index for OpenCode conversations |
| ShellUtilities.swift | Shell command execution utilities |
| TranscriptParser.swift | Parse JSONL transcripts into ChatMessage arrays |
| WorkspaceService.swift | Protocol defining workspace operations |
| WorktreeWatcher.swift | Worktree change detection |

## Views — Terminal

| File | Purpose |
|---|---|
| ScrollableTerminal.swift | Scrollable terminal container |
| TerminalContainerView.swift | Terminal container with toolbar and status |
| TerminalPaneView.swift | SwiftTerm terminal pane (NSViewRepresentable) |
| TerminalViewCache.swift | Terminal view cache (hide/show, LRU eviction after 30s) |

## Views — Pane Grid

| File | Purpose |
|---|---|
| DraggableSplit.swift | Draggable split handle for pane resizing |
| WorkspacePersistence.swift | Workspace layout save/load (`.pu/workspaces.json`, version 5 with per-leaf tab stacks and each tab's `openedBy`/`openedAtMs`), including loading versions 3 and 4 and migration from version 2 and the legacy `grid-layout.json` |
| PaneCellView.swift | Individual pane cell in grid: tab strip above the active tab's content (terminal, file navigator, or empty-tab placeholder) |
| FileTabStore.swift (State/) | Per-tab file navigator/editor sessions (`FileTabSession`), kept while a file tab is hidden or moved; pruned by WorkspaceRegistry when tabs close |
| PaneTabBar.swift | A pane's always-visible tab strip: tabs (status icon, unseen-output dot, close, drag to reorder/move) and pane actions; also the close confirmation (unsaved edits, several running agents) |
| FilePaneView.swift | File navigator + editor pane |
| FileEditorView.swift (Editor/) | The one text editor: its strip (name, saved or not, Code/Preview for markdown), notices and text |
| MarkdownPreviewView.swift | WKWebView rendered markdown preview (JS disabled) |
| PaneGridView.swift | Pane grid system (split layout) |
| PaneSplitNode.swift | Recursive binary split node (indirect enum) |

## Views — Sidebar

| File | Purpose |
|---|---|
| SidebarFooter.swift | Settings (gear), Agents & skills (book) + command palette (plus icon) buttons |
| SidebarOutlineView.swift | NSViewControllerRepresentable wrapping SidebarOutlineViewController |
| SidebarOutlineViewController.swift | NSViewController for AppKit NSOutlineView — compact 24pt rows |
| SidebarView.swift | Sidebar container — wraps NSOutlineView (projects → worktrees → agents) |

## Views — Detail

| File | Purpose |
|---|---|
| DetailView.swift | Detail content area (terminal, project/worktree detail) |
| DiffCardView.swift | Inline diff card display |
| DiffContentNSView.swift | AppKit NSView for diff content rendering |
| DiffListView.swift | List of diffs |
| PRRowView.swift | Pull request row display |
| ProjectDetailView.swift | Project detail view |
| WorktreeDetailView.swift | Worktree detail view with diff viewer |

## Views — Chat

| File | Purpose |
|---|---|
| AgentChatPane.swift | A chat agent's pane: the shared `AgentChatScreenContent` (`apps/shared/AgentChat/`) filled from `AgentConversation`, with tree-sitter code highlighting |

The legacy Claude chat (`ChatAreaView`, `ChatInputView`, `MessageStreamView`, `ContentBlockView`, `ToolCallCardView`, `MarkdownTextView`, `CodeBlockView`, `State/ChatState.swift`) was deleted in CHAT-3.1.

## Shared with iPad and iPhone (`apps/shared/`)

Compiled into the macOS, iPad and iPhone targets as explicit file references.

| File | Purpose |
|---|---|
| ChatMarkdown/ChatMarkdown.swift, ChatMarkdownView.swift | Chat Markdown parsing and rendering; `ChatMarkdownCodeView` takes an injectable `ChatCodeHighlighter` |
| AgentChat/AgentChatView.swift | Agent chat shell: header, transcript and composer slots, welcome state |
| AgentChat/AgentChatScreen.swift | The whole chat screen from `AgentConversationControls` or a snapshot plus `AgentChatActions` |
| AgentChat/AgentChatTranscriptModel.swift, AgentChatTranscriptViews.swift | Streaming transcript, grouped activity, diffs and banners |
| AgentChat/AgentChatApprovalModel.swift | Approval, question and plan cards as values: titles, bodies, buttons from option kinds (pure) |
| AgentChat/AgentChatApprovalCards.swift | Approval, question and plan cards |
| AgentChat/AgentChatHeaderModel.swift | Status pill, usage and cost formatting, plan progress (pure) |
| AgentChat/AgentChatHeaderBar.swift | Header, context ring, usage popover, plan panel |
| AgentChat/AgentChatSessionViews.swift | Header ⋯ menu and its panels, background shells, usage limits, context breakdown, MCP rows |
| AgentChat/AgentChatComposerModel.swift | `/` and `@` menus, mentions, composer capability gating (pure) |
| AgentChat/AgentChatComposerBox.swift | Composer: menus, attachment and queue chips, mode and model chips, Send/Stop |
| AgentChat/ChatFuzzyMatch.swift | The command palette's ranking, shared with the composer menus (pure) |
| AgentChat/AgentChatTheme.swift | Agent chat tokens (spacing, radii, type, colors), mirrored in Windows `tokens.css` |
| AgentChat/ChatComposerInput.swift | Composer key rules and `/` `@` trigger detection (pure) |
| AgentChat/ChatComposerTextView.swift | Composer text input: NSTextView on macOS, UITextView on iOS |
| AgentChat/ChatImagePicker.swift | Attach control: NSOpenPanel on macOS, Photos and Files on iOS |
| AgentChat/ChatRegexHighlighter.swift | Regex code highlighter (iPhone; macOS and iPad use tree-sitter) |

## Views — Library (the Agents & skills page)

| File | Purpose |
|---|---|
| LibraryPageView.swift | The page: the list beside the selected item |
| LibraryColumn.swift | The list, New menu and Find |
| LibraryDetail.swift | The selected item: header, notices, fields and text |
| LibraryFields.swift | The fields of each kind of item |
| LibraryToolDetail.swift | One of the person's own tools: what it waits for, its fields, its tools and guide |
| LibraryToolSheets.swift | A new tool, and bringing in the ones harnesses have |
| LibrarySheet.swift | New, Duplicate and Delete |
| SkillConflictsSheet.swift | Skills found in more than one place: which copy to keep |

## Views — Settings

| File | Purpose |
|---|---|
| SettingsAboutView.swift | App version, build, logo |
| SettingsAgentsView.swift | Agent commands and launch args, and the way to the Agents & skills page |
| SettingsCommitChecksView.swift | Each project's commit checks on this machine |
| SettingsDisplayView.swift | Appearance, font sizes |
| SettingsGeneralView.swift | General preferences |
| SettingsHotkeysView.swift | Hotkey customization |
| SettingsSection.swift | Reusable settings section component |
| SettingsView.swift | Modal settings panel |

## Views — Command Palette

| File | Purpose |
|---|---|
| CommandPalettePanel.swift | NSPanel (floating, borderless) — agent spawning palette |
| CommandPaletteRowView.swift | Individual row view for palette items |

## Views — Other

| File | Purpose |
|---|---|
| ErrorViews.swift | Error toast (failed actions) and inline error banners |

## Theme

| File | Purpose |
|---|---|
| PurePointTheme.swift | App-wide theme definitions |
| TerminalTheme.swift | Terminal color scheme and font settings |
| Theme.swift | Additional theme data |

## Utilities

| File | Purpose |
|---|---|
| WorktreeNameNormalizer.swift | Normalize worktree names for safe display |

## Services — Files pane

| File | Purpose |
|---|---|
| FileIndex.swift | Bounded flat file listing for palette file search |
| MarkdownHTMLRenderer.swift | Dependency-free markdown → HTML (escapes all input) |
