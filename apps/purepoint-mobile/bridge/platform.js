import os from "node:os";
import path from "node:path";
import { existsSync } from "node:fs";
import { pipeNameForSocket } from "./pipe-name.js";

/** Host differences live here; the rest of the bridge is platform-neutral. */
export function platformDefaults({
  platform = process.platform,
  env = process.env,
  home = os.homedir(),
} = {}) {
  if (platform === "linux") {
    const state =
      env.XDG_STATE_HOME && path.isAbsolute(env.XDG_STATE_HOME)
        ? env.XDG_STATE_HOME
        : path.join(home, ".local/state");
    return {
      hostKind: "linux",
      stateDirectory: path.join(state, "purepoint/point-guard"),
      adminTransport: "unix",
      discoverTailnet: true,
    };
  }
  if (platform === "win32") {
    const local =
      env.LOCALAPPDATA && path.win32.isAbsolute(env.LOCALAPPDATA)
        ? env.LOCALAPPDATA
        : path.win32.join(home, "AppData", "Local");
    return {
      hostKind: "windows",
      // Made private with a protected owner-only ACL (acl.js), not a mode.
      stateDirectory: path.win32.join(local, "PurePoint", "point-guard"),
      // Token-guarded named pipe; see ownerPipeName.
      adminTransport: "pipe",
      // Like the Mac, the app discovers the address and passes PI_MOBILE_HOST;
      // headless `pu phone` asks the bridge to discover it, as on Linux.
      discoverTailnet: env.POINT_GUARD_DISCOVER_TAILNET === "1",
    };
  }
  return {
    hostKind: "mac",
    stateDirectory: path.join(
      home,
      "Library/Application Support/PurePoint/PointGuard",
    ),
    adminTransport: "tcp",
    // The Mac app discovers the address and passes PI_MOBILE_HOST.
    discoverTailnet: false,
  };
}

/** Short, display-only host label: first DNS label, conservative characters. */
export function hostLabel(hostname = os.hostname(), hostKind = "mac") {
  const label = String(hostname)
    .split(".")[0]
    .replace(/[^A-Za-z0-9-]/g, "")
    .slice(0, 63);
  return (
    label ||
    (hostKind === "linux"
      ? "linux-host"
      : hostKind === "windows"
        ? "windows-pc"
        : "mac")
  );
}

/** Host-specific recovery copy for owner-facing errors. */
export function hostCopy(hostKind) {
  if (hostKind === "windows")
    return {
      host: "this PC",
      unreachable:
        "Connect Tailscale and select this PC’s tailnet address before pairing.",
      reinstall: "Reinstall the complete PurePoint app.",
    };
  return hostKind === "linux"
    ? {
        host: "this host",
        unreachable:
          "No tailnet address. Connect Tailscale (`tailscale up`), then run `pu phone status`.",
        reinstall: "Reinstall phone access with `pu phone install`.",
      }
    : {
        host: "this Mac",
        unreachable:
          "Connect Tailscale and select this Mac’s tailnet address before pairing.",
        reinstall: "Reinstall the complete PurePoint app.",
      };
}

/**
 * Windows owner channel: `\\.\pipe\purepoint-<hash16>-pointguard-owner`,
 * hashed (WINAPP-003) over `<state>\admin.sock` so each state directory gets
 * its own pipe. Pipe names are global, so the bearer token stays required.
 */
export function ownerPipeName(stateDirectory) {
  return pipeNameForSocket(
    path.win32.join(stateDirectory, "admin.sock"),
    "pointguard-owner",
  );
}

/**
 * The PATH for Pi and the tools it runs, as a [key, value] pair. `pu`'s folder always comes
 * first. On macOS and Linux the rest is the fixed system folders, as before. Windows has no
 * such folders, so the inherited PATH is kept there; without it Pi could not find Git Bash
 * installed outside Program Files, nor `where` to look for it (MESH-ISSUE.28).
 *
 * Git's installer puts only `<Git>\cmd` on PATH, not `<Git>\bin`, where bash.exe is. With
 * WSL installed, the first bash.exe on PATH is then WSL's launcher in System32, so Pi would
 * run commands through WSL. The Git Bash folder of the first `git.exe` on PATH therefore
 * goes ahead of the inherited PATH. Windows keys are case-insensitive, so the inherited
 * key's own spelling (often `Path`) is reused rather than adding a second one.
 */
export function piChildPath(
  env,
  pu,
  platform = process.platform,
  exists = existsSync,
) {
  if (platform !== "win32")
    return [
      "PATH",
      [path.dirname(pu), "/usr/bin", "/bin", "/usr/sbin", "/sbin"].join(":"),
    ];
  const key =
    Object.keys(env).find((name) => name.toUpperCase() === "PATH") ?? "PATH";
  const inherited = (env[key] ?? "").split(";").filter(Boolean);
  const gitBash = gitBashFolder(inherited, exists);
  return [
    key,
    [path.win32.dirname(pu), ...(gitBash ? [gitBash] : []), ...inherited].join(
      ";",
    ),
  ];
}

/** The `bin` folder holding Git Bash for the first `git.exe` on `folders`, if any. */
function gitBashFolder(folders, exists) {
  for (const folder of folders) {
    if (!exists(path.win32.join(folder, "git.exe"))) continue;
    // git.exe lives in <Git>\cmd (the installer's PATH entry), <Git>\bin or
    // <Git>\mingw64\bin; bash.exe in <Git>\bin.
    for (const root of [
      path.win32.dirname(folder),
      path.win32.dirname(path.win32.dirname(folder)),
    ]) {
      const bin = path.win32.join(root, "bin");
      if (exists(path.win32.join(bin, "bash.exe"))) return bin;
    }
    return undefined;
  }
  return undefined;
}
