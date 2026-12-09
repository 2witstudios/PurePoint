// Loaded with `node --import` by `npm test` (MESH-ISSUE.9). The lock and runtime tests run the
// real Point Guard lock helper from POINT_GUARD_LOCK_HELPER_PATH, which CI builds and exports.
// A local run without it used to fail four tests with lock_helper_missing; it now builds the
// helper and exports its path, so local runs match CI. The build goes through
// scripts/heavy-build.sh (the host build lock), so npm test never races a lane's cargo build.
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";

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
