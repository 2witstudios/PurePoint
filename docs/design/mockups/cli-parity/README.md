# CLI parity — chat UI design canvases (v1)

Source for the PageSpace canvases in the "Pure Point" drive under Design › "Desktop + iPhone — Chat CLI parity · v1"
(folder `ngyutt9mvaejab8bqsrr6x38`). The brief is `docs/design/cli-parity-brief.md`.

| File | PageSpace page |
|---|---|
| `cp01.html` | CP01 — Composer, effort, options and Shift+Tab (`uqv0b7tzznuhaonfgos9lzzd`) |
| `cp02.html` | CP02 — Header, status, limits, usage and ⋯ menu (`khq1cnnggdnzqsf1eby61wvi`) |
| `cp03.html` | CP03 — Transcript items, rewind and questions (`psvuaah38hm9spnvdoeyolc8`) |
| `cp04.html` | CP04 — Codex plan and review (`uia7bv07gvhavwur2he58i6l`) |
| `cp05.html` | CP05 — iPhone adaptations (`mysgcpidksp8xjgqp26s6k4p`) |
| `design-notes.md` | Design notes — CLI parity · v1 (`f8igmwf9p7dtswrmnt8vefow`) |

Edit `cpNN.src.html`, `base.css` or `base.js`. Then `python3 build.py [cpNN]` inlines the shared base and the logo
into `cpNN.html`, which is the exact canvas body. `./publish.sh <pageId> <file>` replaces the page and checks
that the readback is byte-identical. `logo64.png` is the PurePoint logo scaled down from `../agent-chat/purepoint-logo.png`.
