// Loaded with `node --import` by `npm test` (MESH-ISSUE.9). The lock and runtime tests run the
// real Point Guard lock helper from POINT_GUARD_LOCK_HELPER_PATH, which CI builds and exports.
// A local run without it used to fail four tests with lock_helper_missing; it now builds the
// helper (an incremental, targeted cargo build) and exports its path, so local runs match CI.
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";

if (!process.env.POINT_GUARD_LOCK_HELPER_PATH) {
  const root = fileURLToPath(new URL("../../..", import.meta.url));
  const messages = execFileSync(
    "cargo",
    [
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
