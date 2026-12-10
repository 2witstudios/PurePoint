// The PATH Pi runs with (MESH-ISSUE.28): fixed system folders on macOS and Linux; on Windows
// the inherited PATH, so Git installed in a custom folder is still found.
import test from "node:test";
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { copyFileSync, mkdirSync, mkdtempSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { promisify } from "node:util";
import { piChildPath } from "./platform.js";

test("on macOS and Linux, Pi gets pu's folder and the fixed system folders only", () => {
  const [key, value] = piChildPath(
    { PATH: "/Users/me/.cargo/bin:/opt/homebrew/bin" },
    "/opt/pu/bin/pu",
    "darwin",
  );
  assert.equal(key, "PATH");
  assert.equal(value, "/opt/pu/bin:/usr/bin:/bin:/usr/sbin:/sbin");
});

test("on Windows, Pi keeps the inherited PATH after pu's folder", () => {
  const env = {
    Path: "C:\\Windows\\System32;D:\\Tools\\Git\\bin;;C:\\Windows",
  };
  const [key, value] = piChildPath(env, "C:\\PurePoint\\bin\\pu.exe", "win32");
  assert.equal(key, "Path", "reuses the inherited key, so there is only one");
  assert.equal(
    value,
    "C:\\PurePoint\\bin;C:\\Windows\\System32;D:\\Tools\\Git\\bin;C:\\Windows",
  );
});

test("on Windows with no inherited PATH, Pi gets pu's folder", () => {
  assert.deepEqual(piChildPath({}, "C:\\PurePoint\\bin\\pu.exe", "win32"), [
    "PATH",
    "C:\\PurePoint\\bin",
  ]);
});

// Pi's own shell lookup, with Git Bash in a custom folder and no ProgramFiles variables, so
// only the inherited PATH can lead Pi to it.
test(
  "on Windows, Pi finds Git Bash in a custom folder through the kept PATH",
  { skip: process.platform !== "win32" },
  async (t) => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "pi-custom-git-"));
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    const gitBin = path.join(dir, "Tools", "Git", "bin");
    mkdirSync(gitBin, { recursive: true });
    // Pi only checks that bash.exe exists; any executable stands in for it. Git's folder
    // comes before System32, where Windows runners may also have WSL's bash.exe.
    const system32 = path.join(process.env.SystemRoot, "System32");
    copyFileSync(
      path.join(system32, "whoami.exe"),
      path.join(gitBin, "bash.exe"),
    );
    const env = {
      SystemRoot: process.env.SystemRoot,
      Path: `${gitBin};${system32}`,
    };
    const [key, value] = piChildPath(
      env,
      path.join(dir, "pu", "pu.exe"),
      "win32",
    );
    const shell = new URL(
      "../node_modules/@earendil-works/pi-coding-agent/dist/utils/shell.js",
      import.meta.url,
    );
    const { stdout } = await promisify(execFile)(
      process.execPath,
      [
        "--input-type=module",
        "-e",
        `const {getShellConfig}=await import(${JSON.stringify(shell.href)});console.log(getShellConfig().shell)`,
      ],
      { env: { ...env, [key]: value } },
    );
    assert.equal(
      stdout.trim().toLowerCase(),
      path.join(gitBin, "bash.exe").toLowerCase(),
    );
  },
);
