"""Frees disk by trimming idle worktree Rust targets (MESH-ISSUE.70).

    python3 scripts/trim_targets.py [label]

heavy-build.sh and local-gate.sh run it when the host is under their free-disk floor, then
check again. Worktrees live in each project's home under `~/.pu/worktrees/<home>/` (#594,
`pu_core::worktree_layout`); a checkout whose daemon has not moved them yet still has them in
`<project>/.pu/worktrees/`. In every worktree target in either that no cargo or rustc is
using, it removes each profile's `incremental` directory and the `deps` files not modified
for 6 hours; cargo rebuilds what it needs. It prints what it freed, one line per target, to
stderr. It never follows a link and never touches anything outside those directories.

PU_TRIM_WORKTREES overrides this checkout's worktrees directory and PU_TRIM_HOMES the
homes root (tests). With PU_TRIM_WORKTREES set and PU_TRIM_HOMES not, no homes are scanned.
"""

from __future__ import annotations

import argparse
import fcntl
import os
import stat
import subprocess
import sys
import time
from pathlib import Path

DEPS_MAX_AGE_SECONDS = 6 * 3600
# Processes whose working directory or arguments put a target in use.
BUILD_TOOLS = {"cargo", "rustc", "rustdoc", "clippy-driver", "cargo-clippy", "rust-analyzer"}
GIB = 1024**3


def worktrees_dir() -> Path | None:
    override = os.environ.get("PU_TRIM_WORKTREES")
    if override:
        return Path(override)
    try:
        common = subprocess.run(
            ["git", "-C", str(Path(__file__).resolve().parent), "rev-parse",
             "--path-format=absolute", "--git-common-dir"],
            capture_output=True, text=True, check=True,
        ).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return None
    return Path(common).parent / ".pu" / "worktrees"


def homes_root() -> Path | None:
    """`~/.pu/worktrees`, holding each project's worktree home (#594)."""
    override = os.environ.get("PU_TRIM_HOMES")
    if override:
        return Path(override)
    if os.environ.get("PU_TRIM_WORKTREES"):
        return None
    return Path.home() / ".pu" / "worktrees"


def worktree_dirs() -> list[tuple[Path, str]]:
    """(directory whose children are worktrees, label prefix): this checkout's legacy
    `.pu/worktrees`, then every home under the homes root. A home is a real directory
    (never a link) directly in the root; its `.trash` and markers are not worktrees."""
    found = []
    legacy = worktrees_dir()
    if legacy is not None:
        found.append((legacy, ""))
    root = homes_root()
    if root is not None and root.is_dir() and not root.is_symlink():
        for home in sorted(root.iterdir()):
            if home.name.startswith(".") or home.is_symlink() or not home.is_dir():
                continue
            found.append((home, home.name + "/"))
    return found


def build_processes() -> list[tuple[str, list[str]]]:
    """(working directory, arguments) of every running cargo/rustc-family process."""
    try:
        listing = subprocess.run(
            ["ps", "-axww", "-o", "pid=,comm="], capture_output=True, text=True, check=True
        ).stdout
    except (OSError, subprocess.CalledProcessError):
        return []
    found = []
    for line in listing.splitlines():
        pid, _, comm = line.strip().partition(" ")
        if os.path.basename(comm.strip()) not in BUILD_TOOLS or not pid.isdigit():
            continue
        found.append((process_cwd(pid), process_args(pid)))
    return found


def process_args(pid: str) -> list[str]:
    try:
        return subprocess.run(
            ["ps", "-ww", "-o", "args=", "-p", pid], capture_output=True, text=True
        ).stdout.split()
    except OSError:
        return []


def process_cwd(pid: str) -> str:
    try:
        return os.readlink(f"/proc/{pid}/cwd")
    except OSError:
        pass
    try:
        out = subprocess.run(
            ["lsof", "-a", "-p", pid, "-d", "cwd", "-Fn"], capture_output=True, text=True
        ).stdout
    except OSError:
        return ""
    return next((line[1:] for line in out.splitlines() if line.startswith("n")), "")


def inside(path: str, root: Path) -> bool:
    if not path.startswith("/"):
        return False
    try:
        Path(os.path.realpath(path)).relative_to(root)
    except ValueError:
        return False
    return True


