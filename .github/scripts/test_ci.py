import json
import os
import re
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from pathlib import Path

from ci import (
    CHECKS, MACOS_RUNNER_COMPONENTS, MOBILE_SHARED_MAC, changed_paths, components, detect, mobile_shared_mac,
    require_checks,
)

WORKFLOW = Path(__file__).resolve().parents[1] / "workflows" / "macos.yml"


class RoutingTests(unittest.TestCase):
    def test_the_iphone_projects_shared_macos_files_are_read_from_its_pbxproj(self):
        sample = (
            'A /* X.swift */ = {isa = PBXFileReference; path = "../purepoint-macos/purepoint-macos/Models/X.swift"; sourceTree = SOURCE_ROOT; };\n'
            'B /* Y.swift */ = {isa = PBXFileReference; path = ../purepoint-macos/purepoint-macosTests/Y.swift; sourceTree = SOURCE_ROOT; };\n'
            'C /* Z.swift */ = {isa = PBXFileReference; path = Z.swift; sourceTree = "<group>"; };\n'
        )
        self.assertEqual(mobile_shared_mac(sample), {
            "apps/purepoint-macos/purepoint-macos/Models/X.swift",
            "apps/purepoint-macos/purepoint-macosTests/Y.swift",
        })
        # Every shared file the real project names exists, so a rename can't silently drop one.
        root = Path(__file__).resolve().parents[2]
        self.assertTrue(MOBILE_SHARED_MAC)
        for path in MOBILE_SHARED_MAC:
            with self.subTest(path=path):
                self.assertTrue((root / path).is_file())
                self.assertTrue(components([path])["mobile_swift"])

    def test_docs_mobile_macos_rust_and_workflow_changes(self):
        routed = ("macos", "mobile_swift", "release_archive", "rust")
        for paths, expected in (
            (["README.md"], ()),
            (["apps/shared/ChatMarkdown/ChatMarkdown.swift"], routed),
            (["apps/shared/AgentChat/AgentChatView.swift"], routed),
            (["apps/purepoint-macos/purepoint-macos/Models/Conversation.swift"], ("macos", "mobile_swift", "release_archive")),
            # Shared with the iPhone project (C43, C46): routed from its pbxproj references.
            (["apps/purepoint-macos/purepoint-macos/Models/MeshErrors.swift"], ("macos", "mobile_swift", "release_archive")),
            (["apps/purepoint-macos/purepoint-macos/Services/MeshEnrollClient.swift"], ("macos", "mobile_swift", "release_archive")),
            (["apps/purepoint-macos/purepoint-macosTests/MeshEnrollmentTests.swift"], ("macos", "mobile_swift", "release_archive")),
            (["apps/purepoint-macos/purepoint-macos/Models/MeshDeviceCatalog.swift"], ("macos", "release_archive")),
            (["docs/reference/fixtures/mesh-errors/errors.json"], ("macos", "mobile_swift", "rust")),
            (["docs/reference/fixtures/mesh-devices/devices.json"], ("macos", "mobile_swift", "rust")),
            (["docs/reference/cli-commands-map.csv"], ()),
            (["apps/purepoint-mobile/PurePoint/PhoneRoot.swift"], ("mobile_swift",)),
            (["apps/purepoint-mobile/PurePointTests/ChatTests.swift"], ("mobile_swift",)),
            (["apps/purepoint-mobile/verification/check-navigation.sh"], ("mobile_swift",)),
            (["apps/purepoint-mobile/verification/verify-simulator-signing.py"], ("mobile_swift",)),
            (["apps/purepoint-mobile/PurePoint.xcodeproj/project.pbxproj"], ("mobile_swift",)),
            (["apps/purepoint-mobile/address-rule/vectors.json"], ("mobile_swift", "rust")),
            (["apps/purepoint-mobile/README.md"], ()),
            (["apps/purepoint-macos/App.swift"], ("macos", "release_archive")),
            (["apps/purepoint-macos/purepoint-macos.xcodeproj/project.pbxproj"], ("macos", "release_archive")),
            (["crates/pu-core/src/lib.rs"], ("macos", "rust")),
            (["crates/pu-cli/Cargo.toml"], ("macos", "rust")),
            (["Cargo.lock"], ("macos", "rust")),
            ([".github/workflows/release-proof.yml"], routed),
            ([".github/workflows/release.yml"], routed),
            ([".github/workflows/macos.yml"], routed),
            ([".github/scripts/ci.py"], routed),
            (["apps/purepoint-mobile/PurePoint/a", "crates/pu-core/src/lib.rs"], ("macos", "mobile_swift", "rust")),
        ):
            with self.subTest(paths=paths):
                flags = components(paths)
                self.assertEqual({name for name in routed if flags[name]}, set(expected))

    def test_crates_routing_gates_the_macos_lifetime_proofs(self):
        for paths, expected in (
            (["crates/pu-engine/src/guardian/sweep.rs"], True),
            (["Cargo.lock"], True),
            (["apps/purepoint-macos/x.swift"], False),
            (["docs/architecture/daemon-engine.md"], False),
        ):
            with self.subTest(paths=paths):
                self.assertIs(components(paths)["crates"], expected)
        self.assertTrue(components([], full=True)["crates"])

    def test_full_runs_prove_everything(self):
        self.assertTrue(all(components([], full=True).values()))
        self.assertEqual(set(components([], full=True)), set(components([])))

    def test_only_pull_requests_are_routed_by_path(self):
        with tempfile.TemporaryDirectory() as folder:
            event_path = os.path.join(folder, "event.json")
            with open(event_path, "w") as file:
                json.dump({"pull_request": {"number": 7, "base": {"sha": "a"}, "head": {"sha": "b"}}}, file)
            with patch("ci.changed_paths", return_value=["crates/pu-core/src/lib.rs"]):
                for event_name, full in (("pull_request", False), ("push", True), ("schedule", True), ("workflow_dispatch", True)):
                    with self.subTest(event_name=event_name):
                        outputs = detect(event_name, event_path)
                        self.assertEqual(outputs, {
                            "macos": "true", "crates": "true", "rust": "true",
                            "mobile_swift": str(full).lower(), "release_archive": str(full).lower(),
                            "mac_held_back": "false",
                        })

    def detect_pull_request(self, base_ref, paths, draft=False, now=None):
        """The arguments are what the event says; `now` is where GitHub's answer differs."""
        answer = {"draft": draft, "base": {"ref": base_ref, "sha": "now"}, **(now or {})}
        event = {"number": 7, "base": {"sha": "a", "ref": base_ref}, "head": {"sha": "b"}, "draft": draft}
        with tempfile.TemporaryDirectory() as folder:
            event_path = os.path.join(folder, "event.json")
            with open(event_path, "w") as file:
                json.dump({"pull_request": event}, file)
            with (
                patch("ci.changed_paths", return_value=paths) as self.routed,
                patch.dict(os.environ, {"GITHUB_REPOSITORY": "owner/repo"}),
                patch("ci.subprocess.check_output", return_value=json.dumps(answer).encode()),
            ):
                return detect("pull_request", event_path)

    def test_integration_pull_requests_skip_every_macos_runner_job(self):
        paths = [".github/workflows/macos.yml", "apps/purepoint-macos/x.swift", "crates/pu-core/src/lib.rs"]
        to_main = self.detect_pull_request("main", paths)
        to_hub = self.detect_pull_request("pu/hub", paths)
        for name in MACOS_RUNNER_COMPONENTS:
            with self.subTest(component=name):
                self.assertEqual(to_hub[name], "false")
        for name in MACOS_RUNNER_COMPONENTS:
            self.assertEqual(to_main[name], "true")
        # Linux jobs still run on integration pull requests.
        self.assertEqual(to_hub["rust"], "true")

    def test_draft_pull_requests_to_main_skip_every_macos_runner_job(self):
        paths = ["apps/purepoint-macos/x.swift", "crates/pu-core/src/lib.rs"]
        draft = self.detect_pull_request("main", paths, draft=True)
        ready = self.detect_pull_request("main", paths, draft=False)
        for name in MACOS_RUNNER_COMPONENTS:
            with self.subTest(component=name):
                self.assertEqual(draft[name], "false")
        self.assertEqual(ready["macos"], "true")
        self.assertEqual(draft["rust"], "true")

    def test_a_run_created_before_the_pull_request_left_draft_still_runs_the_macos_jobs(self):
        outputs = self.detect_pull_request("main", ["apps/purepoint-macos/x.swift"], draft=True, now={"draft": False})
        self.assertEqual(outputs["macos"], "true")
        self.assertEqual(outputs["release_archive"], "true")
        self.assertEqual(outputs["mac_held_back"], "false")

    def test_a_rerun_after_a_move_to_main_is_routed_against_main(self):
        main = {"base": {"ref": "main", "sha": "tip"}}
        outputs = self.detect_pull_request("pu/hub", ["apps/purepoint-macos/x.swift"], now=main)
        self.assertEqual(outputs["macos"], "true")
        self.assertEqual(outputs["mac_held_back"], "false")
        self.assertEqual(self.routed.call_args.args[0]["pull_request"]["base"], main["base"])

    def test_an_unreadable_draft_state_fails_rather_than_skipping_the_macos_jobs(self):
        with self.assertRaises(ValueError):
            self.detect_pull_request("main", ["apps/purepoint-macos/x.swift"], draft=True, now={"draft": None})

    def test_only_a_run_that_left_out_needed_macos_jobs_gives_up_the_required_name(self):
        mac, other = ["apps/purepoint-macos/x.swift"], ["docs/reference/cli.md"]
        for base, paths, draft, held_back in (
            ("main", mac, False, "false"),
            ("main", mac, True, "true"),
            ("main", other, True, "false"),
            # What it changes against main isn't known yet.
            ("pu/hub", mac, False, "true"),
            ("pu/hub", other, False, "true"),
        ):
            with self.subTest(base=base, paths=paths, draft=draft):
                self.assertEqual(self.detect_pull_request(base, paths, draft)["mac_held_back"], held_back)

    def test_the_required_name_follows_what_was_held_back(self):
        workflow = WORKFLOW.read_text()
        self.assertIn("mac_held_back: ${{ steps.paths.outputs.mac_held_back }}", workflow)
        self.assertIn(
            "    name: ${{ needs.changes.outputs.mac_held_back == 'true' && 'Build & Test (no Mac jobs)' || 'Build & Test' }}\n"
            "    if: always()\n",
            workflow,
        )

    def test_leaving_draft_starts_a_run(self):
        self.assertIn("ready_for_review", WORKFLOW.read_text().split("pull_request:", 1)[1].split("\n  schedule:", 1)[0])

    def test_every_job_on_a_macos_runner_is_a_macos_runner_component(self):
        workflow = WORKFLOW.read_text()
        for job, component in CHECKS:
            body = workflow.split(f"\n  {job}:\n", 1)[1].split("\n  # ", 1)[0].split("\n\n  ", 1)[0]
            on_macos = "macos-26" in body or "release-proof.yml" in body
            with self.subTest(job=job):
                self.assertEqual(on_macos, component in MACOS_RUNNER_COMPONENTS)

    def test_diff_includes_deleted_side_of_cross_component_rename(self):
        with tempfile.TemporaryDirectory() as folder:
            def git(*args):
                return subprocess.check_output(["git", "-C", folder, *args]).decode().strip()
            git("init", "-q")
            git("config", "user.name", "CI Test")
            git("config", "user.email", "ci@example.invalid")
            original = os.path.join(folder, "crates", "pu-core", "source.txt")
            os.makedirs(os.path.dirname(original))
            with open(original, "w") as file:
                file.write("move between components")
            git("add", ".")
            git("commit", "-qm", "base")
            base = git("rev-parse", "HEAD")
            git("mv", "crates/pu-core/source.txt", "README.md")
            git("commit", "-qm", "rename")
            head = git("rev-parse", "HEAD")
            original_run = subprocess.check_output
            with patch("ci.subprocess.check_output", side_effect=lambda args: original_run(args, cwd=folder)):
                for event in (
                    {"pull_request": {"number": 7, "base": {"sha": base}, "head": {"sha": head}}},
                    {"before": base, "after": head},
                    {"before": "0" * 40, "after": base},
                ):
                    self.assertTrue(components(changed_paths(event))["rust"])


