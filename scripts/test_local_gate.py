"""python3 -m unittest scripts/test_local_gate.py"""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from local_gate import LANES, github_glob, lane_steps, lanes_for  # noqa: E402


class RoutingTests(unittest.TestCase):
    def test_github_globs(self):
        self.assertTrue(github_glob("crates/**").match("crates/pu-engine/src/lib.rs"))
        self.assertTrue(github_glob("apps/x/*.json").match("apps/x/a.json"))
        self.assertFalse(github_glob("apps/x/*.json").match("apps/x/y/a.json"))
        self.assertFalse(github_glob("Cargo.lock").match("Cargo.lock.bak"))

    def test_lanes_follow_ci_routing(self):
        for paths, expected in (
            (["README.md"], set()),
            (["crates/pu-engine/src/lib.rs"], {"rust", "windows", "macos"}),
            (["apps/purepoint-windows/ui/src/main.tsx"], {"windows"}),
            (["apps/purepoint-macos/purepoint-macos/App.swift"], {"macos"}),
            (["apps/purepoint-mobile/PurePoint/ChatModel.swift"], {"mobile_swift"}),
            (["docs/reference/fixtures/mesh-errors/errors.json"], {"windows", "macos", "mobile_swift"}),
        ):
            with self.subTest(paths=paths):
                lanes = lanes_for(paths)
                self.assertEqual({lane for lane in LANES if lanes[lane]}, expected)

    def test_every_lane_resolves_its_workflow_steps_and_never_builds_the_macos_app(self):
        for lane in LANES:
            for item in lane_steps(lane):
                self.assertNotIn("purepoint-macos.xcodeproj", item["run"], (lane, item["label"]))


if __name__ == "__main__":
    unittest.main()
