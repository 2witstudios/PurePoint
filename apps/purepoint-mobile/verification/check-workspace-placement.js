// Run with the path to a separately built pu-engine. This fixture uses its own home and socket.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import {
  mkdtemp,
  mkdir,
  readFile,
  realpath,
  rename,
  rm,
  symlink,
  writeFile,
} from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { daemonRequest } from "../bridge/daemon.js";
import { workspaceLayout } from "../bridge/workspace-layout.js";

const [binary] = process.argv.slice(2);
assert.ok(binary, "Provide the path to the candidate pu-engine binary");
const fixture = await realpath(await mkdtemp(join(tmpdir(), "pp-placement-")));
const home = join(fixture, "home");
const projectId = join(home, "fixture");
const socket = join(fixture, "daemon.sock");
const env = { HOME: home, CFFIXED_USER_HOME: home, PATH: process.env.PATH };
const rpc = (packet) => daemonRequest(socket, packet, { timeout: 2000 });

async function checkLayoutAliases(layoutPath) {
  const layout = await rpc({ type: "fs_read", path: layoutPath });
  const packet = {
    type: "fs_write",
    path: layoutPath,
    data_base64: layout.data_base64,
    expected_modified_ms: layout.modified_ms,
  };
  const entryAlias = join(projectId, "layout-alias.json");
  await symlink(layoutPath, entryAlias);
  const lockPath = join(projectId, ".pu", ".workspaces.lock");
  // Python holds the same OS lock as the macOS app, in a separate process from the daemon.
  const holder = spawn(
    "python3",
    [
      "-c",
      `
import fcntl, sys
with open(sys.argv[1], 'rb') as lock:
    fcntl.flock(lock, fcntl.LOCK_EX)
    print('locked', flush=True)
    sys.stdin.read()
`,
      lockPath,
    ],
    { env, stdio: ["pipe", "pipe", "inherit"] },
  );
  const closed = once(holder, "close");
  try {
    const ready = await Promise.race([
      once(holder.stdout, "data").then(([data]) => data.toString().trim()),
      closed.then(() => "exited before locking"),
    ]);
    assert.equal(ready, "locked");
    const write = rpc({ ...packet, path: entryAlias });
    const stillLocked = Symbol("still locked");
    assert.equal(
      await Promise.race([write, delay(175, stillLocked)]),
      stillLocked,
    );
    assert.equal(
      (await rpc({ type: "fs_read", path: layoutPath })).modified_ms,
      layout.modified_ms,
    );
    holder.stdin.end();
    const committed = await write;
    assert.ok(committed.modified_ms > layout.modified_ms);

    const redirected = join(projectId, ".pu", "saved-layout.json");
    await rename(layoutPath, redirected);
    await symlink(redirected, layoutPath);
    await assert.rejects(
      rpc({ ...packet, expected_modified_ms: committed.modified_ms }),
      { daemonCode: "io_error", message: /must not be links/ },
    );
    assert.equal(
      (await readFile(redirected)).toString("base64"),
      layout.data_base64,
    );
    await rm(layoutPath);
    await rename(redirected, layoutPath);
    const layoutDirectory = join(projectId, ".pu");
    const redirectedDirectory = join(projectId, "saved-project-state");
    await rename(layoutDirectory, redirectedDirectory);
    await symlink(redirectedDirectory, layoutDirectory, "dir");
    await assert.rejects(
      rpc({ ...packet, expected_modified_ms: committed.modified_ms }),
      { daemonCode: "io_error", message: /must not be links/ },
    );
    assert.equal(
      (await readFile(layoutPath)).toString("base64"),
      layout.data_base64,
    );
    console.log(
      "A supported alias waited for a separate process to release the lock. Linked layout and .pu destinations were refused and kept their bytes.",
    );
  } finally {
    holder.stdin.end();
    await closed;
  }
}

let daemon;
let exited;
try {
  await mkdir(projectId, { recursive: true });
  execFileSync("git", ["init", "--quiet", projectId], { env });
  daemon = spawn(resolve(binary), ["--socket", socket], {
    env,
    cwd: home,
    stdio: ["ignore", "ignore", "inherit"],
  });
  exited = once(daemon, "close");
  // A cold debug daemon on a CI runner can take a few seconds to bind its socket.
  const attempts = 400;
  for (let attempt = 1; ; attempt++) {
    try {
      await rpc({ type: "health" });
      break;
    } catch (error) {
      if (attempt === attempts || daemon.exitCode !== null) {
        const why = daemon.exitCode !== null ? `daemon exited with code ${daemon.exitCode}` : `no answer after ${attempts} attempts (~${attempts * 25 / 1000}s)`;
        throw new Error(`pu-engine did not answer health on ${socket}: ${why}; last error: ${error.message}`, { cause: error });
      }
      await delay(25);
    }
  }
  await rpc({ type: "init", project_root: projectId });
  const layoutPath = join(projectId, ".pu", "workspaces.json");
  const anchorId = "ag-anchor";
  const workspaceId = `ws-${anchorId}`;
  const initial = await workspaceLayout({ projectId, request: rpc }).project(
    anchorId,
    null,
  );
  await writeFile(
    layoutPath,
    JSON.stringify({
      version: 4,
      workspaces: [
        {
          id: workspaceId,
          focusedLeafId: 0,
          nextLeafId: 1,
          nextSurfaceId: 1,
          tree: {
            type: "leaf",
            ...initial.panes[0],
          },
        },
      ],
    }),
  );

  const firstWrites = [];
  let release;
  const bothWrites = new Promise((ready) => {
    release = ready;
  });
  let conflicts = 0;
  const request = async (packet) => {
    if (packet.type === "fs_write" && firstWrites.length < 2) {
      firstWrites.push(packet.expected_modified_ms);
      if (firstWrites.length === 2) release();
      await bothWrites;
    }
    try {
      return await rpc(packet);
    } catch (error) {
      if (error.daemonCode === "conflict") conflicts++;
      throw error;
    }
  };
  const target = {
    workspaceId,
    anchorAgentId: anchorId,
    leafId: 0,
    action: "tab",
  };
  const phone = workspaceLayout({ projectId, request });
  const otherPhone = workspaceLayout({ projectId, request });
  await Promise.all([
    phone.place(target, null, "ag-first", true),
    otherPhone.place(target, null, "ag-second", true),
  ]);
  assert.equal(firstWrites.length, 2);
  assert.equal(firstWrites[0], firstWrites[1]);
  assert.equal(conflicts, 1);
  const [{ tree }] = JSON.parse(await readFile(layoutPath, "utf8")).workspaces;
  assert.deepEqual(
    tree.tabs.map(({ id }) => id),
    [0, 1, 2],
  );
  assert.deepEqual(tree.tabs.map(({ agentId }) => agentId).sort(), [
    anchorId,
    "ag-first",
    "ag-second",
  ]);
  console.log(
    "Two simultaneous bridge placements used the same saved revision. One retried and both tabs persisted.",
  );
  await checkLayoutAliases(layoutPath);
} finally {
  if (daemon) {
    daemon.kill();
    await exited;
  }
  await rm(fixture, { recursive: true, force: true });
}