class WorkflowTests(unittest.TestCase):
    """Keep macos.yml's job conditions and gate needs in step with CHECKS."""

    def jobs(self):
        # Line-based so the test needs no YAML library on the runner.
        jobs, name = {}, None
        for line in WORKFLOW.read_text().split("\n")[WORKFLOW.read_text().split("\n").index("jobs:") + 1:]:
            if re.fullmatch(r"  [a-z-]+:", line):
                name = line.strip()[:-1]
                jobs[name] = {}
            elif name and (match := re.fullmatch(r"    (needs|if): (.+)", line)):
                jobs[name][match[1]] = match[2]
        return jobs

    def test_gate_needs_every_routed_job(self):
        needs = self.jobs()["build-and-test"]["needs"]
        self.assertEqual(set(needs.strip("[]").split(", ")), {"changes", "lint", "windows-parity"} | {job for job, _ in CHECKS})

    def test_every_macos_runner_job_waits_for_the_linux_lint_gate(self):
        jobs = self.jobs()
        for job, component in CHECKS:
            if component in MACOS_RUNNER_COMPONENTS:
                with self.subTest(job=job):
                    self.assertIn("lint", jobs[job]["needs"].strip("[]").split(", "))

    def test_each_routed_job_runs_on_its_component(self):
        jobs = self.jobs()
        for job, component in CHECKS:
            with self.subTest(job=job):
                self.assertEqual(jobs[job]["if"], f"needs.changes.outputs.{component} == 'true'")
                self.assertIn(f"{component}: ${{{{ steps.paths.outputs.{component} }}}}", WORKFLOW.read_text())


