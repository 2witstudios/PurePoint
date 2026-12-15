"""python3 -m unittest scripts/test_trim_targets.py"""

import fcntl
import os
import sys
import tempfile
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import trim_targets  # noqa: E402

OLD = time.time() - 7 * 3600


def write(path: Path, size: int = 4096, mtime: float | None = None) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b"x" * size)
    if mtime is not None:
        os.utime(path, (mtime, mtime))
    return path


class TrimTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.base = Path(os.path.realpath(self.tmp.name))
        self.worktrees = self.base / ".pu" / "worktrees"
        self.target = self.worktrees / "wt-a" / "target"

    def trim(self, processes=()):
        return dict(trim_targets.trim(self.worktrees, list(processes), time.time()))

    def test_given_an_idle_target_should_remove_incremental_and_old_deps_only(self):
        incremental = write(self.target / "debug/incremental/pu_engine-1/s-1/query.bin")
        old_dep = write(self.target / "debug/deps/libold-1.rlib", mtime=OLD)
        new_dep = write(self.target / "debug/deps/libnew-1.rlib")
        build = write(self.target / "debug/build/x/output", mtime=OLD)
        cross = write(self.target / "x86_64-pc-windows-msvc/debug/incremental/a/b.bin")
        freed = self.trim()[self.target]
        self.assertFalse(incremental.exists())
        self.assertFalse((self.target / "debug/incremental").exists())
        self.assertFalse(old_dep.exists())
        self.assertFalse(cross.exists())
        self.assertTrue(new_dep.exists())
        self.assertTrue((self.target / "debug/deps").is_dir())
        self.assertTrue(build.exists(), "only incremental and deps are trimmed")
        self.assertGreaterEqual(freed, 3 * 4096)

    def test_given_a_build_tool_working_in_the_worktree_should_keep_its_target(self):
        dep = write(self.target / "debug/deps/libold-1.rlib", mtime=OLD)
        result = self.trim([(str(self.worktrees / "wt-a/crates/pu-engine"), ["cargo", "test"])])
        self.assertIsNone(result[self.target])
        self.assertTrue(dep.exists())

    def test_given_a_rustc_writing_into_the_target_should_keep_it(self):
        dep = write(self.target / "debug/deps/libold-1.rlib", mtime=OLD)
        args = ["rustc", f"--out-dir={self.target}/debug/deps", "-C", "incremental"]
        result = self.trim([("/Users/me/.cargo/registry/src/x", args)])
        self.assertIsNone(result[self.target])
        self.assertTrue(dep.exists())

    def test_given_another_worktrees_build_should_still_trim_this_one(self):
        dep = write(self.target / "debug/deps/libold-1.rlib", mtime=OLD)
        result = self.trim([(str(self.worktrees / "wt-b"), ["cargo", "build"])])
        self.assertIsNotNone(result[self.target])
        self.assertFalse(dep.exists())

    def test_given_cargo_holding_the_build_lock_should_keep_the_target(self):
        dep = write(self.target / "debug/deps/libold-1.rlib", mtime=OLD)
        lock = write(self.target / "debug/.cargo-lock", size=0)
        with open(lock, "r") as held:
            fcntl.flock(held, fcntl.LOCK_EX)
            result = self.trim()
        self.assertIsNone(result[self.target])
        self.assertTrue(dep.exists())

    def test_given_links_should_remove_them_and_never_what_they_name(self):
        outside = write(self.base / "outside/keep.rlib", mtime=OLD)
        link = self.target / "debug/deps/link.rlib"
        link.parent.mkdir(parents=True)
        link.symlink_to(outside)
        os.utime(link, (OLD, OLD), follow_symlinks=False)
        dir_link = self.target / "debug/incremental"
        dir_link.symlink_to(self.base / "outside")
        self.trim()
        self.assertFalse(os.path.lexists(link))
        self.assertTrue(outside.exists())

    def test_given_a_target_linked_from_outside_the_worktrees_should_not_touch_it(self):
        elsewhere = self.base / "elsewhere/target"
        dep = write(elsewhere / "debug/deps/libold-1.rlib", mtime=OLD)
        (self.worktrees / "wt-a").mkdir(parents=True)
        self.target.symlink_to(elsewhere)
        self.assertEqual(self.trim(), {})
        self.assertTrue(dep.exists())

    def test_given_no_worktrees_directory_should_trim_nothing(self):
        self.assertEqual(self.trim(), {})


if __name__ == "__main__":
    unittest.main()
