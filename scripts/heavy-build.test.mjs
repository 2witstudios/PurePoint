// scripts/heavy-build.sh: a nested call under the held lock runs straight through, and a stale
// marker never bypasses the lock; under the floor it trims idle worktree targets before
// refusing. Run with `node --test scripts/heavy-build.test.mjs`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const script = fileURLToPath(new URL("./heavy-build.sh", import.meta.url));

function env(dir, extra = {}) {
  const base = {
    ...process.env,
    PU_HEAVY_BUILD_LOCK: join(dir, "heavy.lock"),
    PU_HEAVY_BUILD_MIN_FREE_GIB: "0",
    // Never the host's real worktrees.
    PU_TRIM_WORKTREES: join(dir, "worktrees"),
  };
  delete base.PU_HEAVY_BUILD_HELD;
  return { ...base, ...extra };
}

test("given a nested call under the held lock, should run it without waiting", (t) => {
  const dir = mkdtempSync(join(tmpdir(), "heavy-build-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const run = spawnSync("bash", [script, "bash", script, "echo", "inner ran"], {
    env: env(dir),
    encoding: "utf8",
    timeout: 20_000,
  });
  assert.equal(
    run.error,
    undefined,
    "the nested call waited on its own holder",
  );
  assert.equal(run.status, 0, run.stderr);
  assert.match(run.stdout, /inner ran/);
  assert.doesNotMatch(run.stderr, /waiting for/);
});

test("given a stale marker and a lock held elsewhere, should still wait for the lock", async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "heavy-build-"));
  // Another heavy build holds the lock.
  const holder = spawn("bash", [script, "sleep", "30"], {
    env: env(dir),
    stdio: "ignore",
  });
  t.after(() => {
    holder.kill("SIGTERM");
    rmSync(dir, { recursive: true, force: true });
  });
  await new Promise((resolve) => setTimeout(resolve, 1_000));
  // A marker naming a process that is gone (pid 2^22 + 1 is never live) must not bypass it.
  const run = spawnSync("bash", [script, "echo", "should not run"], {
    env: env(dir, { PU_HEAVY_BUILD_HELD: "4194305" }),
    encoding: "utf8",
    timeout: 3_000,
  });
  assert.match(run.stderr, /heavy-build: waiting for/);
  assert.doesNotMatch(run.stdout ?? "", /should not run/);
});

test("given a marker whose pid now belongs to another process, should still wait for the lock", async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "heavy-build-"));
  const holder = spawn("bash", [script, "sleep", "30"], {
    env: env(dir),
    stdio: "ignore",
  });
  t.after(() => {
    holder.kill("SIGTERM");
    rmSync(dir, { recursive: true, force: true });
  });
  await new Promise((resolve) => setTimeout(resolve, 1_000));
  // A recycled pid: live, but not a heavy-build.sh (this test runner).
  const run = spawnSync("bash", [script, "echo", "should not run"], {
    env: env(dir, { PU_HEAVY_BUILD_HELD: String(process.pid) }),
    encoding: "utf8",
    timeout: 3_000,
  });
  assert.match(run.stderr, /heavy-build: waiting for/);
  assert.doesNotMatch(run.stdout ?? "", /should not run/);
});

test("given a live heavy-build.sh marker but its lock not held, should take the lock and check the disk", async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "heavy-build-"));
  // A heavy-build.sh using a different lock, so this run's lock is free.
  const other = spawn("bash", [script, "sleep", "30"], {
    env: env(dir, { PU_HEAVY_BUILD_LOCK: join(dir, "other.lock") }),
    stdio: "ignore",
  });
  t.after(() => {
    other.kill("SIGTERM");
    rmSync(dir, { recursive: true, force: true });
  });
  await new Promise((resolve) => setTimeout(resolve, 1_000));
  // An unreachable floor proves the disk check ran rather than being bypassed.
  const run = spawnSync("bash", [script, "echo", "should not run"], {
    env: env(dir, {
      PU_HEAVY_BUILD_HELD: String(other.pid),
      PU_HEAVY_BUILD_MIN_FREE_GIB: "999999999",
    }),
    encoding: "utf8",
    timeout: 10_000,
  });
  assert.equal(run.status, 75, run.stderr);
  assert.match(run.stderr, /heavy-build: refusing/);
  assert.doesNotMatch(run.stdout ?? "", /should not run/);
});

test("given less free disk than the floor, should trim idle worktree targets, say so and still refuse", (t) => {
  const dir = mkdtempSync(join(tmpdir(), "heavy-build-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const debug = join(dir, "worktrees", "wt-idle", "target", "debug");
  mkdirSync(join(debug, "incremental", "crate-1"), { recursive: true });
  writeFileSync(join(debug, "incremental", "crate-1", "query.bin"), "x".repeat(8192));
  mkdirSync(join(debug, "deps"), { recursive: true });
  const old = join(debug, "deps", "libold.rlib");
  const fresh = join(debug, "deps", "libfresh.rlib");
  writeFileSync(old, "x");
  writeFileSync(fresh, "x");
  const sevenHoursAgo = (Date.now() - 7 * 3600 * 1000) / 1000;
  utimesSync(old, sevenHoursAgo, sevenHoursAgo);
  const run = spawnSync("bash", [script, "echo", "should not run"], {
    env: env(dir, { PU_HEAVY_BUILD_MIN_FREE_GIB: "999999999" }),
    encoding: "utf8",
    timeout: 30_000,
  });
  assert.equal(run.status, 75, run.stderr);
  assert.match(run.stderr, /heavy-build: trimmed wt-idle\/target/);
  assert.match(run.stderr, /heavy-build: freed .* GiB from idle worktree targets/);
  assert.match(run.stderr, /heavy-build: refusing/);
  assert.equal(existsSync(join(debug, "incremental")), false);
  assert.equal(existsSync(old), false);
  assert.equal(existsSync(fresh), true);
  assert.doesNotMatch(run.stdout ?? "", /should not run/);
});

test("given a command that leaves a background child, should release the lock when the command exits", (t) => {
  const dir = mkdtempSync(join(tmpdir(), "heavy-build-"));
  const pidFile = join(dir, "orphan.pid");
  t.after(() => {
    try {
      process.kill(Number(readFileSync(pidFile, "utf8")), "SIGKILL");
    } catch {}
    rmSync(dir, { recursive: true, force: true });
  });
  // Like a git-daemon a test suite leaves behind: it outlives the command (MESH-ISSUE.72).
  const first = spawnSync(
    "bash",
    [script, "bash", "-c", `sleep 60 >/dev/null 2>&1 & echo $! > "${pidFile}"`],
    { env: env(dir), encoding: "utf8", timeout: 20_000 },
  );
  assert.equal(first.status, 0, first.stderr);
  const next = spawnSync("bash", [script, "echo", "next ran"], {
    env: env(dir),
    encoding: "utf8",
    timeout: 5_000,
  });
  assert.equal(next.error, undefined, "the orphan kept the lock");
  assert.doesNotMatch(next.stderr, /waiting for/);
  assert.match(next.stdout, /next ran/);
});
