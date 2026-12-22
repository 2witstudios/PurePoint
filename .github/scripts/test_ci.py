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
        routed = ("macos", "mobile", "mobile_swift", "packaging")
        for paths, expected in (
            (["README.md"], ()),
            (["apps/shared/ChatMarkdown/ChatMarkdown.swift"], routed),
            (["apps/shared/AgentChat/AgentChatView.swift"], routed),
            (["apps/purepoint-macos/purepoint-macos/Models/Conversation.swift"], ("macos", "mobile_swift")),
            # Shared with the iPhone project (C43, C46): routed from its pbxproj references.
            (["apps/purepoint-macos/purepoint-macos/Models/MeshErrors.swift"], ("macos", "mobile_swift")),
            (["apps/purepoint-macos/purepoint-macos/Services/MeshEnrollClient.swift"], ("macos", "mobile_swift")),
            (["apps/purepoint-macos/purepoint-macosTests/MeshEnrollmentTests.swift"], ("macos", "mobile_swift")),
            (["apps/purepoint-macos/purepoint-macos/Models/MeshDeviceCatalog.swift"], ("macos",)),
            (["docs/reference/fixtures/mesh-errors/errors.json"], ("macos", "mobile", "mobile_swift")),
            (["docs/reference/fixtures/mesh-devices/devices.json"], ("macos", "mobile", "mobile_swift")),
            (["docs/reference/cli-commands-map.csv"], ()),
            (["apps/purepoint-mobile/bridge/core.js"], ("macos", "mobile", "mobile_swift", "packaging")),
            (["apps/purepoint-mobile/bridge/core.test.js"], ("macos", "mobile", "mobile_swift")),
            (["apps/purepoint-mobile/runtime/package-runtime.py"], ("macos", "mobile", "packaging")),
            (["apps/purepoint-mobile/runtime/verify-simulator-signing.py"], ("macos", "mobile", "mobile_swift", "packaging")),
            (["apps/purepoint-mobile/package-lock.json"], routed),
            (["apps/purepoint-mobile/package.json"], routed),
            (["apps/purepoint-mobile/docs/point-guard.md"], ("macos", "mobile", "packaging")),
            (["apps/purepoint-mobile/support/pu/SKILL.md"], ("macos", "mobile", "packaging")),
            (["apps/purepoint-mobile/PurePoint/PhoneRoot.swift"], ("mobile", "mobile_swift")),
            (["apps/purepoint-mobile/PurePointTests/ChatTests.swift"], ("mobile", "mobile_swift")),
            (["apps/purepoint-mobile/verification/check-navigation.sh"], ("mobile", "mobile_swift")),
            (["apps/purepoint-mobile/PurePoint.xcodeproj/project.pbxproj"], ("mobile", "mobile_swift", "packaging")),
            (["apps/purepoint-mobile/README.md"], ("mobile",)),
            (["apps/purepoint-macos/App.swift"], ("macos",)),
            (["apps/purepoint-macos/purepoint-macos.xcodeproj/project.pbxproj"], ("macos", "packaging")),
            (["apps/purepoint-macos/purepoint-macos.xcodeproj/project.xcworkspace/xcshareddata/swiftpm/Package.resolved"], ("macos", "packaging")),
            (["crates/pu-core/src/lib.rs"], ("macos", "mobile")),
            (["crates/pu-cli/src/bin/point_guard_lock.rs"], routed),
            (["crates/pu-cli/Cargo.toml"], routed),
            (["Cargo.lock"], ("macos", "mobile", "mobile_swift")),
            ([".github/workflows/release-proof.yml"], routed),
            ([".github/workflows/release.yml"], routed),
            ([".github/workflows/macos.yml"], routed),
            ([".github/scripts/ci.py"], routed),
            (["apps/purepoint-mobile/a", "crates/pu-core/src/lib.rs"], ("macos", "mobile")),
        ):
            with self.subTest(paths=paths):
                flags = components(paths)
                self.assertEqual({name for name in routed if flags[name]}, set(expected))
                self.assertEqual(
                    flags["release_archive"],
                    flags["packaging"] or any(path.startswith("apps/purepoint-macos/") for path in paths),
                )
                # Pull requests never run the Intel legs or the universal proof.
                self.assertFalse(flags["universal"])
                self.assertEqual([t["runner"] for t in flags["runtime_targets"]], ["macos-26"])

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

    def test_linux_phone_payload_routing(self):
        for paths, expected in (
            (["README.md"], False),
            (["apps/purepoint-mobile/PurePoint/PhoneRoot.swift"], False),
            (["apps/purepoint-mobile/bridge/core.test.js"], False),
            (["crates/pu-engine/src/engine.rs"], False),
            (["crates/pu-core/src/private_fs.rs"], True),
            (["crates/pu-core/src/protocol/mod.rs"], True),
            (["crates/pu-engine/src/engine/fs_ops.rs"], True),
            (["crates/pu-engine/src/engine/fs_ops/tests.rs"], True),
            (["apps/purepoint-mobile/verification/check-workspace-placement.js"], True),
            (["apps/purepoint-mobile/bridge/core.js"], True),
            (["apps/purepoint-mobile/runtime/package-runtime.py"], True),
            (["apps/purepoint-mobile/runtime/prove-linux-runtime.mjs"], True),
            (["apps/purepoint-mobile/runtime/node-release.json"], True),
            (["apps/purepoint-mobile/package-lock.json"], True),
            (["scripts/install.sh"], True),
            (["crates/pu-cli/src/phone.rs"], True),
            (["crates/pu-cli/src/commands/phone.rs"], True),
            (["Cargo.lock"], True),
            ([".github/workflows/release.yml"], True),
            ([".github/workflows/macos.yml"], True),
        ):
            with self.subTest(paths=paths):
                self.assertIs(components(paths)["linux_phone"], expected)
        self.assertTrue(components([], full=True)["linux_phone"])

    def test_crates_only_pull_request_skips_packaging_and_ios(self):
        flags = components(["crates/pu-engine/src/engine.rs", "crates/pu-core/src/protocol.rs"])
        self.assertFalse(flags["packaging"])
        self.assertFalse(flags["release_archive"])
        self.assertFalse(flags["mobile_swift"])
        self.assertFalse(flags["universal"])

    def test_full_runs_prove_everything_including_intel(self):
        flags = components([], full=True)
        self.assertTrue(all(flags[name] for name in ("macos", "mobile", "mobile_swift", "packaging", "release_archive", "universal")))
        self.assertEqual([t["architecture"] for t in flags["runtime_targets"]], ["arm64", "x64"])

    def test_only_pull_requests_are_routed_by_path(self):
        with tempfile.TemporaryDirectory() as folder:
            event_path = os.path.join(folder, "event.json")
            with open(event_path, "w") as file:
                json.dump({"pull_request": {"base": {"sha": "a"}, "head": {"sha": "b"}}}, file)
            with patch("ci.changed_paths", return_value=["crates/pu-core/src/lib.rs"]):
                for event_name, full in (("pull_request", False), ("push", True), ("schedule", True), ("workflow_dispatch", True)):
                    with self.subTest(event_name=event_name):
                        outputs = detect(event_name, event_path)
                        for name in ("macos", "mobile", "mobile_swift", "packaging", "release_archive", "universal"):
                            self.assertIn(outputs[name], ("true", "false"))
                        self.assertEqual(outputs["packaging"], str(full).lower())
                        self.assertEqual(outputs["universal"], str(full).lower())
                        self.assertEqual(len(json.loads(outputs["runtime_targets"])), 2 if full else 1)

    def detect_pull_request(self, base_ref, paths, draft=False):
        with tempfile.TemporaryDirectory() as folder:
            event_path = os.path.join(folder, "event.json")
            with open(event_path, "w") as file:
                json.dump({"pull_request": {"base": {"sha": "a", "ref": base_ref}, "head": {"sha": "b"}, "draft": draft}}, file)
            with patch("ci.changed_paths", return_value=paths):
                return detect("pull_request", event_path)

    def test_integration_pull_requests_skip_every_macos_runner_job(self):
        paths = [".github/workflows/macos.yml", "apps/purepoint-macos/x.swift", "crates/pu-core/src/lib.rs"]
        to_main = self.detect_pull_request("main", paths)
        to_hub = self.detect_pull_request("pu/hub", paths)
        for name in MACOS_RUNNER_COMPONENTS:
            with self.subTest(component=name):
                self.assertEqual(to_hub[name], "false")
        for name in ("macos", "mobile_swift", "packaging", "release_archive"):
            self.assertEqual(to_main[name], "true")
        # Linux jobs still run on integration pull requests.
        self.assertEqual(to_hub["mobile"], "true")
        self.assertEqual(to_hub["linux_phone"], "true")

    def test_draft_pull_requests_to_main_skip_every_macos_runner_job(self):
        paths = ["apps/purepoint-macos/x.swift", "crates/pu-core/src/lib.rs"]
        draft = self.detect_pull_request("main", paths, draft=True)
        ready = self.detect_pull_request("main", paths, draft=False)
        for name in MACOS_RUNNER_COMPONENTS:
            with self.subTest(component=name):
                self.assertEqual(draft[name], "false")
        self.assertEqual(ready["macos"], "true")
        self.assertEqual(draft["mobile"], "true")

    def test_leaving_draft_starts_a_run(self):
        self.assertIn("ready_for_review", WORKFLOW.read_text().split("pull_request:", 1)[1].split("\n  schedule:", 1)[0])

    def test_every_job_on_a_macos_runner_is_a_macos_runner_component(self):
        workflow = WORKFLOW.read_text()
        for job, component in CHECKS:
            body = workflow.split(f"\n  {job}:\n", 1)[1].split("\n  # ", 1)[0].split("\n\n  ", 1)[0]
            on_macos = "macos-26" in body or "runtime_targets" in body or "release-proof.yml" in body or "runtime-package" in body
            with self.subTest(job=job):
                self.assertEqual(on_macos, component in MACOS_RUNNER_COMPONENTS)

    def test_diff_includes_deleted_side_of_cross_component_rename(self):
        with tempfile.TemporaryDirectory() as folder:
            def git(*args):
                return subprocess.check_output(["git", "-C", folder, *args]).decode().strip()
            git("init", "-q")
            git("config", "user.name", "CI Test")
            git("config", "user.email", "ci@example.invalid")
            original = os.path.join(folder, "apps", "purepoint-mobile", "source.txt")
            os.makedirs(os.path.dirname(original))
            with open(original, "w") as file:
                file.write("move between components")
            git("add", ".")
            git("commit", "-qm", "base")
            base = git("rev-parse", "HEAD")
            git("mv", "apps/purepoint-mobile/source.txt", "README.md")
            git("commit", "-qm", "rename")
            head = git("rev-parse", "HEAD")
            original_run = subprocess.check_output
            with patch("ci.subprocess.check_output", side_effect=lambda args: original_run(args, cwd=folder)):
                for event in (
                    {"pull_request": {"base": {"sha": base}, "head": {"sha": head}}},
                    {"before": base, "after": head},
                    {"before": "0" * 40, "after": base},
                ):
                    self.assertTrue(components(changed_paths(event))["mobile"])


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
            "macos", "ipad", "release-archive", "mobile-bridge", "mobile-swift",
            "runtime-package", "runtime-universal", "runtime-rust", "runtime-linux",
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
        results = self.results("mobile")
        results["runtime-package"]["result"] = "success"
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
        del results["changes"]["outputs"]["mobile"]
        with self.assertRaises(ValueError):
            require_checks(results)


if __name__ == "__main__":
    unittest.main()
