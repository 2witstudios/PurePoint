import test from "node:test";
import assert from "node:assert/strict";
import {
  mkdtemp,
  rm,
  lstat,
  mkdir,
  symlink,
  writeFile,
} from "node:fs/promises";
import http from "node:http";
import path from "node:path";
import os from "node:os";
import { platformDefaults, hostLabel } from "./platform.js";
import { serveAdmin } from "./admin.js";
// Skipped on Windows (WIN-9.1): POSIX paths, modes and Unix sockets (Unix only).
const unixOnly = {
  skip:
    process.platform === "win32" &&
    "POSIX paths, modes and Unix sockets (Unix only)",
};

test(
  "platform defaults: XDG state on Linux, Application Support on the Mac",
  unixOnly,
  () => {
    const linux = platformDefaults({
      platform: "linux",
      env: {},
      home: "/home/u",
    });
    assert.equal(
      linux.stateDirectory,
      "/home/u/.local/state/purepoint/point-guard",
    );
    assert.equal(linux.adminTransport, "unix");
    assert.equal(linux.hostKind, "linux");
    assert.equal(
      platformDefaults({
        platform: "linux",
        env: { XDG_STATE_HOME: "/s" },
        home: "/home/u",
      }).stateDirectory,
      "/s/purepoint/point-guard",
    );
    // A relative XDG value is ignored, never resolved against cwd.
    assert.equal(
      platformDefaults({
        platform: "linux",
        env: { XDG_STATE_HOME: "s" },
        home: "/home/u",
      }).stateDirectory,
      "/home/u/.local/state/purepoint/point-guard",
    );
    const mac = platformDefaults({
      platform: "darwin",
      env: {},
      home: "/Users/u",
    });
    assert.equal(
      mac.stateDirectory,
      "/Users/u/Library/Application Support/PurePoint/PointGuard",
    );
    assert.equal(mac.adminTransport, "tcp");
  },
);

test("host label is the first DNS label with only conservative characters", () => {
  assert.equal(hostLabel("build-box.tail1234.ts.net", "linux"), "build-box");
  assert.equal(hostLabel("<script>", "linux"), "script");
  assert.equal(hostLabel("…", "linux"), "linux-host");
});

function request(
  socketPath,
  { token, body = { operation: "status" }, headers = {} },
) {
  return new Promise((resolve, reject) => {
    const data = JSON.stringify(body);
    const req = http.request(
      {
        socketPath,
        path: "/admin/v1",
        method: "POST",
        headers: {
          "content-type": "application/json",
          "content-length": Buffer.byteLength(data),
          ...(token ? { authorization: `Bearer ${token}` } : {}),
          ...headers,
        },
      },
      (res) => {
        let text = "";
        res.on("data", (c) => (text += c));
        res.on("end", () =>
          resolve({ status: res.statusCode, body: JSON.parse(text) }),
        );
      },
    );
    req.on("error", reject);
    req.end(data);
  });
}

test(
  "owner admin over a Unix socket: private dir, 0600 socket under a permissive umask, token still required",
  unixOnly,
  async () => {
    const root = await mkdtemp(path.join(os.tmpdir(), "pg-admin-"));
    const socketPath = path.join(root, "admin", "admin.sock");
    const previous = process.umask(0o000);
    let admin;
    try {
      // A stale admin dir (even with foreign content) is replaced, never reused.
      await mkdir(path.join(root, "admin"), { mode: 0o777 });
      await writeFile(path.join(root, "admin", "planted"), "x");
      const token = "t".repeat(43);
      admin = await serveAdmin({
        token,
        dispatch: async () => ({ ok: 1 }),
        socketPath,
      });
      process.umask(previous);
      assert.equal((await lstat(path.join(root, "admin"))).mode & 0o777, 0o700);
      assert.equal((await lstat(socketPath)).mode & 0o777, 0o600);
      await assert.rejects(lstat(path.join(root, "admin", "planted")));
      assert.equal(admin.socket, socketPath);
      assert.equal(admin.url, undefined);
      assert.equal((await request(socketPath, {})).status, 401);
      assert.equal(
        (await request(socketPath, { token: "x".repeat(43) })).status,
        401,
      );
      assert.equal(
        (await request(socketPath, { token, headers: { origin: "http://e" } }))
          .status,
        403,
      );
      const ok = await request(socketPath, { token });
      assert.equal(ok.status, 200);
      assert.deepEqual(ok.body.result, { ok: 1 });
      await admin.shutdown();
      admin = null;
      await assert.rejects(lstat(path.join(root, "admin")));
    } finally {
      process.umask(previous);
      await admin?.shutdown();
      await rm(root, { recursive: true, force: true });
    }
  },
);

test(
  "owner admin refuses a symlinked admin directory target",
  unixOnly,
  async () => {
    const root = await mkdtemp(path.join(os.tmpdir(), "pg-admin-"));
    const elsewhere = await mkdtemp(path.join(os.tmpdir(), "pg-elsewhere-"));
    try {
      // rm removes the symlink itself (not the target), then a fresh dir is made.
      await symlink(elsewhere, path.join(root, "admin"));
      const admin = await serveAdmin({
        token: "t".repeat(43),
        dispatch: async () => ({}),
        socketPath: path.join(root, "admin", "admin.sock"),
      });
      const info = await lstat(path.join(root, "admin"));
      assert.ok(info.isDirectory() && !info.isSymbolicLink());
      await lstat(elsewhere);
      await admin.shutdown();
    } finally {
      await rm(root, { recursive: true, force: true });
      await rm(elsewhere, { recursive: true, force: true });
    }
  },
);

test("owner admin socket path must be absolute and fit sun_path", async () => {
  await assert.rejects(
    serveAdmin({
      token: "t".repeat(43),
      dispatch: async () => ({}),
      socketPath: "relative/admin.sock",
    }),
    /absolute and short/,
  );
  await assert.rejects(
    serveAdmin({
      token: "t".repeat(43),
      dispatch: async () => ({}),
      socketPath: "/" + "a".repeat(120) + "/admin.sock",
    }),
    /absolute and short/,
  );
});