def in_use(worktree: Path, processes: list[tuple[str, list[str]]]) -> bool:
    """Whether a build tool runs in, or names a path in, `worktree`, or cargo holds a
    build lock in its target."""
    for cwd, args in processes:
        if inside(cwd, worktree) or any(
            inside(arg.partition("=")[2] or arg, worktree) for arg in args
        ):
            return True
    target = worktree / "target"
    # Cargo's build lock sits in each profile: target/<profile> or target/<triple>/<profile>.
    locks = [*target.glob("*/.cargo-lock"), *target.glob("*/*/.cargo-lock")]
    return any(lock_held(lock) for lock in locks)


def lock_held(path: Path) -> bool:
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
    except OSError:
        return False
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        return True
    except OSError:
        return False
    finally:
        os.close(fd)  # releases the lock if this took it
    return False


def profile_dirs(target: Path) -> list[Path]:
    """`target/<profile>` and `target/<triple>/<profile>`: those holding `deps`."""
    found = []
    for first in target.iterdir():
        if first.is_symlink() or not first.is_dir():
            continue
        if (first / "deps").is_dir() or (first / "incremental").is_dir():
            found.append(first)
        else:
            found.extend(
                second for second in first.iterdir()
                if not second.is_symlink() and second.is_dir()
                and ((second / "deps").is_dir() or (second / "incremental").is_dir())
            )
    return found


def remove_tree(root: Path, keep_newer_than: float | None) -> int:
    """Removes the files under `root` (all of them, or those older than the cutoff) and
    the directories left empty; returns the bytes freed. Links are removed, never
    followed."""
    if root.is_symlink() or not root.is_dir():
        return 0
    freed = 0
    for dirpath, dirnames, filenames in os.walk(root, topdown=False, followlinks=False):
        for name in filenames + [d for d in dirnames if os.path.islink(os.path.join(dirpath, d))]:
            path = os.path.join(dirpath, name)
            try:
                info = os.lstat(path)
                if keep_newer_than is not None and info.st_mtime >= keep_newer_than:
                    continue
                os.unlink(path)
                # A file still linked elsewhere (target/debug/pu-engine is deps/pu_engine-…)
                # frees nothing.
                if info.st_nlink == 1:
                    freed += info.st_blocks * 512
            except OSError:
                continue
        if Path(dirpath) != root or keep_newer_than is None:
            try:
                os.rmdir(dirpath)
            except OSError:
                pass
    return freed


def trim(worktrees: Path, processes, now: float) -> list[tuple[Path, int | None]]:
    """(target, bytes freed, or None when skipped as in use) for each worktree target."""
    results = []
    if worktrees.is_symlink() or not worktrees.is_dir():
        return results
    root = Path(os.path.realpath(worktrees))
    for worktree in sorted(root.iterdir()):
        if worktree.name.startswith("."):  # a home's .trash
            continue
        target = worktree / "target"
        if worktree.is_symlink() or target.is_symlink() or not target.is_dir():
            continue
        if not inside(str(target), root):
            continue
        if in_use(worktree, processes):
            results.append((target, None))
            continue
        freed = 0
        for profile in profile_dirs(target):
            freed += remove_tree(profile / "incremental", None)
            freed += remove_tree(profile / "deps", now - DEPS_MAX_AGE_SECONDS)
        results.append((target, freed))
    return results


def main() -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument(
        "label", nargs="?", default="trim-targets", help="starts each line it prints"
    )
    label = parser.parse_args().label
    dirs = worktree_dirs()
    if not dirs:
        print(f"{label}: no worktrees directory found; nothing trimmed", file=sys.stderr)
        return 0
    processes = build_processes()
    now = time.time()
    results = [
        (prefix, target, freed)
        for directory, prefix in dirs
        for target, freed in trim(directory, processes, now)
    ]
    total = 0
    for prefix, target, freed in results:
        name = prefix + target.parent.name
        if freed is None:
            print(f"{label}: kept {name}/target: a cargo or rustc is using it", file=sys.stderr)
        else:
            total += freed
            print(f"{label}: trimmed {name}/target: {freed / GIB:.1f} GiB", file=sys.stderr)
    print(f"{label}: freed {total / GIB:.1f} GiB from idle worktree targets", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
