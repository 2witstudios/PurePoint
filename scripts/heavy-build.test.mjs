// scripts/heavy-build.sh: a nested call under the held lock runs straight through, and a stale
// marker never bypasses the lock. Run with `node --test scripts/heavy-build.test.mjs`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const script = fileURLToPath(new URL("./heavy-build.sh", import.meta.url));

function env(dir, extra = {}) {
  const base = {
    ...process.env,
    PU_HEAVY_BUILD_LOCK: join(dir, "heavy.lock"),
    PU_HEAVY_BUILD_MIN_FREE_GIB: "0",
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
