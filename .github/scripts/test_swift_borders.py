"""A border over a view must not take its clicks (Swift apps).

On macOS 26 a `strokeBorder` drawn in an `.overlay` takes the clicks meant for the buttons
beneath it, so a card's buttons look right and do nothing. `outline(_:in:)`, in
apps/shared/AgentChat/AgentChatTheme.swift, draws the same line and takes none.
"""

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
APPS = ROOT / "apps"
# Where `outline` itself is defined.
OUTLINE = APPS / "shared" / "AgentChat" / "AgentChatTheme.swift"
CLOSING = {"(": ")", "{": "}"}


def _block_end(source, start):
    """The index just past the bracketed block that opens at `start`."""
    opening, closing = source[start], CLOSING[source[start]]
    depth = 0
    for i in range(start, len(source)):
        depth += (source[i] == opening) - (source[i] == closing)
        if depth == 0:
            return i + 1
    return len(source)


def raw_borders(source):
    """The lines whose `.overlay(…)`, `.overlay { … }` or both draw a `strokeBorder` directly."""
    source = re.sub(r"//[^\n]*", "", source)
    lines = []
    for match in re.finditer(r"\boverlay\b(?=\s*[({])", source):
        end = start = match.end()
        # The arguments, then a trailing closure.
        for opening in ("(", "{"):
            after = re.compile(r"\s*").match(source, end).end()
            if source[after : after + 1] == opening:
                end = _block_end(source, after)
        if ".strokeBorder(" in source[start:end]:
            lines.append(source.count("\n", 0, match.start()) + 1)
    return lines


class SwiftBorderTests(unittest.TestCase):
    def test_finds_every_way_of_writing_it(self):
        for source in (
            "x.overlay { RoundedRectangle(cornerRadius: 9).strokeBorder(line) }",
            "x.overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(line))",
            "x.overlay(alignment: .top) { Capsule().strokeBorder(line) }",
            "x\n.overlay {\n  if on {\n    shape\n      .strokeBorder(line)\n  }\n}",
        ):
            self.assertEqual(len(raw_borders(source)), 1, source)

    def test_leaves_other_drawing_alone(self):
        for source in (
            "x.outline(line, in: Capsule())",
            "x.overlay { Text(name) }\nCircle().strokeBorder(line)",
            "x.background { Circle().strokeBorder(line) }",
            "// x.overlay { Circle().strokeBorder(line) }",
        ):
            self.assertEqual(raw_borders(source), [], source)

    def test_no_app_draws_a_border_that_takes_clicks(self):
        files = [p for p in sorted(APPS.rglob("*.swift")) if p != OUTLINE and ".build" not in p.parts]
        self.assertGreater(len(files), 100)
        found = [f"{p.relative_to(ROOT)}:{line}" for p in files for line in raw_borders(p.read_text())]
        self.assertEqual(found, [], "draw these with .outline(_:in:): on macOS 26 they take the clicks beneath them")


if __name__ == "__main__":
    unittest.main()
