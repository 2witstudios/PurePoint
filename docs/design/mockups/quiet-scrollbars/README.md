# Quiet scrollbars (Windows)

Source snapshot of the design canvas for PurePoint for Windows' scrollbars, branch `pu/windows-scroll`, 2026-12-04. Status: proposal for review — nothing in `apps/purepoint-windows` has changed yet.

- [Canvas](https://pagespace.ai/dashboard/nmyzsuuo4kc1u4y2e9vsndft/se1nv7km546nsrpnphjeyrz8) — page `se1nv7km546nsrpnphjeyrz8`, under Design. SHA-256 of the body `cf31e1f897187208f3d10557ecbc0a539bf8186519dda5ea04837210f76fcc9f`. `quiet-scrollbars.html` in this folder is that page's content, byte for byte (verified by readback on 2026-12-04).

The canvas is a working prototype, not a screenshot: "Today" simulates WebView2's classic bar in CSS, "Proposed" is the overlay controller the design specifies, and every mock surface (window, Settings, editor, code blocks, states, motion timeline, Rule 3 stream demo) scrolls live. Sample data only; nothing connects to PurePoint or PageSpace.

## What it proposes

PurePoint for Windows draws WebView2's default bar beside every scrollable region — a 17 px gutter, flat thumb, arrow buttons, always on. The design adopts the model macOS and Windows 11 both converged on: nothing at rest, a 6 px capsule while scrolling, an 11 px thumb under the pointer, no track, no arrows, no layout shift. Twelve rules govern all 38 scroll containers in the app's stylesheets plus xterm.js and CodeMirror; sticky and interactive content keeps the trailing 16 px clear (the Changes sidebar's sticky file headers get `padding-inline-end: 16px`), and the tone follows the surface under the thumb, so the terminal keeps a light capsule in the light theme.

## How it ships

1. **Path A (recommended first step)** — one builder call, read from Tauri 2.11.6's source (`WebviewWindowBuilder::scroll_bar_style(ScrollBarStyle::FluentOverlay)` → WebView2's `COREWEBVIEW2_SCROLLBAR_STYLE_FLUENT_OVERLAY`, runtime 125.0.2535.41+), then the layout clearances. The canvas lists the nine checks to run on a Windows 11 device, in both states of Settings › Accessibility › Visual effects › Always show scrollbars.
2. **Path B** — if the native bar misses a rule, hide it and draw the capsule with the canvas's controller (input listeners instead of scroll events, so streaming output never reveals the thumb).
3. **Path C** — re-tinting the classic bar: rejected. The gutter, arrows and permanence are the problem.

## Verified here / not verified

Verified: the app sets no scrollbar style (its CSS touches scrollbars twice, both hides); Tauri 2.11.6 and wry 0.55.1 in the app's `Cargo.lock` expose `scroll_bar_style`; `tokens.css` sets the `color-scheme` WebView2 needs; AppKit overlay geometry measured with `NSScroller` on this Mac (17 pt scroller, 6 pt knob, 3 pt inset, 11 pt legacy knob). Not verified on a device: how the native Fluent overlay looks and behaves inside PurePoint (thumb size, arrow buttons, what it does when Always show scrollbars is on) — that needs a Windows 11 machine. The Path A call was read from source, not compiled (this session runs on macOS).
