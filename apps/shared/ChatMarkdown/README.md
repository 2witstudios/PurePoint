# Shared chat Markdown

Both Xcode app targets explicitly include `ChatMarkdown.swift` and
`ChatMarkdownView.swift`. The other files in this directory are standalone
verification tools and are excluded from the apps. No package dependency or
WebView is required. Parsing is independent of networking and SwiftUI.

Run parser tests safely (temporary Swift package, no app build phases):

```sh
python3 apps/shared/ChatMarkdown/check-markdown.py
```

Generate native macOS light/dark and narrow-width visual fixtures safely:

```sh
DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer xcrun swiftc -parse-as-library apps/shared/ChatMarkdown/ChatMarkdown.swift apps/shared/ChatMarkdown/ChatMarkdownView.swift apps/shared/ChatMarkdown/RenderPreview.swift -o /tmp/chat-markdown-preview
/tmp/chat-markdown-preview
```

These PNGs appear at `/tmp/chat-markdown-desktop-light.png`,
`/tmp/chat-markdown-desktop-dark.png`, and `/tmp/chat-markdown-phone-width.png`.
The preview checks that the long comparison rows expand and the wide table
scrolls to the last column. The matching `-scrolled.png` images show the
right-hand cells at each width.
The narrow fixture uses macOS at phone width; it does not prove iOS runtime behavior.

The renderer supports chat-oriented block Markdown and Foundation inline Markdown,
not the full CommonMark specification. Nested list rows retain indentation;
continuation text remains with its item, and nested code/quotes get their own indented blocks. Fences support backticks/tildes, longer
closing delimiters and incomplete streamed blocks. Raw HTML is text. Links only
activate HTTP, HTTPS and mailto; standalone Markdown images show the destination host and require a Load image tap
before requesting HTTP(S) URLs. Assistant content never automatically loads images.
Tables and code scroll horizontally rather than widening the transcript. Table previews
are capped at 100 body rows and 12 columns, with document-wide limits of 256 blocks
and 1,200 table cells (including headers). Visible notices explain truncation.
The recursive parser stops constructing blocks at the shared limit and skips
cell parsing beyond the shared table budget. Block and inline parsing run on a serial background worker; canceled streaming
revisions are skipped, and native inline parse calls cannot overlap.

Final acceptance requires building/running both apps in Xcode per AGENTS.md.
Inspect live replies and history in light/dark appearance, narrow split panes,
phone portrait/landscape and large Dynamic Type. Verify long code/table scrolling,
text selection, code copy feedback, image success/failure, streaming, and scrolling
up during a reply without losing your place. Standalone checks do not establish
complete macOS target compilation or full app interaction.

## Agent references

Rich replies resolve exact `ag-…` tokens using the roster of the conversation's project and host.
Names are applied to rendered text after Markdown parsing. Code, command snippets, link destinations,
and transcript data retain their source text. Completed Markdown views reuse their prepared content
while another item streams. A rename refreshes display text from the same roster.

The agent panes supply their own project roster.
