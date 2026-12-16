// Clean-environment proof of a packaged Linux bridge payload (`--layout dir`).
//
//   node prove-linux-runtime.mjs <payload-dir> [<pu>] [--in-place]
//
// Copies the payload out of the checkout (unless --in-place, for a payload
// install.sh already put in ~/.pu/pointguard), then launches it `--managed`
// with an empty HOME and a PATH holding no tools, the way `pu phone` does.
// Proves: manifest and payload-relative paths, private state/admin modes, the
// Unix-socket owner admin refusing any other token (the chat token included),
// the loopback desktop chat listener answering a WebSocket only with the local
// chat token and desktop client ID, one lock-helper-held store, the state lock
// refusing a second bridge, and the desktop identity and session surviving a
// restart. With a Linux `pu`, it also runs `pu phone status` against the
// running bridge. Phones reach the bridge only as mesh device sessions through
// the daemon, which this payload-only proof does not run.
import assert from "node:assert/strict";
import {
  readFile,
  mkdtemp,
  mkdir,
  rm,
  cp,
  stat,
  lstat,
  readdir,
  readlink,
  realpath,
} from "node:fs/promises";
import { spawn, execFileSync } from "node:child_process";
import { once } from "node:events";
import path from "node:path";
import { randomUUID } from "node:crypto";
import http from "node:http";
import { createRequire } from "node:module";

