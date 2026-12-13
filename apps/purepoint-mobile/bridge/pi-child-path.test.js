// The PATH Pi runs with (MESH-ISSUE.28): fixed system folders on macOS and Linux; on Windows
// the inherited PATH, with Git Bash's folder first, so Git installed in a custom folder is
// found ahead of WSL's bash.exe in System32.
import test from "node:test";
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import {
  copyFileSync,
  mkdirSync,
  mkdtempSync,
  realpathSync,
  rmSync,
} from "node:fs";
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
  const [key, value] = piChildPath(
    env,
    "C:\\PurePoint\\bin\\pu.exe",
    "win32",
    () => false,
  );
  assert.equal(key, "Path", "reuses the inherited key, so there is only one");
  assert.equal(
    value,
    "C:\\PurePoint\\bin;C:\\Windows\\System32;D:\\Tools\\Git\\bin;C:\\Windows",
  );
});

test("on Windows with no inherited PATH, Pi gets pu's folder", () => {
  assert.deepEqual(
    piChildPath({}, "C:\\PurePoint\\bin\\pu.exe", "win32", () => false),
    ["PATH", "C:\\PurePoint\\bin"],
  );
});

// Git's installer puts only <Git>\cmd on PATH; bash.exe is in <Git>\bin.
test("on Windows, Git Bash's folder goes ahead of System32", () => {
  const files = new Set([
    "D:\\Tools\\Git\\cmd\\git.exe",
    "D:\\Tools\\Git\\bin\\bash.exe",
  ]);
  const [, value] = piChildPath(
    { Path: "C:\\Windows\\System32;D:\\Tools\\Git\\cmd" },
    "C:\\PurePoint\\bin\\pu.exe",
    "win32",
    (file) => files.has(file),
  );
  assert.equal(
    value,
    "C:\\PurePoint\\bin;D:\\Tools\\Git\\bin;C:\\Windows\\System32;D:\\Tools\\Git\\cmd",
  );
});

test("on Windows, git.exe in <Git>\\mingw64\\bin also leads to Git Bash", () => {
  const files = new Set([
    "D:\\Git\\mingw64\\bin\\git.exe",
    "D:\\Git\\bin\\bash.exe",
  ]);
  const [, value] = piChildPath(
    { PATH: "D:\\Git\\mingw64\\bin" },
    "C:\\pu.exe",
    "win32",
    (file) => files.has(file),
  );
  assert.equal(value, "C:\\;D:\\Git\\bin;D:\\Git\\mingw64\\bin");
});

// Pi's own shell lookup, with Git in a custom folder laid out as the installer leaves it
// (only <Git>\cmd on PATH, after System32, where WSL's bash.exe may be) and no ProgramFiles
// variables, so only the PATH Pi is given can lead it to Git Bash.
test(
  "on Windows, Pi finds Git Bash in a custom folder ahead of System32",
  { skip: process.platform !== "win32" },
  async (t) => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "pi-custom-git-"));
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    const git = path.join(dir, "Tools", "Git");
    const gitCmd = path.join(git, "cmd");
    const gitBin = path.join(git, "bin");
    mkdirSync(gitCmd, { recursive: true });
    mkdirSync(gitBin, { recursive: true });
    // Pi only checks that bash.exe exists; any executable stands in for git.exe and bash.exe.
    const system32 = path.join(process.env.SystemRoot, "System32");
    const whoami = path.join(system32, "whoami.exe");
    copyFileSync(whoami, path.join(gitCmd, "git.exe"));
    copyFileSync(whoami, path.join(gitBin, "bash.exe"));
    const env = {
      SystemRoot: process.env.SystemRoot,
      Path: `${system32};${gitCmd}`,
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
    // The temp folder may come back as an 8.3 short name (RUNNER~1), so compare real paths.
    assert.equal(
      realpathSync.native(stdout.trim()).toLowerCase(),
      realpathSync.native(path.join(gitBin, "bash.exe")).toLowerCase(),
    );
  },
);
