"""Release pipeline invariants: who holds which credential, and what code runs next to it."""

import hashlib
import json
import os
import re
import shutil
import subprocess
import tempfile
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[2]
WORKFLOWS = sorted((ROOT / ".github/workflows").glob("*.yml"))
RELEASE = ROOT / ".github/workflows/release.yml"
RELEASE_PROOF = ROOT / ".github/workflows/release-proof.yml"
MACOS = ROOT / ".github/workflows/macos.yml"
SCRIPTS = ROOT / ".github/scripts"
INSTALL = ROOT / "scripts/install.sh"
INSTALL_PS1 = ROOT / "scripts/install.ps1"
INFO_PLIST = ROOT / "apps/purepoint-macos/Info.plist"
PBXPROJ = ROOT / "apps/purepoint-macos/purepoint-macos.xcodeproj/project.pbxproj"
PACKAGE_RESOLVED = ROOT / "apps/purepoint-macos/purepoint-macos.xcodeproj/project.xcworkspace/xcshareddata/swiftpm/Package.resolved"

# macOS has LibreSSL, which can't do what minisign.sh needs.
OLD_OPENSSL = not shutil.which("openssl") or not re.match(
    r"OpenSSL (?![01]\.)", subprocess.run(["openssl", "version"], capture_output=True, text=True).stdout)


class UniqueKeyLoader(yaml.SafeLoader):
    """GitHub rejects a workflow that repeats a key; PyYAML silently keeps the last one."""

    def construct_mapping(self, node, deep=False):
        keys = [self.construct_object(key, deep=deep) for key, _ in node.value]
        duplicates = {key for key in keys if keys.count(key) > 1}
        if duplicates:
            raise yaml.constructor.ConstructorError(None, None, f"duplicate keys {duplicates}", node.start_mark)
        return super().construct_mapping(node, deep=deep)


def load(path):
    return yaml.load(path.read_text(), Loader=UniqueKeyLoader)


def steps(job):
    return job.get("steps", [])


def run_text(job):
    return "\n".join(step.get("run", "") for step in steps(job))


TAG_ONLY = "github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')"
RELEASE_RUN = ("push", "refs/tags/v9.8.7")
CANDIDATE_RUN = ("push", "refs/tags/candidate-9.8.7-1")
DRY_RUN = ("workflow_dispatch", "refs/heads/main")


def holds(condition, event, ref):
    """What GitHub makes of an `if:` that asks only for the event and the ref. Anything else in
    one is an error here, `always()` too, so nobody can add what this doesn't understand."""
    token = re.compile(r"\s*(?:(&&)|(\|\|)|(==)|(!=)|(!)|([(),])|('[^']*')|(github\.event_name|github\.ref)|(startsWith)(?=\())")
    python, at, condition = [], 0, condition.strip()
    while at < len(condition):
        match = token.match(condition, at)
        if not match:
            raise ValueError(f"can't tell what this does: {condition[at:]}")
        words = match.groups()
        python.append({0: "and", 1: "or", 2: "==", 3: "!=", 4: "not"}.get(match.lastindex - 1, words[match.lastindex - 1]))
        at = match.end()
    # GitHub reads `!a == b` as `(!a) == b`, and `a == b == c` as `(a == b) == c`. Python doesn't.
    plain = re.compile(r"'.*'|github\..*")
    for at, word in enumerate(python):
        following = python[at + 1] if at + 1 < len(python) else ""
        if word == "not" and following not in ("(", "startsWith"):
            raise ValueError(f"`!` needs brackets here: {condition}")
        if word in ("==", "!="):
            beside = python[max(at - 1, 0)], following
            chained = python[at + 2:at + 3] in (["=="], ["!="])
            if chained or not all(plain.fullmatch(it) for it in beside):
                raise ValueError(f"only two plain values are compared: {condition}")
    # Whole words only: a text may have the same in it. GitHub compares text without regard to case.
    source = " ".join({"github.event_name": "event", "github.ref": "ref"}.get(word, word.lower() if word[0] == "'" else word)
                      for word in python)
    names = {"event": event.lower(), "ref": ref.lower(), "startsWith": lambda text, start: text.startswith(start)}
    return bool(eval(source, {"__builtins__": {}}, names))


def jobs_that_run(jobs, event, ref):
    """Those whose condition holds and that need no job that is skipped."""
    def runs(name):
        needs = jobs[name].get("needs", [])
        needs = [needs] if isinstance(needs, str) else needs
        return holds(jobs[name].get("if", "'yes'"), event, ref) and all(runs(need) for need in needs)
    return {name for name in jobs if runs(name)}


class PinningTests(unittest.TestCase):
    def test_workflows_repeat_no_keys(self):
        for path in WORKFLOWS:
            with self.subTest(file=path.name):
                load(path)

    def test_every_action_is_pinned_to_a_commit_sha_with_a_version_comment(self):
        uses = re.compile(r"^\s*(?:-\s+)?uses:\s*(\S+)(.*)$")
        for path in WORKFLOWS:
            for number, line in enumerate(path.read_text().splitlines(), 1):
                match = uses.match(line)
                if not match or match.group(1).startswith("./"):
                    continue
                with self.subTest(file=path.name, line=number):
                    self.assertRegex(match.group(1), r"^[\w.-]+/[\w./-]+@[0-9a-f]{40}$")
                    self.assertRegex(match.group(2), r"^\s+#\s+\S+")

    def test_every_checkout_leaves_no_token_in_git_config(self):
        for path in WORKFLOWS:
            for name, job in load(path)["jobs"].items():
                for step in steps(job):
                    if step.get("uses", "").startswith("actions/checkout@"):
                        with self.subTest(file=path.name, job=name):
                            self.assertIs((step.get("with") or {}).get("persist-credentials"), False)


    def test_no_workflow_installs_unpinned_homebrew_tools(self):
        for path in WORKFLOWS:
            with self.subTest(file=path.name):
                self.assertNotIn("brew install", path.read_text())

    def test_app_builds_resolve_swift_packages_only_from_the_committed_file(self):
        for path in (RELEASE, RELEASE_PROOF, MACOS):
            commands = re.findall(r"xcodebuild (?:archive|build-for-testing)\b.*?(?=\n\s*\n|\n\s*-\s+name:|\Z)", path.read_text(), re.S)
            self.assertTrue(commands, path.name)
            for command in commands:
                with self.subTest(file=path.name, command=command.splitlines()[0]):
                    self.assertIn("-onlyUsePackageVersionsFromResolvedFile", command)

    def test_swift_packages_are_never_tracked_by_branch(self):
        self.assertNotIn("kind = branch", PBXPROJ.read_text())
        resolved = json.loads(PACKAGE_RESOLVED.read_text())
        direct = set(re.findall(r'repositoryURL = "([^"]+)"', PBXPROJ.read_text()))
        for pin in resolved["pins"]:
            if pin["location"] in direct:
                with self.subTest(package=pin["identity"]):
                    self.assertNotIn("branch", pin["state"])

    def test_every_workflow_defaults_to_a_read_only_token(self):
        for path in WORKFLOWS:
            with self.subTest(file=path.name):
                self.assertIn(load(path).get("permissions"), ({}, {"contents": "read"}))


class ReleaseWorkflowTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.workflow = load(RELEASE)
        cls.jobs = cls.workflow["jobs"]
        cls.text = RELEASE.read_text()

    def test_runs_only_for_version_and_candidate_tag_pushes(self):
        # PyYAML reads the bare `on` key as boolean True.
        triggers = self.workflow[True]
        self.assertEqual(list(triggers), ["push", "workflow_dispatch"])
        self.assertEqual(triggers["push"], {"tags": ["v*", "candidate-*"]})
        self.assertIsNone(triggers["workflow_dispatch"])

    def test_each_kind_of_run_has_its_own_jobs(self):
        for run, expected in {
            RELEASE_RUN: set(self.jobs) - {"sign-candidate"},
            # No Linux, Windows or SBOM, and neither attest nor publish.
            CANDIDATE_RUN: {"version", "build-macos", "sign-candidate"},
            DRY_RUN: {"version", "windows", "sign-windows"},
            # Run by hand on a tag, it is still a dry run.
            ("workflow_dispatch", RELEASE_RUN[1]): {"version", "windows", "sign-windows"},
            ("workflow_dispatch", CANDIDATE_RUN[1]): {"version", "windows", "sign-windows"},
        }.items():
            with self.subTest(run=run):
                self.assertEqual(jobs_that_run(self.jobs, *run), expected)
        for name in ("sign-macos", "linux", "sbom", "sign-linux", "attest", "publish"):
            with self.subTest(job=name):
                self.assertEqual(self.jobs[name]["if"], TAG_ONLY)

    def test_the_check_of_conditions_sees_what_would_let_a_candidate_out(self):
        for condition in ("github.event_name == 'push'", "startsWith(github.ref, 'refs/tags/')",
                          "!startsWith(github.ref, 'refs/tags/v')", f"({TAG_ONLY}) || startsWith(github.ref, 'refs/tags/C')"):
            with self.subTest(condition=condition):
                self.assertTrue(holds(condition, *CANDIDATE_RUN))
        for condition in ("always()", "!cancelled()", "always() && " + TAG_ONLY, "vars.PUBLISH == 'yes'", "${{ true }}",
                          "!github.ref == 'x'", "!github.ref != 'x'", "github.ref == 'x' == 'y'", "(github.ref == 'x') == 'y'"):
            with self.subTest(condition=condition), self.assertRaises(ValueError):
                holds(condition, *CANDIDATE_RUN)
        # A text that has one of the names in it stays what it is.
        self.assertFalse(holds("startsWith(github.ref, 'github.ref')", *CANDIDATE_RUN))
        self.assertTrue(holds("startsWith(github.ref, 'github.ref')", "push", "github.ref"))
        # One that needs a skipped job doesn't run, whatever its own condition says.
        jobs = {"a": {"if": TAG_ONLY}, "b": {"needs": ["a"], "if": "github.event_name == 'push'"}, "c": {}}
        self.assertEqual(jobs_that_run(jobs, *CANDIDATE_RUN), {"c"})

    def test_a_candidate_is_signed_as_a_release_is_without_the_update_key(self):
        release, candidate = self.jobs["sign-macos"], self.jobs["sign-candidate"]
        self.assertEqual(candidate["environment"], "release")
        self.assertEqual(candidate["permissions"], {"contents": "read"})
        text = json.dumps(candidate)
        self.assertNotIn("sparkle", text.lower())
        self.assertNotIn("appcast", text.lower())
        self.assertEqual(set(re.findall(r"secrets\.([A-Z0-9_]+)", text)), {
            "APPLE_CERTIFICATE_P12", "APPLE_CERTIFICATE_PASSWORD", "KEYCHAIN_PASSWORD",
            "APPLE_ID", "APPLE_APP_PASSWORD", "APPLE_TEAM_ID",
        })
        # Every step of the release but those for the update feed, in the same order.
        feed = {"Install Sparkle tools", "Sign DMG with Sparkle Ed25519", "Generate and sign appcast", "Upload appcast", "Upload DMG"}
        *signs, again, upload, cleanup = steps(candidate)
        # The last thing before anyone can download it.
        self.assertEqual(again, self.no_release_yet())
        self.assertEqual([*signs, cleanup], [step for step in steps(release) if step["name"] not in feed])
        self.assertEqual(upload["with"], {
            "name": "macos-candidate-dmg", "path": "${{ env.DMG_PATH }}", "if-no-files-found": "error", "retention-days": 3,
        })
        # What attest and publish download is something else.
        self.assertNotIn("macos-candidate-dmg", json.dumps([self.jobs["attest"], self.jobs["publish"]]))
        for name, value in candidate["env"].items():
            if name != "DMG_PATH":
                self.assertEqual(value, release["env"][name], name)
        self.assertEqual(candidate["env"]["DMG_PATH"], "build/PurePoint-${{ github.ref_name }}.dmg")

    def test_only_releases_wait_for_each_other(self):
        # A run that joins a group cancels the one that waits there.
        group = self.workflow["concurrency"]["group"]
        self.assertEqual(group, "${{ " + TAG_ONLY + " && 'release' || format('unpublished-{0}', github.ref) }}")
        self.assertIs(self.workflow["concurrency"]["cancel-in-progress"], False)

    def run_version_step(self, tag, event="push"):
        version = steps(self.jobs["version"])[0]
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "output"
            result = subprocess.run(
                ["bash", "-e", "-o", "pipefail", "-c", version["run"]], capture_output=True, text=True,
                env={**os.environ, "GITHUB_OUTPUT": str(output), "RELEASE_TAG": tag, "EVENT_NAME": event},
            )
            return result, (output.read_text() if output.exists() else "")

    def no_release_yet(self):
        """Right after the version is read, so before anything is built."""
        return steps(self.jobs["version"])[1]

    def test_a_candidate_of_a_version_that_is_out_is_refused(self):
        step = self.no_release_yet()
        self.assertEqual(step["env"], {"CANDIDATE_TAG": "${{ github.ref_name }}"})
        for run, asks in ((CANDIDATE_RUN, True), (RELEASE_RUN, False), (DRY_RUN, False),
                          (("workflow_dispatch", CANDIDATE_RUN[1]), False)):
            with self.subTest(run=run):
                self.assertEqual(holds(step["if"], *run), asks)
        # `answer`: what `git ls-remote` ends with when it is asked for the version's tag.
        for answer, why in ((0, "v0.22.0 has a release already"), (128, "could not tell"), (1, "could not tell"), (2, None)):
            with self.subTest(answer=answer), tempfile.TemporaryDirectory() as directory:
                git = Path(directory) / "git"
                git.write_text(f'#!/bin/bash\necho "asked: $*"\nexit {answer}\n')
                git.chmod(0o755)
                result = subprocess.run(
                    ["bash", "-e", "-o", "pipefail", "-c", step["run"]], capture_output=True, text=True,
                    env={**os.environ, "PATH": f"{directory}:{os.environ['PATH']}", "CANDIDATE_TAG": "candidate-0.22.0-3",
                         "GITHUB_SERVER_URL": "https://github.example", "GITHUB_REPOSITORY": "a/b"},
                )
                self.assertIn("asked: ls-remote --exit-code --tags https://github.example/a/b refs/tags/v0.22.0\n", result.stdout)
                self.assertEqual(result.returncode == 0, why is None)
                self.assertIn(why or "", result.stdout)

    def test_the_version_comes_from_the_tag(self):
        for tag, event, raw, number in (
            ("v0.21.2", "push", "0.21.2", 2102),
            ("candidate-0.22.0-1", "push", "0.22.0", 2200),
            ("candidate-0.0.1-1", "push", "0.0.1", 1),
            ("candidate-10.2.3-14", "push", "10.2.3", 100203),
            ("main", "workflow_dispatch", "0.0.0", 0),
            ("candidate-0.22.0-1", "workflow_dispatch", "0.0.0", 0),
        ):
            with self.subTest(tag=tag, event=event):
                result, output = self.run_version_step(tag, event)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual(output, f"raw={raw}\nbuild_number={number}\n")
        for tag in ("V0.22.0", "0.22.0", "vv0.22.0", "v0.21.01", "v00.21.1", "v0.22.0\n", "v0.22", "v0.22.0-1", "vcandidate-0.22.0-1", "candidate-0.22.0", "candidate-v0.22.0-1", "candidate-0.22-1",
                    "candidate-0.22.0-", "candidate-0.22.0-1-2", "candidate-0.22.0-a", "candidate-0.22.0-1;id",
                    "candidate-0.21.01-1", "candidate-00.21.1-1", "candidate-0.021.1-1", "candidate-0.22.0-01"):
            with self.subTest(tag=tag):
                result, output = self.run_version_step(tag)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(output, "")

    def test_token_permissions_are_granted_per_job(self):
        self.assertEqual(self.workflow["permissions"], {})
        writers = []
        for name, job in self.jobs.items():
            with self.subTest(job=name):
                self.assertIn("permissions", job)
                if "write" in job["permissions"].values():
                    writers.append(name)
        self.assertEqual(writers, ["attest", "publish"])
        self.assertEqual(self.jobs["publish"]["permissions"], {"contents": "write"})
        self.assertEqual(self.jobs["attest"]["permissions"], {
            "contents": "read", "id-token": "write", "attestations": "write", "artifact-metadata": "write",
        })

    def test_write_token_reaches_only_the_steps_that_publish(self):
        publish = self.jobs["publish"]
        self.assertNotIn("GH_TOKEN", publish.get("env", {}))
        holders = [step["name"] for step in steps(publish) if "GH_TOKEN" in (step.get("env") or {})]
        self.assertEqual(holders, ["Create GitHub Release", "Upload appcast"])

    # Answers the calls the publish step makes, from releases.json. `gh` applies --jq itself.
    FAKE_GH = """#!/usr/bin/env python3
import hashlib, json, os, pathlib, subprocess, sys
state = pathlib.Path(os.environ["FAKE_STATE"]); args = sys.argv[1:]
releases = json.loads(state.read_text())
def save(): state.write_text(json.dumps(releases))
def note(text): open(os.environ["FAKE_LOG"], "a").write(text + "\\n")
def answer(value):
    jq = ["jq", "-r", args[args.index("--jq") + 1]]
    sys.exit(subprocess.run(jq, input=json.dumps(value), text=True).returncode)
if args[:2] == ["release", "create"]:
    note("create " + " ".join(a for a in args if a in ("--draft", "--verify-tag")))
    files = [pathlib.Path(a) for a in args[3:] if a.startswith("dist/")]
    assets = [{"name": f.name, "digest": "sha256:" + hashlib.sha256(f.read_bytes()).hexdigest()} for f in files]
    if os.environ.get("FAKE_FAULT") == "upload": assets[0]["digest"] = "sha256:" + "0" * 64
    if os.environ.get("FAKE_FAULT") == "lost": assets.pop()
    releases.append({"id": 77, "tag_name": args[2], "draft": "--draft" in args, "assets": assets,
                     "author": {"login": "github-actions[bot]"}, "html_url": "url-77"})
    save(); sys.exit(0)
assert args[0] == "api", args
if os.environ.get("FAKE_FAULT") == "offline": sys.exit(1)
path = next(a for a in args if a.startswith("repos/"))
if "/commits/" in path:
    assert path == "repos/o/r/commits/tags/v9.8.7", path
    shas = os.environ["FAKE_TAG"].split(); seen = pathlib.Path(os.environ["FAKE_LOG"] + ".tag")
    asked = len(seen.read_text()) if seen.exists() else 0; seen.write_text("x" * (asked + 1))
    sha = shas[min(asked, len(shas) - 1)]
    if sha == "gone": sys.exit(1)
    answer({"sha": sha})
tail = path.split("/releases")[1]
if tail.startswith("?"):
    if os.environ.get("FAKE_FAULT") == "list": sys.exit(1)
    answer([] if os.environ.get("FAKE_FAULT") == "empty list" else releases)
one = next(r for r in releases if r["id"] == int(tail[1:]))
if "DELETE" in args: note(f"delete {one['id']}"); releases.remove(one); save(); sys.exit(0)
if "PATCH" in args:
    latest = next(a for a in args if a.startswith("make_latest="))
    assert "draft=false" in args; note(f"public {one['id']} {latest}"); one["draft"] = False; save()
answer(one)
"""

    def run_create_step(self, releases=(), fault="", tag="ours"):
        """Run "Create GitHub Release" against a stand-in for GitHub: how it ended, and what it did there.

        `tag`: the commit the tag is at each time it is asked for. The last item says whether the feeds are next."""
        create = next(step["run"] for step in steps(self.jobs["publish"]) if step["name"] == "Create GitHub Release")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "dist").mkdir()
            for name in ("a.dmg", "b.zip"):
                (root / "dist" / name).write_text(name)
            (root / "bin").mkdir()
            for name, text in {"gh": self.FAKE_GH, "sleep": "#!/bin/sh\n"}.items():
                (root / "bin" / name).write_text(text)
                (root / "bin" / name).chmod(0o755)
            feeds = self.a_release(False, names=("appcast.xml",), tag="appcast", number=1)
            (root / "releases.json").write_text(json.dumps([*releases, feeds]))
            (root / "log").write_text("")
            result = subprocess.run(["bash", "-e", "-c", create], cwd=root, capture_output=True, text=True, env={
                **os.environ, "PATH": f"{root / 'bin'}:{os.environ['PATH']}", "VERSION": "9.8.7", "GH_REPO": "o/r",
                "RELEASE_NOTES": "notes", "GH_TOKEN": "none", "FAKE_STATE": str(root / "releases.json"),
                "FAKE_LOG": str(root / "log"), "FAKE_FAULT": fault, "FAKE_TAG": tag, "GITHUB_SHA": "ours",
                "GITHUB_OUTPUT": str(root / "output"),
            })
            done = (root / "log").read_text().splitlines()
            result.output = (root / "output").read_text().strip() if (root / "output").exists() else ""
            # The next step runs only when this one succeeded.
            if result.returncode == 0:
                done.append(result.output)
            return result, done

    @staticmethod
    def a_release(draft, author="github-actions[bot]", names=("a.dmg", "b.zip"), tag="v9.8.7", number=5):
        assets = [{"name": n, "digest": "sha256:" + hashlib.sha256(n.encode()).hexdigest()} for n in names]
        return {"id": number, "tag_name": tag, "draft": draft, "assets": assets, "author": {"login": author}, "html_url": f"url-{number}"}

    def test_a_release_is_a_draft_until_github_holds_the_checked_files(self):
        other = self.a_release(False, tag="v9.8.6", number=4)
        result, done = self.run_create_step([other])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(done, ["create --draft --verify-tag", "public 77 make_latest=true", "newest=true"])
        for fault in ("upload", "lost"):
            with self.subTest(fault=fault):
                result, done = self.run_create_step([other], fault)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("not made public", result.stdout)
                self.assertEqual(done, ["create --draft --verify-tag"])

    def test_without_an_answer_from_github_nothing_is_made(self):
        # "list": only the list of releases fails. Nothing may take that for "no higher version".
        for fault in ("offline", "list", "empty list"):
            with self.subTest(fault=fault):
                result, done = self.run_create_step(fault=fault)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual((done, result.output), ([], ""))

    def test_a_draft_left_by_an_earlier_try_is_made_anew_and_a_persons_is_left_alone(self):
        result, done = self.run_create_step([self.a_release(True, names=("a.dmg",))])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(done, ["delete 5", "create --draft --verify-tag", "public 77 make_latest=true", "newest=true"])
        result, done = self.run_create_step([self.a_release(True, author="somebody")])
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(done, [])

    def test_a_public_release_must_match_byte_for_byte_and_is_never_changed(self):
        # Re-signing changes the DMG, so a name-only check could publish an
        # appcast signature for bytes that were never released.
        result, done = self.run_create_step([self.a_release(False)])
        self.assertEqual((result.returncode, done), (0, ["newest=true"]), result.stderr)
        changed = self.a_release(False)
        changed["assets"][0]["digest"] = "sha256:" + "0" * 64
        for release in (changed, self.a_release(False, names=("a.dmg",)), self.a_release(False, names=("a.dmg", "b.zip", "c"))):
            result, done = self.run_create_step([release])
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(done, [])

    def test_latest_and_the_feeds_never_go_back_to_an_older_version(self):
        upload = next(step for step in steps(self.jobs["publish"]) if step["name"] == "Upload appcast")
        self.assertEqual(upload["if"], "steps.release.outputs.newest == 'true'")
        public = lambda *tags: [self.a_release(False, tag=tag, number=n) for n, tag in enumerate(tags, 10)]
        # By number, not by letter; a higher version's draft and other tags don't count.
        below = [*public("v9.8.6", "v9.7.10", "v99.0.0-1"), self.a_release(True, tag="v10.0.0", number=9)]
        for others, newest in ((below, "true"), (public("v9.8.10"), "false"), (public("v9.8.6", "v10.0.0"), "false")):
            with self.subTest(others=[other["tag_name"] for other in others]):
                result, done = self.run_create_step(others)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(done, ["create --draft --verify-tag", f"public 77 make_latest={newest}", f"newest={newest}"])
                # A re-run, when it is out already.
                result, done = self.run_create_step([*others, self.a_release(False)])
                self.assertEqual((result.returncode, done), (0, [f"newest={newest}"]), result.stderr)

    def test_a_tag_that_moved_since_the_build_is_not_published(self):
        for tag in ("other", "gone"):
            for releases in ((), (self.a_release(True),), (self.a_release(False),)):
                with self.subTest(tag=tag, releases=len(releases)):
                    result, done = self.run_create_step(releases, tag=tag)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn("these files are from ours", result.stdout)
                    self.assertEqual(done, [])
            # While the files were on their way.
            result, done = self.run_create_step(tag=f"ours {tag}")
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(done, ["create --draft --verify-tag"])

    def test_only_checked_files_are_published(self):
        check, publish = self.jobs["check-release"], self.jobs["publish"]
        self.assertIn("check-release", publish["needs"])
        self.assertEqual(check["permissions"], {"contents": "read"})
        self.assertIn('node .github/scripts/check-release.mjs dist build "$VERSION"', run_text(check))
        # The same downloads, by YAML alias, then the comparison before anything is written.
        downloads = [step for step in steps(check) if step.get("uses", "").startswith("actions/download-artifact@")]
        self.assertEqual(steps(publish)[:len(downloads)], downloads)
        names = [step["name"] for step in steps(publish)[len(downloads):]]
        self.assertEqual(names, ["Compare with the checked files", "Create GitHub Release", "Upload appcast"])

        compare = steps(publish)[len(downloads)]
        self.assertEqual(compare["env"], {"CHECKED": "${{ needs.check-release.outputs.files }}"})
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for folder, name in (("dist", "a.dmg"), ("dist", "B.zip"), ("build", "appcast.xml")):
                (root / folder).mkdir(exist_ok=True)
                (root / folder / name).write_text(name)
            line = lambda path: f"{hashlib.sha256((root / path).read_bytes()).hexdigest()}  {path}"
            good = [line("dist/a.dmg"), line("dist/B.zip"), line("build/appcast.xml")]
            run = lambda checked: subprocess.run(["bash", "-e", "-c", compare["run"]], cwd=root, capture_output=True, text=True,
                                                 env={**os.environ, "CHECKED": "\n".join(checked)}).returncode
            self.assertEqual(run(good), 0)
            for bad in ([], good[1:], good + ["0" * 64 + "  dist/c"], ["0" * 64 + "  dist/a.dmg", *good[1:]]):
                self.assertNotEqual(run(bad), 0)

    def test_the_finished_dmg_is_checked_after_its_last_change_and_before_the_feed_signs_it(self):
        for job, after in (("sign-macos", "Sign DMG with Sparkle Ed25519"), ("sign-candidate", "Refuse a candidate of a version that is out")):
            with self.subTest(job=job):
                names = [step.get("name") for step in steps(self.jobs[job])]
                at = names.index("Check the finished DMG")
                self.assertEqual((names[at - 1], names[at + 1]), ("Notarize DMG", after))
                env = self.jobs[job]["env"]
                self.assertEqual(env["VERSION"], "${{ needs.version.outputs.raw }}")
                self.assertEqual(env["BUILD_NUMBER"], "${{ needs.version.outputs.build_number }}")

    def test_the_finished_dmg_must_be_from_our_own_team(self):
        check = (ROOT / ".github/scripts/check-macos-dmg.sh").read_text()
        team = re.search(r"^team=(\w+)$", check, re.M).group(1)
        export = (ROOT / "apps/purepoint-macos/ExportOptions.plist").read_text()
        self.assertIn(f"<key>teamID</key>\n\t<string>{team}</string>", export)
        self.assertEqual(set(re.findall(r"DEVELOPMENT_TEAM = (\w+);", PBXPROJ.read_text())), {team})
        self.assertIn('certificate leaf[subject.OU] = \\"$team\\""', check)
        for line in ('check "$signer" "$dmg"', 'check "$signer and identifier'):
            self.assertIn(line, check)

    def test_artifacts_outlive_an_environment_approval_wait(self):
        for name in ("build-macos", "sign-macos"):
            for step in steps(self.jobs[name]):
                if step.get("uses", "").startswith("actions/upload-artifact@"):
                    with self.subTest(job=name):
                        self.assertGreaterEqual(step["with"]["retention-days"], 14)

    def test_create_dmg_is_fetched_by_commit(self):
        env = self.jobs["sign-macos"]["env"]
        self.assertRegex(env["CREATE_DMG_COMMIT"], r"^[0-9a-f]{40}$")
        self.assertRegex(env["CREATE_DMG_SHA256"], r"^[0-9a-f]{64}$")
        self.assertNotIn("refs/tags", run_text(self.jobs["sign-macos"]))

    def test_jobs_with_write_scopes_run_no_repository_code(self):
        for name in ("attest", "publish"):
            for step in steps(self.jobs[name]):
                with self.subTest(job=name, step=step.get("name")):
                    self.assertFalse(step.get("uses", "").startswith("actions/checkout@"))
                    self.assertNotIn("run", step if name == "attest" else {})

    def test_secrets_reach_only_the_protected_signing_jobs(self):
        signers = {"sign-macos", "sign-candidate", "sign-linux", "sign-windows"}
        for name in signers:
            with self.subTest(job=name):
                if name == "sign-windows":
                    # Its dry run (workflow_dispatch) gets no environment and no secrets.
                    job = self.jobs[name]
                    self.assertEqual(job["environment"], "${{ github.event_name == 'push' && 'release' || '' }}")
                    expressions = re.findall(r"\$\{\{[^}]*\}\}", json.dumps(job))
                    gated = [e for e in expressions if "secrets." in e]
                    self.assertTrue(gated)
                    for expression in gated:
                        self.assertRegex(expression, r"^\$\{\{ github\.event_name == 'push' && secrets\.[A-Z_]+ \|\| '' \}\}$")
                else:
                    self.assertEqual(self.jobs[name]["environment"], "release")
                self.assertFalse(holds(self.jobs[name]["if"], "push", "refs/heads/main"))
        for name, job in self.jobs.items():
            if name not in signers:
                with self.subTest(job=name):
                    self.assertNotIn("secrets.", json.dumps(job))

    def test_nothing_is_published_before_it_is_signed_and_attested(self):
        self.assertTrue({"sign-macos", "sign-linux", "sign-windows", "attest", "sbom"} <= set(self.jobs["publish"]["needs"]))
        self.assertTrue({"sign-macos", "linux", "sign-windows", "sbom", "check-release"} <= set(self.jobs["attest"]["needs"]))

    def test_every_release_binary_has_provenance_and_sbom_attestations(self):
        attests = [step for step in steps(self.jobs["attest"]) if step.get("uses", "").startswith("actions/attest@")]
        provenance = [step["with"] for step in attests if "sbom-path" not in step["with"]]
        self.assertEqual(len(provenance), 1)
        self.assertIn("dist/*.tar.gz", provenance[0]["subject-path"])
        self.assertIn("dist/*.dmg", provenance[0]["subject-path"])
        sboms = {re.search(r"\}-(.+)\.cdx\.json$", step["with"]["sbom-path"]).group(1): step["with"]["subject-path"]
                 for step in attests if "sbom-path" in step["with"]}
        self.assertEqual(set(sboms), {"pu-cli", "pu-engine"})
        for name in ("pu-cli", "pu-engine"):
            self.assertIn("dist/*.tar.gz", sboms[name])
            self.assertIn("dist/*.dmg", sboms[name])

    def test_sboms_cover_the_rust_binaries(self):
        sbom = run_text(self.jobs["sbom"])
        self.assertIn("cargo cyclonedx --format json", sbom)
        self.assertIn("--target all", sbom)
        self.assertIn("for crate in pu-cli pu-engine", sbom)
        self.assertRegex(self.jobs["sbom"]["env"]["CARGO_CYCLONEDX_VERSION"], r"^\d+\.\d+\.\d+$")
        self.assertIn('--locked cargo-cyclonedx --version "$CARGO_CYCLONEDX_VERSION"', sbom)

    def test_linux_archives_are_signed_with_the_release_key(self):
        sign = next(step for step in steps(self.jobs["sign-linux"]) if step.get("name") == "Sign archives")
        self.assertEqual(sign["env"], {"RELEASE_MINISIGN_KEY": "${{ secrets.RELEASE_MINISIGN_KEY }}"})
        self.assertEqual(sign["run"], ".github/scripts/sign-archives.sh dist/*.tar.gz")
        self.assertNotIn("continue-on-error", sign)
        self.assertRegex(INSTALL.read_text(), r'(?m)^RELEASE_PUBLIC_KEY="RWS[A-Za-z0-9+/]{53}"$')

    def sign(self, env, openssl=None):
        """sign-archives.sh over one file: its result, and the files that are there afterwards."""
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            (work / "tmp").mkdir()
            (work / "dist").mkdir()
            (work / "dist/a.zip").write_text("an archive")
            path = os.environ["PATH"]
            if openssl:
                (work / "bin").mkdir()
                (work / "bin/openssl").write_text(openssl)
                (work / "bin/openssl").chmod(0o755)
                path = f"{work / 'bin'}:{path}"
            result = subprocess.run([str(SCRIPTS / "sign-archives.sh"), str(work / "dist/a.zip")], capture_output=True,
                                    text=True, env={"PATH": path, "TMPDIR": str(work / "tmp"), **env})
            self.assertEqual(os.listdir(work / "tmp"), [], "a key was left behind")
            return result, sorted(os.listdir(work / "dist"))

    @unittest.skipIf(OLD_OPENSSL, "needs OpenSSL 3 or later")
    def test_a_dry_run_signs_with_a_key_of_its_own_and_leaves_no_signature(self):
        result, files = self.sign({"TRIAL": "true"})
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(result.stdout.count("OpenSSL accepts all 1 signatures"), 2)
        self.assertEqual(files, ["a.zip"])

    @unittest.skipIf(OLD_OPENSSL, "needs OpenSSL 3 or later")
    def test_a_release_without_the_right_key_stops(self):
        result, files = self.sign({})
        self.assertEqual((result.returncode, files), (1, ["a.zip"]))
        self.assertIn("RELEASE_MINISIGN_KEY is not set", result.stdout)
        other = subprocess.run(["openssl", "genpkey", "-algorithm", "ed25519"], check=True, capture_output=True, text=True).stdout
        result, files = self.sign({"RELEASE_MINISIGN_KEY": other})
        self.assertEqual((result.returncode, files), (1, ["a.zip"]))
        self.assertIn("does not match the public key", result.stdout)

    @unittest.skipIf(OLD_OPENSSL, "needs OpenSSL 3 or later")
    def test_an_openssl_that_signs_otherwise_stops_before_the_key_is_written(self):
        real = shutil.which("openssl")
        # As if a later version hashed otherwise when it signs: no signature of its own checks out.
        odd = f'''#!/bin/sh
case "$*" in "pkeyutl -sign"*) "{real}" rand 64 ;; *) exec "{real}" "$@" ;; esac
'''
        result, files = self.sign({"RELEASE_MINISIGN_KEY": "never looked at"}, odd)
        self.assertEqual((result.returncode, files), (1, ["a.zip"]))
        self.assertIn("doesn't sign as install.sh checks it", result.stdout)
        self.assertNotIn("does not match", result.stdout)

    def test_appcast_is_signed_by_the_update_key_holder(self):
        sign = run_text(self.jobs["sign-macos"])
        self.assertIn('sign_update" build/appcast/appcast.xml --ed-key-file -', sign)
        self.assertIn('sign_update" --verify build/appcast/appcast.xml --ed-key-file -', sign)
        publish = run_text(self.jobs["publish"])
        self.assertNotIn("<rss", publish)
        plist = INFO_PLIST.read_text()
        for key in ("SURequireSignedFeed", "SUVerifyUpdateBeforeExtraction"):
            with self.subTest(key=key):
                self.assertRegex(plist, rf"<key>{key}</key>\s*<true/>")

    def run_notes_step(self, changelog, version="9.8.7"):
        notes = next(step for step in steps(self.jobs["version"]) if step.get("id") == "notes")
        with tempfile.TemporaryDirectory() as directory:
            workspace = Path(directory)
            (workspace / "CHANGELOG.md").write_text(changelog)
            output = workspace / "output"
            result = subprocess.run(
                ["bash", "-e", "-o", "pipefail", "-c", notes["run"]],
                cwd=workspace, capture_output=True, text=True,
                env={**os.environ, "GITHUB_OUTPUT": str(output), "RELEASE_VERSION": version},
            )
            return result, (output.read_text() if output.exists() else "")

    def upgrade_notice(self):
        changelog = (ROOT / "CHANGELOG.md").read_text()
        start = changelog.index("## Upgrading from ")
        return changelog[start:changelog.index("\n## [", start) + 1]

    def test_release_notes_come_from_the_tagged_changelog(self):
        version = self.jobs["version"]
        checkout = next(step for step in steps(version) if step.get("name") == "Checkout changelog")
        notes = next(step for step in steps(version) if step.get("id") == "notes")
        self.assertTrue(checkout["uses"].startswith("actions/checkout@"))
        # A candidate can come before its section is dated.
        self.assertEqual(checkout["if"], TAG_ONLY)
        self.assertEqual(notes["if"], checkout["if"])
        self.assertEqual(notes["env"]["RELEASE_VERSION"], "${{ steps.version.outputs.raw }}")
        self.assertEqual(version["outputs"]["release_notes"], "${{ steps.notes.outputs.release_notes }}")

        notice = self.upgrade_notice()
        changelog = (
            "# Changelog\n\n" + notice + "\n## [Unreleased]\n\n### Added\n- Not yet shipped.\n\n"
            "## [9.8.7] — 2026-12-07\n\n### Added\n- Shipped in this release.\n\n"
            "## [9.8.6] — 2026-12-01\n\n### Fixed\n- Shipped earlier.\n"
        )
        result, output = self.run_notes_step(changelog)
        self.assertEqual(result.returncode, 0, result.stderr)
        first, *body, last = output.splitlines()
        self.assertEqual(first, f"release_notes<<{last}")
        notes_text = "\n".join(body)
        self.assertTrue(notes_text.startswith("## What's new in v9.8.7\n\n### Added\n- Shipped in this release.\n\n"))
        self.assertNotIn("Not yet shipped", notes_text)
        self.assertNotIn("Shipped earlier", notes_text)
        self.assertNotIn("## [", notes_text)
        self.assertIn("## Upgrading from before v0.14.0", notes_text)
        self.assertIn("## Upgrading from v0.15", notes_text)
        self.assertIn("pu mesh leave --forget-root", notes_text)
        self.assertIn("`pu migrate-worktrees --all --apply`", notes_text)
        self.assertIn("once after the entire", notes_text)
        self.assertIn("any pending recovery from the earlier conversion", notes_text)

    def test_a_tag_without_a_changelog_section_fails_before_building(self):
        notice = self.upgrade_notice()
        for changelog in (
            "# Changelog\n\n" + notice + "\n## [Unreleased]\n\n### Added\n- Everything.\n",
            "# Changelog\n\n" + notice + "\n## [9.8.7] — 2026-12-07\n\n## [9.8.6]\n\n- Older.\n",
            "# Changelog\n\n" + notice + "\n## [9.8.70] — 2026-12-07\n\n- Other version.\n",
        ):
            with self.subTest(changelog=changelog[-60:]):
                result, output = self.run_notes_step(changelog)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("no entries under '## [9.8.7]'", result.stdout)
                self.assertEqual(output, "")

    def test_the_migration_notice_stays_in_the_release_notes(self):
        changelog = "# Changelog\n\n## [Unreleased]\n\n## [9.8.7]\n\n- Shipped.\n"
        result, _ = self.run_notes_step(changelog)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("missing the worktree migration notice", result.stdout)

    def test_all_release_surfaces_receive_the_same_release_notes(self):
        source = "${{ needs.version.outputs.release_notes }}"
        publish = steps(self.jobs["publish"])
        create, upload = publish[-2:]
        self.assertEqual(create["env"]["RELEASE_NOTES"], source)
        self.assertIn('gh release create "$TAG" dist/*', create["run"])
        self.assertIn('--notes "$(printf', create["run"])
        self.assertIn('"$RELEASE_NOTES" "$GH_REPO" "$TAG"', create["run"])
        self.assertNotIn("--generate-notes", create["run"])
        self.assertIn("gh release upload appcast", upload["run"])

        windows = next(step for step in steps(self.jobs["sign-windows"])
                       if "node scripts/sign-release-feed.mjs" in step.get("run", ""))
        self.assertTrue(windows["env"]["PUREPOINT_RELEASE_NOTES"].startswith(source + "\n\n"))

        macos = next(step for step in steps(self.jobs["sign-macos"])
                     if step.get("name") == "Generate and sign appcast")
        self.assertEqual(macos["env"]["RELEASE_NOTES"], source)
        notice = "## Upgrade\n\nRun `pu --project <folder> migrate-worktrees` after A & B."
        with tempfile.TemporaryDirectory() as directory:
            workspace = Path(directory)
            signer = workspace / "sparkle/bin/sign_update"
            signer.parent.mkdir(parents=True)
            signer.write_text(
                '#!/bin/bash\n'
                'if [[ "$1" == "--verify" ]]; then cmp "$2" signed-input.xml; '
                'else cp "$1" signed-input.xml; fi\n'
            )
            signer.chmod(0o755)
            subprocess.run(
                ["bash", "-e", "-o", "pipefail", "-c", macos["run"]],
                check=True, cwd=workspace, env={
                    **os.environ, "RELEASE_NOTES": notice, "RUNNER_TEMP": directory,
                    "VERSION": "0.14.0", "BUILD_NUMBER": "1400", "SPARKLE_ED25519_KEY": "stub-key",
                    "ED_SIGNATURE": "fixture-signature", "LENGTH": "123",
                },
            )
            appcast = workspace / "build/appcast/appcast.xml"
            description = ET.parse(appcast).find("channel/item/description")
            self.assertEqual(description.text, notice)
            self.assertEqual(description.attrib, {
                "{http://www.andymatuschak.org/xml-namespaces/sparkle}format": "markdown",
            })
            self.assertEqual(appcast.read_bytes(), (workspace / "signed-input.xml").read_bytes())

    def test_dmg_creation_failures_are_not_ignored(self):
        create = next(step["run"] for step in steps(self.jobs["sign-macos"]) if step.get("name") == "Create DMG")
        self.assertNotIn("|| true", create)
        self.assertIn("|| STATUS=$?", create)
        self.assertIn('hdiutil verify "$DMG_PATH"', create)
        self.assertIn("exit 1", create)

    def test_build_job_produces_an_unsigned_app(self):
        archive = run_text(self.jobs["build-macos"])
        self.assertIn("CODE_SIGN_IDENTITY=-", archive)
        self.assertIn("CODE_SIGNING_REQUIRED=NO", archive)

    def test_the_apps_daemon_reports_the_apps_version(self):
        script = PBXPROJ.read_text().split("shellScript = ", 1)[1]
        release, debug = script.split("cargo build --manifest-path", 1)[0], script.split(r"\nelse\n", 1)[1]
        export = r'export PU_RELEASE_VERSION=\"$MARKETING_VERSION\"'
        self.assertLess(release.index(export), release.index("cargo build --release"))
        self.assertNotIn("PU_RELEASE_VERSION", debug.split("\n", 1)[0])
        proof = load(RELEASE_PROOF)["jobs"]["archive"]
        for job, version in ((self.jobs["build-macos"], "$VERSION"), (proof, "$APP_VERSION")):
            runs = run_text(job)
            self.assertIn(f'MARKETING_VERSION="{version}"', runs)
            self.assertRegex(runs, rf'smoke-macos-app\.sh \\\n.*PurePoint\.app"? "{re.escape(version)}"')
            self.assertLess(runs.index("xcodebuild archive"), runs.index("smoke-macos-app.sh"))

    def test_release_builds_restore_no_cache(self):
        for name, job in self.jobs.items():
            for step in steps(job):
                with self.subTest(job=name, step=step.get("name") or step.get("uses")):
                    self.assertNotRegex(step.get("uses", ""), r"(rust-cache|actions/cache)@")
                    self.assertNotIn("cache", step.get("with") or {})

    def test_signing_identity_is_restricted_and_removed(self):
        sign = run_text(self.jobs["sign-macos"])
        imports = [line for line in sign.splitlines() if "security import" in line or line.strip().startswith("-x ")]
        self.assertTrue(imports)
        joined = " ".join(imports)
        self.assertIn("-T /usr/bin/codesign", joined)
        self.assertIn(" -x ", f" {joined} ")
        self.assertNotRegex(joined, r"(^|\s)-A(\s|$)")
        self.assertRegex(sign, r"set-keychain-settings -lut (\d{1,3}|1[0-7]\d\d) ")
        cleanup = steps(self.jobs["sign-macos"])[-1]
        self.assertEqual(cleanup["if"], "always()")
        self.assertIn('security delete-keychain "$KEYCHAIN_PATH"', cleanup["run"])
        self.assertIn('rm -f "$CERT_PATH"', cleanup["run"])

    def test_sparkle_tools_match_the_linked_framework_and_are_verified(self):
        resolved = json.loads(PACKAGE_RESOLVED.read_text())
        linked = next(pin["state"]["version"] for pin in resolved["pins"] if pin["identity"] == "sparkle")
        env = self.jobs["sign-macos"]["env"]
        self.assertEqual(str(env["SPARKLE_VERSION"]), linked)
        self.assertRegex(env["SPARKLE_SHA256"], r"^[0-9a-f]{64}$")
        install = next(step["run"] for step in steps(self.jobs["sign-macos"]) if step.get("name") == "Install Sparkle tools")
        self.assertIn("curl -fsSL", install)
        self.assertIn("shasum -a 256 -c", install)

    def test_downloaded_tools_are_checksum_verified(self):
        for line in run_text(self.jobs["sign-macos"]).splitlines():
            if "curl " in line:
                self.assertIn("-fsSL", line)
        self.assertEqual(self.text.count("curl -fsSL"), self.text.count("shasum -a 256 -c"))
        self.assertNotIn("brew install", run_text(self.jobs["sign-macos"]))

    def test_update_key_output_is_not_logged(self):
        sign = run_text(self.jobs["sign-macos"])
        for line in sign.splitlines():
            if "SPARKLE_ED25519_KEY" in line or "SIGN_OUTPUT" in line:
                with self.subTest(line=line.strip()):
                    self.assertRegex(line, r"\|\s*(sed|\"\$RUNNER_TEMP/sparkle/bin/sign_update\")")

    def test_only_the_update_feed_is_ever_replaced(self):
        for line in self.text.splitlines():
            if "--clobber" in line:
                with self.subTest(line=line.strip()):
                    self.assertIn(line.strip(), {
                        "gh release upload appcast build/appcast.xml --clobber",
                        "gh release upload appcast build/latest-windows.json --clobber",
                    })

    # --- Windows (DIST-009, WIN-10.4) ---

    def test_windows_builds_both_architectures_without_secrets(self):
        build = self.jobs["windows"]
        self.assertEqual(build["permissions"], {"contents": "read"})
        self.assertEqual(build["needs"], "version")
        self.assertEqual(build["runs-on"], "windows-latest")
        self.assertEqual(
            {(leg["arch"], leg["target"]) for leg in build["strategy"]["matrix"]["include"]},
            {("x64", "x86_64-pc-windows-msvc"), ("arm64", "aarch64-pc-windows-msvc")},
        )
        bundle = next(step for step in steps(build) if step.get("name") == "Build CLI and installer")
        self.assertEqual(bundle["run"], 'node scripts/build-release.mjs --arch "$ARCH" --version "$VERSION"')
        # The public key is a repository variable; signing keys never reach the build.
        self.assertEqual(bundle["env"], {"TAURI_UPDATER_PUBKEY": "${{ vars.TAURI_UPDATER_PUBKEY }}"})
        self.assertIn("rustup target add", run_text(build))
        package = run_text(build)
        self.assertIn('NAME="purepoint-${VERSION}-${TARGET}"', package)
        self.assertIn('SETUP="PurePoint_${VERSION}_${ARCH}-setup.exe"', package)
        self.assertIn("ZipFile]::CreateFromDirectory", package)
        smoke = next(step for step in steps(build) if "install.ps1" in step.get("run", ""))
        self.assertEqual(smoke["if"], "matrix.arch == 'x64'")
        self.assertIn("-InstallDir $dir", smoke["run"])
        # Windows artifacts never match the Linux jobs' `purepoint-*` download pattern.
        uploads = [step["with"]["name"] for step in steps(build) if step.get("uses", "").startswith("actions/upload-artifact@")]
        self.assertEqual(uploads, ["windows-build-${{ matrix.arch }}"])
        for step in steps(build):
            self.assertNotIn("${{", step.get("run", ""))

    def test_windows_archives_are_signed_with_the_key_both_install_scripts_embed(self):
        job = self.jobs["sign-windows"]
        self.assertEqual(set(job["needs"]), {"version", "windows"})
        sign = next(step for step in steps(job) if step.get("name") == "Sign archives")
        self.assertEqual(sign["env"], {
            "RELEASE_MINISIGN_KEY": "${{ github.event_name == 'push' && secrets.RELEASE_MINISIGN_KEY || '' }}",
            "TRIAL": "${{ github.event_name == 'workflow_dispatch' }}",
        })
        # Also in a dry run: this step stopped v0.23.0, where it ran for the first time.
        self.assertNotIn("if", sign)
        self.assertNotIn("continue-on-error", sign)
        self.assertEqual(sign["run"], 'PATH="/usr/bin:$PATH" .github/scripts/sign-archives.sh dist/*.zip dist/*-setup.exe')
        self.assertRegex(INSTALL_PS1.read_text(), r"(?m)^\$ReleasePublicKey = 'RWS[A-Za-z0-9+/]{53}'$")
        ps1_key = re.search(r"(?m)^\$ReleasePublicKey = '(.*)'$", INSTALL_PS1.read_text()).group(1)
        sh_key = re.search(r'(?m)^RELEASE_PUBLIC_KEY="(.*)"$', INSTALL.read_text()).group(1)
        self.assertEqual(ps1_key, sh_key)
        # Checksums are rewritten after Authenticode changes the bytes, before minisign signs them.
        names = [step.get("name") for step in steps(job)]
        self.assertLess(names.index("Authenticode-sign archives and installers"), names.index("Write checksums"))
        self.assertLess(names.index("Write checksums"), names.index("Sign archives"))
        self.assertLess(names.index("Sign archives"), names.index("Sign installers for the updater and write latest-windows.json"))

    def test_the_daemons_version_is_read_from_the_finished_windows_files(self):
        # thirdhand takes a daemon's word by this number, so a release without it mustn't go out.
        job = self.jobs["sign-windows"]
        names = [step.get("name") for step in steps(job)]
        read = names.index("Read pu-engine.exe's version from the finished files")
        self.assertLess(names.index("Authenticode-sign archives and installers"), read)
        self.assertLess(read, names.index("Write checksums"))
        step = steps(job)[read]
        self.assertNotIn("if", step)
        self.assertNotIn("continue-on-error", step)
        self.assertEqual(step["run"], "./.github/scripts/check-windows-version.ps1 -Version $env:VERSION -Dist dist")

    def test_authenticode_runs_only_with_a_certificate_and_leaves_none_behind(self):
        job = self.jobs["sign-windows"]
        check = next(step for step in steps(job) if step.get("id") == "authenticode")
        self.assertEqual(check["env"], {"WINDOWS_CERTIFICATE_PFX": "${{ github.event_name == 'push' && secrets.WINDOWS_CERTIFICATE_PFX || '' }}"})
        self.assertIn("::warning", check["run"])
        sign = next(step for step in steps(job) if step.get("name") == "Authenticode-sign archives and installers")
        self.assertEqual(sign["if"], "steps.authenticode.outputs.enabled == 'true'")
        self.assertIn("signtool", sign["run"])
        self.assertIn("/tr $env:TIMESTAMP_URL", sign["run"])
        self.assertIn("verify /pa", sign["run"])
        self.assertIn("finally", sign["run"])
        self.assertIn("Remove-Item $pfx", sign["run"])
        cleanup = steps(job)[-1]
        self.assertEqual(cleanup["if"], "always()")
        self.assertIn("authenticode.pfx", cleanup["run"])

    def test_windows_update_feed_is_signed_checked_and_replaces_only_its_own_asset(self):
        job = self.jobs["sign-windows"]
        feed = next(step for step in steps(job) if step.get("name") == "Sign installers for the updater and write latest-windows.json")
        self.assertEqual(feed["env"]["TAURI_SIGNING_PRIVATE_KEY"], "${{ github.event_name == 'push' && secrets.TAURI_SIGNING_PRIVATE_KEY || '' }}")
        self.assertEqual(feed["env"]["TAURI_UPDATER_PUBKEY"], "${{ vars.TAURI_UPDATER_PUBKEY }}")
        self.assertIn("node scripts/sign-release-feed.mjs", feed["run"])
        self.assertIn("_x64-setup.exe", feed["run"])
        self.assertIn("_arm64-setup.exe", feed["run"])
        upload = next(step for step in steps(job) if step.get("name") == "Upload Windows update feed")
        self.assertEqual(upload["with"]["name"], "windows-appcast")
        self.assertIn("hashFiles('build/appcast/latest-windows.json')", upload["if"])
        # Without it the release stops at check-release, so no version goes out that
        # Windows is never offered.
        self.assertIn("gh release upload appcast build/latest-windows.json --clobber", run_text(self.jobs["publish"]))

    def test_windows_release_is_attested_and_published(self):
        for name in ("attest", "publish"):
            with self.subTest(job=name):
                downloads = [step["with"] for step in steps(self.jobs[name]) if step.get("uses", "").startswith("actions/download-artifact@")]
                self.assertIn({"name": "windows-release", "path": "dist"}, downloads)
        attests = [step["with"] for step in steps(self.jobs["attest"]) if step.get("uses", "").startswith("actions/attest@")]
        for attest in attests:
            with self.subTest(sbom=attest.get("sbom-path")):
                self.assertIn("dist/*-setup.exe", attest["subject-path"])
        provenance = next(attest for attest in attests if "sbom-path" not in attest)
        self.assertIn("dist/*.zip", provenance["subject-path"])
        release = next(step for step in steps(self.jobs["sign-windows"]) if step.get("name") == "Upload Windows release")
        self.assertEqual(release["with"]["name"], "windows-release")
        for pattern in ("dist/*.zip", "dist/*.zip.sha256", "dist/*-setup.exe", "dist/*.minisig"):
            self.assertIn(pattern, release["with"]["path"].split())


if __name__ == "__main__":
    unittest.main()