const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const args = process.argv.slice(2);
const inPlace = args.includes("--in-place");
const [sourceArg, puArg] = args.filter((a) => a !== "--in-place");
assert.ok(
  sourceArg,
  "usage: prove-linux-runtime.mjs <payload-dir> [<pu>] [--in-place]",
);
assert.equal(
  process.platform,
  "linux",
  "The Linux payload proof runs on Linux",
);
const source = path.resolve(sourceArg);
const pu = puArg ? path.resolve(puArg) : null;
// Short base: the admin socket path must stay under the 100-byte limit.
const folder = await mkdtemp(path.join("/tmp", "pg-linux-"));
let child;
try {
  const base = inPlace ? source : path.join(folder, "payload");
  if (!inPlace)
    await cp(source, base, { recursive: true, verbatimSymlinks: true });
  const manifest = JSON.parse(
    await readFile(path.join(base, "runtime-manifest.json"), "utf8"),
  );
  assert.equal(manifest.schemaVersion, 1);
  assert.equal(manifest.contractVersion, 1);
  assert.equal(manifest.layout, "linux");
  assert.match(manifest.puVersion, /^\d+\.\d+\.\d+$/);
  // The manifest names the Pi actually bundled.
  const bundledPi = JSON.parse(
    await readFile(
      path.join(
        base,
        "node_modules/@earendil-works/pi-coding-agent/package.json",
      ),
      "utf8",
    ),
  ).version;
  assert.equal(manifest.piVersion, bundledPi);
  assert.equal(manifest.libc, "glibc");
  assert.equal(
    manifest.architecture,
    { x64: "x64", arm64: "arm64" }[process.arch],
  );
  assert.equal(manifest.paths.node, "bin/node");
  assert.equal(manifest.paths.lockHelper, "bin/point-guard-lock");
  assert.equal(
    manifest.paths.pu,
    undefined,
    "Linux payloads run the installed pu",
  );
  assert.ok(
    !JSON.stringify(manifest).includes(".."),
    "Payload-relative paths only",
  );
  const node = path.join(base, manifest.paths.node);
  const entry = path.join(base, manifest.paths.entry);
  const lockHelper = path.join(base, manifest.paths.lockHelper);
  for (const file of [
    node,
    entry,
    lockHelper,
    path.join(base, manifest.paths.instructions),
    ...manifest.paths.skills.map((s) => path.join(base, s)),
  ]) {
    const info = await lstat(file);
    assert.ok(
      info.isFile() && !info.isSymbolicLink(),
      `${file} must be a regular file`,
    );
    assert.equal(
      info.mode & 0o022,
      0,
      `${file} must not be group/other-writable`,
    );
  }
  // Every entry `pu phone` might execute or load is a plain, owner-writable file.
  const walk = async (dir) => {
    for (const item of await readdir(dir, { withFileTypes: true })) {
      const full = path.join(dir, item.name);
      assert.ok(!item.isSymbolicLink(), `symlink in payload: ${full}`);
      assert.equal(
        (await lstat(full)).mode & 0o022,
        0,
        `writable by others: ${full}`,
      );
      if (item.isDirectory()) await walk(full);
    }
  };
  await walk(base);
  const version = execFileSync(node, ["--version"], {
    env: {},
    encoding: "utf8",
  }).trim();
  assert.equal(version, `v${manifest.nodeVersion}`);

  const home = path.join(folder, "home");
  await mkdir(home, { mode: 0o700 });
  // Where `pu phone` puts it: ${XDG_STATE_HOME:-~/.local/state}/purepoint/point-guard.
  const stateDir = path.join(home, ".local/state/purepoint/point-guard");
  const descriptorFile = path.join(stateDir, "admin.json");
  // The bridge only checks the pu path is executable; without a Linux pu, the
  // lock helper stands in so the payload alone can be proven.
  const puPath = pu ?? lockHelper;
  const environment = () => ({
    HOME: home,
    PATH: "/no-external-tools",
    POINT_GUARD_STATE_DIR: stateDir,
    POINT_GUARD_PU_PATH: puPath,
    POINT_GUARD_PU_HOME: path.join(home, ".pu"),
    POINT_GUARD_LOCK_HELPER_PATH: lockHelper,
    POINT_GUARD_INSTANCE_ID: randomUUID(),
    PI_SKIP_VERSION_CHECK: "1",
  });
  const puCli = (...argv) =>
    execFileSync(pu, ["phone", ...argv], {
      env: { HOME: home, PATH: "/usr/bin:/bin" },
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    });
  // ws comes from the payload itself, as the bridge loads it.
  const WebSocket = createRequire(entry)("ws");
  /** A desktop chat connection; rejects with the HTTP status of a refused upgrade. */
  const connect = (url, token, clientId) =>
    new Promise((resolve, reject) => {
      const ws = new WebSocket(url, {
        headers: {
          Authorization: `Bearer ${token}`,
          "X-PointGuard-Client-ID": clientId,
        },
      });
      let next = 0;
      ws.once("unexpected-response", (_req, res) => {
        reject(
          Object.assign(new Error("upgrade refused"), {
            status: res.statusCode,
          }),
        );
        ws.terminate();
      });
      ws.once("error", reject);
      ws.once("open", () => {
        ws.on("error", () => {});
        resolve({
          ws,
          call: (op, fields = {}) =>
            new Promise((done, fail) => {
              const id = `${op}-${++next}`;
              const timer = setTimeout(
                () => fail(new Error(`no receipt for ${op}`)),
                10000,
              );
              const listener = (bytes) => {
                const r = JSON.parse(bytes.toString());
                if (r.type === "receipt" && r.id === id) {
                  clearTimeout(timer);
                  ws.off("message", listener);
                  done(r);
                }
              };
              ws.on("message", listener);
              ws.send(
                JSON.stringify({ version: 1, id, op, clientId, ...fields }),
              );
            }),
        });
      });
    });

  const launch = async () => {
    const env = environment();
    let output = "";
    child = spawn(node, [entry, "--managed"], {
      env,
      cwd: home,
      stdio: ["ignore", "pipe", "pipe"],
    });
    child.stdout.on("data", (b) => (output += b));
    child.stderr.on("data", (b) => (output += b));
    child.on("error", () => {});
    let ready;
    for (let i = 0; i < 300 && !ready; i++) {
      if (child.exitCode !== null) {
        let failure;
        try {
          failure = JSON.parse(
            await readFile(path.join(stateDir, "error.json"), "utf8"),
          );
        } catch {}
        throw new Error(
          `Packaged bridge exited ${child.exitCode}: ${failure?.code ?? "no attributed failure"}; ${failure?.recovery ?? output}`,
        );
      }
      try {
        const d = JSON.parse(await readFile(descriptorFile, "utf8"));
        if (d.pid === child.pid && d.instanceId === env.POINT_GUARD_INSTANCE_ID)
          ready = d;
      } catch {}
      if (!ready) await pause(100);
    }
    assert.ok(ready, "Packaged bridge readiness missing");
    assert.equal(ready.phase, "ready");
    assert.equal(ready.hostKind, "linux");
    assert.equal(ready.cwd, home);
    assert.ok(ready.desktopClientId);
    assert.ok(ready.sessionId);
    assert.match(
      ready.nativeChatURL,
      /^ws:\/\/127\.0\.0\.1:\d+\/v1$/,
      "Desktop chat listens on loopback only",
    );
    assert.equal(
      ready.adminURL,
      undefined,
      "Linux admin is a Unix socket, never TCP",
    );
    assert.equal(ready.adminSocket, path.join(stateDir, "admin/admin.sock"));
    assert.equal((await stat(stateDir)).mode & 0o777, 0o700);
    assert.equal(
      (await lstat(path.dirname(ready.adminSocket))).mode & 0o777,
      0o700,
    );
    assert.equal((await lstat(ready.adminSocket)).mode & 0o777, 0o600);
    assert.ok((await lstat(ready.adminSocket)).isSocket());
    for (const file of [
      "admin.json",
      "admin-token",
      "desktop-chat-token",
      "runtime.json",
    ])
      assert.equal(
        (await stat(path.join(stateDir, file))).mode & 0o777,
        0o600,
        file,
      );
    const token = (
      await readFile(path.join(stateDir, "admin-token"), "utf8")
    ).trim();
    const chatToken = (
      await readFile(path.join(stateDir, "desktop-chat-token"), "utf8")
    ).trim();
    assert.notEqual(token, chatToken);
    assert.equal(
      output.includes(token),
      false,
      "Owner token must never be logged",
    );
    assert.equal(
      output.includes(chatToken),
      false,
      "Chat token must never be logged",
    );
    const request = (bearer, body) =>
      new Promise((resolve, reject) => {
        const payload = JSON.stringify(body);
        const req = http.request(
          {
            socketPath: ready.adminSocket,
            path: "/admin/v1",
            method: "POST",
            headers: {
              authorization: `Bearer ${bearer}`,
              "content-type": "application/json",
              "content-length": Buffer.byteLength(payload),
            },
          },
          (res) => {
            let text = "";
            res.on("data", (b) => (text += b));
            res.on("end", () =>
              resolve({ status: res.statusCode, body: JSON.parse(text) }),
            );
          },
        );
        req.on("error", reject);
        req.end(payload);
      });
    const admin = async (operation, extra = {}) => {
      const response = await request(token, { operation, ...extra });
      assert.equal(response.body.ok, true, JSON.stringify(response.body));
      return response.body.result;
    };
    return { ready, admin, request, token, chatToken, output: () => output };
  };
  const stop = async (context) => {
    const owned = child;
    const exited = once(owned, "exit");
    await context.admin("runtime.stop");
    const [code] = await exited;
    assert.equal(
      code,
      0,
      "An idle runtime.stop exits 0, so systemd does not restart it",
    );
    child = null;
  };
  /** The desktop chat listener: refuses anything but its own token and client ID, then serves chat. */
  const proveChat = async (context) => {
    const { nativeChatURL, desktopClientId, sessionId } = context.ready;
    for (const [bearer, clientId, status] of [
      [context.token, desktopClientId, 401],
      ["x".repeat(43), desktopClientId, 401],
      [context.chatToken, "another-client", 403],
    ])
      await assert.rejects(connect(nativeChatURL, bearer, clientId), (e) => {
        assert.equal(e.status, status);
        return true;
      });
    const desktop = await connect(
      nativeChatURL,
      context.chatToken,
      desktopClientId,
    );
    const synced = await desktop.call("sync");
    assert.equal(synced.ok, true, JSON.stringify(synced));
    assert.equal(synced.data.type, "snapshot");
    assert.equal(synced.data.sessionId, sessionId);
    desktop.ws.close();
    await once(desktop.ws, "close");
  };
  // Direct children of our own bridge running the packaged lock helper.
  const helperPath = await realpath(lockHelper);
  const lockHelpers = async (pid) => {
    const found = [];
    for (const name of await readdir("/proc")) {
      if (!/^\d+$/.test(name)) continue;
      try {
        const procStat = await readFile(`/proc/${name}/stat`, "utf8");
        const ppid = Number(
          procStat.slice(procStat.lastIndexOf(")") + 2).split(" ")[1],
        );
        if (
          ppid === pid &&
          (await readlink(`/proc/${name}/exe`)) === helperPath
        )
          found.push(Number(name));
      } catch {}
    }
    return found;
  };

  // 1. Owner admin, desktop chat, lock collision and `pu phone status`.
  const first = await launch();
  assert.equal(
    (await first.admin("status")).instanceId,
    first.ready.instanceId,
  );
  assert.ok(
    (await first.admin("providers")).providers.some(
      (p) => p.id === "anthropic",
    ),
  );
  // Only the owner token is owner authority; the chat token is not.
  for (const bearer of [first.chatToken, "x".repeat(43)])
    assert.equal(
      (await first.request(bearer, { operation: "status" })).status,
      401,
    );
  await proveChat(first);
  assert.equal(
    (await lockHelpers(child.pid)).length,
    1,
    "The runtime state is the one lock-helper-held store",
  );
  // The state lock refuses a second bridge; nothing is adopted.
  const collision = spawn(node, [entry, "--managed"], {
    env: environment(),
    cwd: home,
    stdio: "ignore",
  });
  assert.equal((await once(collision, "exit"))[0], 1);
  assert.equal(
    (await first.admin("status")).instanceId,
    first.ready.instanceId,
  );
  if (pu) {
    const status = JSON.parse(puCli("status", "--json"));
    assert.equal(status.pointGuard?.phase, "ready", JSON.stringify(status));
    assert.equal(status.pointGuard.instanceId, first.ready.instanceId);
    assert.equal(
      status.pointGuard.desktopClientId,
      first.ready.desktopClientId,
    );
    const text = puCli("status");
    assert.match(text, /^phase: +ready$/m, text);
    assert.ok(
      text.split("\n").some((l) => /^folder: +/.test(l) && l.endsWith(home)),
      text,
    );
  }
  await stop(first);

  // 2. Restart: the desktop identity, session and chat token survive.
  const second = await launch();
  assert.notEqual(second.ready.instanceId, first.ready.instanceId);
  assert.equal(second.ready.desktopClientId, first.ready.desktopClientId);
  assert.equal(second.ready.sessionId, first.ready.sessionId);
  assert.equal(second.chatToken, first.chatToken);
  assert.equal(second.token, first.token);
  await proveChat(second);
  await stop(second);
  console.log(
    `PASS ${inPlace ? "installed" : "relocated"} ${manifest.target} payload for pu ${manifest.puVersion}: empty HOME/stripped PATH, private Unix admin, owner token separation, loopback desktop chat, one held store, lock collision, identity and session across restart${pu ? ", pu phone status" : ""}.`,
  );
} finally {
  // Only this proof's own child may be signaled.
  if (child && child.exitCode === null) {
    const exited = once(child, "exit");
    child.kill("SIGTERM");
    await exited;
  }
  await rm(folder, { recursive: true, force: true });
}
