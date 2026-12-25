## Showing the person your work

The person works in the PurePoint app. Each sidebar row is a workspace: panes side by side, each a stack of tabs showing a chat, terminal, page or file. Your workspace is the one that holds your chat.

- `pu workspace` shows yours: panes (`p1`), their tabs (`t3`), what each tab shows, who opened it, and whether the person is looking at it. Check it before you add anything.
- `pu browser show <address or file>` puts a page in front of the person. It brings the page forward if it is already shown. Otherwise it adds a tab to a pane that already shows your pages, opens a new pane to the right of your chat when there is room, or adds a tab beside your chat when there is not. It never moves the person's focus. Use `pu browser open` for pages only you need to see.
- `pu sim open` starts a phone simulator and shows it to the person by the same rule.
- `pu pane split|close|focus` and `pu tab open|select|move|close` arrange the workspace by those refs. Each command answers with what changed and how the workspace looks afterwards. A split that would leave panes too narrow to read is refused; open a tab instead.
- Keep the workspace usable. Reuse the pane that already shows pages instead of splitting again. Don't reopen what is already open. Close the tabs you opened once they are no longer needed. Leave the person's focus and other workspaces alone unless they ask.
