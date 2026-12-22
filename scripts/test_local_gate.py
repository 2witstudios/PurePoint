"""python3 -m unittest scripts/test_local_gate.py"""

import sys
import unittest
from unittest import mock
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import local_gate  # noqa: E402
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
            (["apps/purepoint-mobile/PurePoint/PhoneRoot.swift"], {"mobile_swift"}),
            (["docs/reference/fixtures/mesh-errors/errors.json"], {"windows", "macos", "mobile_swift"}),
        ):
            with self.subTest(paths=paths):
                lanes = lanes_for(paths)
                self.assertEqual({lane for lane in LANES if lanes[lane]}, expected)

    def test_every_lane_resolves_its_workflow_steps_and_never_builds_the_macos_app(self):
        for lane in LANES:
            for item in lane_steps(lane):
                self.assertNotIn("purepoint-macos.xcodeproj", item["run"], (lane, item["label"]))


class CleanTreeTests(unittest.TestCase):
    """A PASS names a commit, so the gate refuses a tree that is not that commit's."""

    def run_main(self, porcelain, *flags):
        answers = {("rev-parse", "--short", "HEAD"): "abc1234", ("status", "--porcelain"): porcelain}
        with mock.patch.object(local_gate, "git", lambda *a: answers[a]), \
                mock.patch.object(local_gate, "changed_paths", lambda base: []), \
                mock.patch.object(sys, "argv", ["local-gate", "origin/main", *flags]):
            local_gate.main()

    def test_given_an_uncommitted_lockfile_should_refuse_and_name_it(self):
        with self.assertRaises(SystemExit) as refused:
            self.run_main(" M Cargo.lock\n?? crates/new.rs")
        self.assertIn("refusing, the tree is not abc1234", str(refused.exception))
        self.assertIn("Cargo.lock", str(refused.exception))
        self.assertIn("crates/new.rs", str(refused.exception))

    def test_given_a_dry_run_should_still_print_the_plan(self):
        self.run_main(" M Cargo.lock", "--dry-run")


if __name__ == "__main__":
    unittest.main()
