// Loaded with `node --import` by `npm test` (MESH-ISSUE.9). The lock and runtime tests run the
// real Point Guard lock helper from POINT_GUARD_LOCK_HELPER_PATH, which CI builds and exports.
// A local run without it used to fail four tests with lock_helper_missing; it now builds the
// helper and exports its path, so local runs match CI. The build goes through
// scripts/heavy-build.sh (the host build lock), so npm test never races a lane's cargo build;
// a helper already built and newer than its sources is used as is, with no lock or disk floor.
import { execFileSync } from "node:child_process";
import { existsSync, readdirSync, statSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

/** Newest modification time under `path` (a file or a directory tree), skipping `target`. */
function newestMtime(path) {
  if (!existsSync(path)) return 0;
  const stat = statSync(path);
  if (!stat.isDirectory()) return stat.mtimeMs;
  let newest = 0;
  for (const entry of readdirSync(path)) {
    if (entry === "target" || entry.startsWith(".")) continue;
    newest = Math.max(newest, newestMtime(join(path, entry)));
  }
  return newest;
}

/**
 * The helper cargo already built, when it is newer than every input it is built from (its
 * crate, the workspace crates it uses, the workspace manifest and lockfile, and the pinned
 * toolchain). Then the build, and with it heavy-build.sh's lock and free-disk floor, is
 * skipped.
 */
function currentHelper(root) {
  const target = process.env.CARGO_TARGET_DIR || join(root, "target");
  const binary = join(
    target,
    "debug",
    process.platform === "win32"
      ? "pu-point-guard-lock.exe"
      : "pu-point-guard-lock",
  );
  if (!existsSync(binary)) return undefined;
  const inputs = [
    "crates/pu-cli",
    "crates/pu-core",
    "crates/pu-transport",
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
  ];
  const newestInput = Math.max(
    ...inputs.map((input) => newestMtime(join(root, input))),
  );
  return statSync(binary).mtimeMs >= newestInput ? binary : undefined;
}

if (!process.env.POINT_GUARD_LOCK_HELPER_PATH) {
  const root = fileURLToPath(new URL("../../..", import.meta.url));
  const built = currentHelper(root);
  if (built) {
    console.error(`test-lock-helper: using the current ${built} (no build)`);
    process.env.POINT_GUARD_LOCK_HELPER_PATH = built;
  }
}

if (!process.env.POINT_GUARD_LOCK_HELPER_PATH) {
  const root = fileURLToPath(new URL("../../..", import.meta.url));
  console.error(
    "test-lock-helper: building pu-point-guard-lock through scripts/heavy-build.sh (host build lock; waits if another build holds it)",
  );
  let messages;
  try {
    messages = execFileSync(
      "bash",
      [
        "scripts/heavy-build.sh",
        "cargo",
        "build",
        "--locked",
        "--quiet",
        "--message-format=json",
        "-p",
        "pu-cli",
        "--bin",
        "pu-point-guard-lock",
      ],
      { cwd: root, encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] },
    );
  } catch (error) {
    // heavy-build.sh or cargo has already said why on stderr (75: under the free-disk floor).
    console.error(
      `test-lock-helper: building the lock helper failed (exit ${error.status ?? error.signal})`,
    );
    process.exit(1);
  }
  const executable = messages
    .split("\n")
    .filter(Boolean)
    .map((line) => JSON.parse(line))
    .find(
      (message) =>
        message.reason === "compiler-artifact" &&
        message.target?.name === "pu-point-guard-lock" &&
        message.executable,
    )?.executable;
  if (!executable) {
    throw new Error("cargo built no pu-point-guard-lock executable");
  }
  process.env.POINT_GUARD_LOCK_HELPER_PATH = executable;
}