class GateTests(unittest.TestCase):
    COMPONENTS = sorted({component for _, component in CHECKS})

    def results(self, *required):
        return {
            "changes": {"result": "success", "outputs": {c: str(c in required).lower() for c in self.COMPONENTS}},
            "windows-parity": {"result": "success"},
            "lint": {"result": "success"},
            **{job: {"result": "success" if component in required else "skipped"} for job, component in CHECKS},
        }

    def test_every_routed_job_is_gated(self):
        self.assertEqual({job for job, _ in CHECKS}, {
            "macos", "ipad", "release-archive", "mobile-swift", "rust-tests",
        })

    def test_only_unaffected_jobs_may_skip(self):
        require_checks(self.results())
        require_checks(self.results(*self.COMPONENTS))
        for job, component in CHECKS:
            require_checks(self.results(component))
            for result in ("failure", "cancelled", "skipped"):
                with self.subTest(job=job, result=result):
                    results = self.results(*self.COMPONENTS)
                    results[job]["result"] = result
                    with self.assertRaises(ValueError):
                        require_checks(results)

    def test_unrequired_job_cannot_run_unexpectedly(self):
        results = self.results("rust")
        results["mobile-swift"]["result"] = "success"
        with self.assertRaises(ValueError):
            require_checks(results)

    def test_release_failure_cannot_hide_behind_debug_success(self):
        for result in ("failure", "cancelled", "skipped"):
            results = self.results("macos", "release_archive")
            results["release-archive"]["result"] = result
            with self.assertRaises(ValueError):
                require_checks(results)

    def test_windows_parity_must_pass_even_without_routed_builds(self):
        for result in ("failure", "cancelled", "skipped"):
            with self.subTest(result=result):
                results = self.results()
                results["windows-parity"] = {"result": result}
                with self.assertRaises(ValueError):
                    require_checks(results)
        results = self.results()
        del results["windows-parity"]
        with self.assertRaises(ValueError):
            require_checks(results)

    def test_lint_gate_must_pass(self):
        for result in ("failure", "cancelled", "skipped"):
            with self.subTest(result=result):
                results = self.results()
                results["lint"] = {"result": result}
                with self.assertRaises(ValueError):
                    require_checks(results)

    def test_detection_failure_or_missing_output_cannot_pass(self):
        for result in ("failure", "cancelled", "skipped"):
            results = self.results()
            results["changes"]["result"] = result
            with self.assertRaises(ValueError):
                require_checks(results)
        results = self.results()
        del results["changes"]["outputs"]["rust"]
        with self.assertRaises(ValueError):
            require_checks(results)


if __name__ == "__main__":
    unittest.main()
