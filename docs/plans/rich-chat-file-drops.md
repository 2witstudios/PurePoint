# Rich chat file drops

**Status** — Planned

## Outcome

Users can drop files and pictures anywhere inside the receiving ACP rich-chat pane, including the header, transcript, empty state and composer. Dragging a file from the right Files sidebar or a file viewer pane pastes its path into the receiving agent’s editable draft. The user can review the draft before sending it.

## Sources

- [Chat UI and attachment capability](../product/chat-ui.md) (REQ-CHATUI-038 and backend rendering).
- [Conversation transports and capabilities](../product/conversation.md) (CONV-015, CONV-025, CONV-033).
- [Workspace file tabs and sidebar](../product/desktop-app.md) (APP-009, APP-010), [desktop integration](../architecture/desktop-app-integration.md) (DESK-001 and DESK-002), [Windows drag routing](../product/windows-app.md) (REQ-WINAPP-066), and [iPad file transfer](../product/ipad-app.md) (REQ-IPAD-041).

## Discovery findings

- The Apple shared rich-chat text view accepts image drops inside the field. The Windows rich-chat composer accepts drops on its wrapper and filters them to images. The full-screen renderer is shared across ordinary rich agents, so the pane behavior belongs there rather than in individual adapters. ACP Point Guard surfaces that use the same renderer need the same behavior wherever they expose an editable composer.
- Chat currently sends images through the existing attachment pipeline when the agent advertises image support. Terminal file drops already upload arbitrary files through the receiving daemon and return paths on the agent’s machine. That file transfer can be reused in rich chat through its existing transport and permissions.
- The right Files sidebar and the file pane have distinct row implementations. The file pane also has the active file’s header. Dragging a pane tab is a layout operation, with its own payload.

## Design

| Drag source | What appears in the receiving draft |
| --- | --- |
| Finder, Explorer, Files or Photos, with a supported picture and an image-capable agent | A removable picture chip through the existing image import and upload flow. |
| External regular file, including a picture when image attachments are unavailable | A path to the copy uploaded on the receiving agent’s machine. Resolve the path through the receiver’s daemon or its authorized bridge. |
| Right Files sidebar or file viewer pane on the receiving agent’s machine | The original absolute path, including for pictures. Use the path supplied by the file viewer. |
| File viewer on a different machine | Show that the source is on another machine and leave the draft intact. |

Use one typed internal file drag payload carrying the source machine identity and absolute path. Start it from file rows in the right sidebar and the pane navigator, and from the active file’s name in the viewer header. Use the source item’s own path so same-machine drops across worktrees refer to the dragged file. Match the receiver using the actual conversation host. Treat the drag as a copy gesture and leave the system clipboard available for the user’s existing clipboard contents.

Register one effective file-drop destination per editable chat surface. In Apple shared chat, use `AgentChatScreenContent` and route the native text view’s file drops into the same handler. Keep image paste in the text view. In Windows `AgentChatView` and its composer, route file drops through the outer chat surface and keep HTML drag routing enabled. The drop indicator should identify the receiving pane without intercepting clicks, scrolling, selections or unrelated drags. Cover the ACP Point Guard full and compact renderers where editable. Use the shared Apple surface on iPad wherever its file viewers and system drag providers are available.

Route pictures to the existing attachment state. Route paths to the existing draft editor so edits preserve mention ranges and the user’s text selection semantics. Use the active insertion point for drops inside the composer and append with a separator for drops elsewhere in the pane. Use unambiguous path formatting for spaces, quotes, Unicode and native path separators. Insert into the current draft at upload completion so typing during a transfer is retained, and scope completion to the original agent and conversation. Process multi-file drops in source order and surface per-file failures. Keep submission gated while a transfer is pending. A running agent can receive draft edits through its normal composer controls. Read-only surfaces and in-flight submissions decline drops.

## Task list

- CHAT-DROP-1 — Given an external file or picture dragged onto any part of an editable rich-chat surface, it should stage one picture chip or insert one agent-host file path according to the table above.
- CHAT-DROP-2 — Given a file dragged from either viewer, it should insert the source file’s absolute path into the targeted draft without uploading it or sending a message. A drag from a different machine should show why the path cannot be inserted.
- CHAT-DROP-3 — Given a mixed batch, failed import, cancelled drag, or agent or conversation switch during upload, the UI should keep valid results in order, report failures and prevent stale results from entering another draft.
- CHAT-DROP-4 — Given a pane-tab drag, text selection drag, ordinary paste, picker import or a drop into the composer, the existing interaction should keep working. A single file drop should produce one result per file.

## Verification

- Add targeted Apple and Windows regression coverage for native/internal payload routing, capability fallback, path insertion and mention ranges, host identity, duplicate handling, upload failures and stale completion.
- Run Windows UI tests, type checking and lint, and exercise the Windows desktop build in CI. Run the Apple shared-chat tests and builds through CI or Xcode directly.
- In a built app, test a picture and a regular file on the header, transcript, welcome area, blank pane space and composer. Drag from the right sidebar, file-pane navigator and active-file header into either of two visible agent panes. Include multiple files, names with spaces and Unicode, a remote agent, image capability off, and a session switch during upload. Verify draft contents and the next submitted turn for an ACP agent with image support and one without it. Verify pane-tab reordering still works.
