---
name: pu-design
description: Use when the person asks you to design or mock up an interface (a screen, a component, a card, a page). Makes a real, viewable design and shows it in PurePoint.
---

# Designing in PurePoint

Use this when the person asks you to design or mock up an interface: a screen, a component, a card, a page. You make a real, viewable design and show it in PurePoint. Claude Code agents use `/design` instead, then show the artifact link with `pu browser show <link>`.

## Where the design lives

1. Run `pagespace whoami`.
2. If it succeeds, PageSpace is set up. Build the design on a PageSpace CANVAS page: a self-contained HTML and CSS page. Put it in the project's drive when the repository names one (AGENTS.md or CLAUDE.md). Otherwise use the drive the person works in. Use `pagespace --help` and the PageSpace canvas docs for the commands. Show it with `pu browser show <page URL>`.
3. If it fails, PageSpace is not set up. Write the design to `~/.pu/designs/<project>/<slug>/index.html`. `<project>` is the repository folder name and `<slug>` is a short kebab-case name for the design. Put images next to it. Show it with `pu browser show ~/.pu/designs/<project>/<slug>/index.html`.

Never put design files in the repository, and never commit them.

## Making it

- Make one self-contained page with inline CSS and no build step. It should look like the product: match its fonts, colours, spacing and components (read the app's styles first).
- Show real content, not lorem ipsum, and the states that matter: empty, loading, error, long text.
- When the person is choosing between directions, put two or three labelled options on the same page.
- Iterate in place. Edit the same page or file and run `pu browser show` again. It reloads the page the person is already looking at rather than opening another.
- When the design is settled, tell the person where it is. Close any extra tabs you opened.
