import net from "node:net";
import path from "node:path";
import os from "node:os";
import { readFile } from "node:fs/promises";
import { StringDecoder } from "node:string_decoder";
import { daemonEndpoint } from "./pipe-name.js";

/**
 * Bounded newline JSON transport. No CLI, SSH, or daemon startup.
 *
 * `socketPath` is the daemon's socket, or `{ path, bind }` for a device
 * session (C45): the connection is then bound to session `bind` with its
 * first request (`bind_device_session`), and every request on it is the
 * device's, checked by the daemon against the device's grants. The
 * daemon's `ok` for the bind is not passed on; a refusal ends the
 * connection with the daemon's code.
 */
export function connectDaemon(
  target,
  {
    onFrame,
    onClose = (error = undefined) => {},
    signal = undefined,
    timeout = 5000,
    platform = process.platform,
    maxFrameBytes = 2 * 1024 * 1024,
  },
) {
  const { path: socketPath, bind = null } =
    typeof target === "string" ? { path: target } : target;
  // Unix: the socket itself. Windows: the daemon pipe named from it (WINAPP-003).
  let socket;
  if (platform === "win32") {
    socket = new net.Socket();
    try {
      socket.connect(daemonEndpoint(socketPath, platform));
    } catch (error) {
      process.nextTick(() => socket.destroy(error));
    }
  } else socket = net.createConnection(socketPath);
  let pending = "";
  const decoder = new StringDecoder("utf8");
  let closed = false;
  let bound = bind === null;
  if (!bound)
    socket.write(
      JSON.stringify({ type: "bind_device_session", session: bind }) + "\n",
    );
  const finish = (error) => {
    if (closed) return;
    closed = true;
    clearTimeout(timer);
    signal?.removeEventListener("abort", abort);
    socket.destroy();
    onClose(error);
  };
  const abort = () =>
    finish(new Error("Terminal permission changed or connection closed"));
  const timer = setTimeout(
    () => finish(new Error("Daemon request timed out")),
    timeout,
  );
  timer.unref();
  socket.on("error", finish);
  socket.on("close", () => finish(new Error("Daemon disconnected")));
  socket.on("data", (data) => {
    const chunk = decoder.write(data);
    pending += chunk;
    // Legacy replay is chunked too; no single frame should approach this bound.
    if (pending.length > maxFrameBytes)
      return finish(
        Object.assign(new Error("Daemon frame too large"), {
          frameTooLarge: true,
        }),
      );
    // Earlier chunks contained no pending newline. Scanning the whole buffer
    // on each chunk makes large conversation frames quadratic to read.
    if (!chunk.includes("\n")) return;
    let end;
    while (!closed && (end = pending.indexOf("\n")) !== -1) {
      const line = pending.slice(0, end);
      pending = pending.slice(end + 1);
      try {
        const frame = JSON.parse(line);
        if (!bound) {
          if (frame?.type !== "ok")
            throw Object.assign(
              new Error(frame?.message ?? "Device session unavailable"),
              { daemonCode: frame?.code ?? "REVOKED" },
            );
          bound = true;
          continue;
        }
        onFrame(frame);
      } catch (error) {
        finish(error);
      }
    }
  });
  signal?.addEventListener("abort", abort, { once: true });
  if (signal?.aborted) abort();
  return {
    send(request) {
      if (closed || signal?.aborted)
        throw new Error("Daemon connection closed");
      const serialized = JSON.stringify(request) + "\n";
      if (socket.writableLength + Buffer.byteLength(serialized) > 256 * 1024)
        throw new Error("Daemon input backlog; wait before typing");
      socket.write(serialized);
    },
    streaming() {
      clearTimeout(timer);
    },
    close() {
      finish();
    },
  };
}

export function daemonRequest(
  socketPath,
  request,
  { signal = undefined, timeout = 5000, maxFrameBytes = undefined } = {},
) {
  return new Promise((resolve, reject) => {
    const connection = connectDaemon(socketPath, {
      signal,
      timeout,
      maxFrameBytes,
      onFrame(frame) {
        connection.close();
        if (!frame || typeof frame !== "object" || Array.isArray(frame))
          reject(new Error("Invalid daemon reply"));
        else if (frame.type === "error")
          reject(
            Object.assign(
              new Error(frame.message ?? frame.code ?? "Daemon error"),
              { daemonCode: frame.code },
            ),
          );
        else resolve(frame);
      },
      onClose(error) {
        if (error) reject(error);
      },
    });
    try {
      connection.send(request);
    } catch (error) {
      connection.close();
      reject(error);
    }
  });
}

/**
 * Several requests down one connection, answered in order: every reply
 * frame, error frames included, for the caller to read one by one. A
 * connection that fails (or a bind the daemon refuses) rejects them all.
 */
export function daemonRequests(socketPath, requests, { timeout = 5000 } = {}) {
  return new Promise((resolve, reject) => {
    const frames = [];
    const connection = connectDaemon(socketPath, {
      timeout,
      onFrame(frame) {
        frames.push(frame);
        if (frames.length < requests.length) return;
        connection.close();
        resolve(frames);
      },
      onClose(error) {
        if (frames.length < requests.length)
          reject(error ?? new Error("Daemon disconnected"));
      },
    });
    try {
      for (const request of requests) connection.send(request);
    } catch (error) {
      connection.close();
      reject(error);
    }
  });
}

export const inventoryAgent = (a, version) => ({
  id: a.id,
  name: a.name,
  agentType: a.agent_type,
  state: a.state,
  idleSeconds: a.idle_seconds ?? null,
  startedAt: a.started_at,
  signal: a.signal ?? null,
  projectRoot: a.project_root ?? null,
  worktreeId: a.worktree_id ?? null,
  screenAware: version >= 10 && a.screen_aware === true,
  phase: version >= 10 ? (a.phase ?? null) : null,
  // Chat agents open as conversations, not terminals.
  mode: a.mode === "chat" ? "chat" : "terminal",
});

export function createDaemons({
  puHome = process.env.POINT_GUARD_PU_HOME ?? path.join(os.homedir(), ".pu"),
} = {}) {
  const machines = async () => {
    let registry = { machines: [] };
    try {
      registry = JSON.parse(
        await readFile(path.join(puHome, "machines.json"), "utf8"),
      );
    } catch (error) {
      if (error.code !== "ENOENT")
        throw new Error("Cannot read machine registry");
    }
    if (!Array.isArray(registry.machines))
      throw new Error("Invalid machine registry");
    const seen = new Set(["local"]);
    return [
      {
        id: "local",
        name: os.hostname(),
        socket: path.join(puHome, "daemon.sock"),
      },
      ...registry.machines
        .filter(
          (m) =>
            m &&
            typeof m.id === "string" &&
            /^[a-zA-Z0-9_-]+$/.test(m.id) &&
            m.id !== "local",
        )
        .filter((m) => {
          if (seen.has(m.id)) return false;
          seen.add(m.id);
          return true;
        })
        .map((m) => ({
          id: m.id,
          name:
            typeof m.name === "string" && m.name.trim() ? m.name.trim() : m.id,
          socket: path.join(puHome, "machines", m.id, "daemon.sock"),
        })),
    ];
  };
  const resolve = async (id) => {
    const machine = (await machines()).find((m) => m.id === id);
    if (!machine) throw new Error("Unknown machine");
    return machine;
  };
  return { machines, resolve, inspect };
}

/**
 * The daemons a device session reaches (C45, MESH-AGG): this computer's,
 * then every other computer in the mesh through this one's virtual socket
 * for it (`<meshDir>/machines/<member>/daemon.sock`, C41), every connection
 * bound to `session`. A request on another computer's socket reaches it as
 * the device's, and that computer allows it only when the device and this
 * computer may both make it. `roster()` is the signed policy's members and
 * revocations, as this daemon has them; `computer` is this computer's
 * member ID. With no mesh directory, this computer only.
 */
export function deviceDaemons({
  socket,
  session,
  name = os.hostname(),
  meshDir = null,
  computer = null,
  roster = async () => null,
}) {
  const local = {
    id: "local",
    name,
    socket: { path: socket, bind: session },
  };
  const machines = async () => {
    if (meshDir === null || computer === null) return [local];
    let policy = null;
    try {
      policy = await roster();
    } catch {
      // The roster can't be read just now: this computer still answers.
    }
    // This computer by its roster name too, as the other devices see it.
    const own = (Array.isArray(policy?.members) ? policy.members : []).find(
      (m) => m?.id === computer,
    );
    const named =
      typeof own?.name === "string" && own.name.trim()
        ? { ...local, name: own.name.trim() }
        : local;
    return [named, ...meshComputers(policy, computer, meshDir, session)];
  };
  const resolve = async (id) => {
    const machine = (await machines()).find((m) => m.id === id);
    if (!machine) throw new Error("Unknown machine");
    return machine;
  };
  return { machines, resolve, inspect };
}

/**
 * The other computers of `policy`'s roster, unrevoked, by name, each
 * reached through its virtual socket under `meshDir`, bound to `session`.
 */
export function meshComputers(policy, computer, meshDir, session) {
  const members = Array.isArray(policy?.members) ? policy.members : [];
  const revoked = Array.isArray(policy?.revoked) ? policy.revoked : [];
  const isRevoked = (m) =>
    revoked.some(
      (r) => r && (r.id === m.id || r.cert_serial === m.cert_serial),
    );
  return members
    .filter(
      (m) =>
        m &&
        m.kind === "computer" &&
        typeof m.id === "string" &&
        /^m-[a-z0-9]+$/.test(m.id) &&
        m.id !== computer &&
        !isRevoked(m),
    )
    .map((m) => ({
      id: m.id,
      name: typeof m.name === "string" && m.name.trim() ? m.name.trim() : m.id,
      socket: {
        path: path.join(meshDir, "machines", m.id, "daemon.sock"),
        bind: session,
      },
    }))
    .sort((a, b) => a.name.localeCompare(b.name) || a.id.localeCompare(b.id));
}

async function inspect(machine, options = {}) {
  const health = await daemonRequest(
    machine.socket,
    { type: "health" },
    options,
  );
  if (
    health.type !== "health_report" ||
    !Number.isInteger(health.protocol_version)
  )
    throw new Error("Invalid daemon health");
  try {
    const inventory = await daemonRequest(
      machine.socket,
      { type: "inventory", kind: "agents" },
      options,
    );
    if (
      inventory.type !== "inventory" ||
      !Array.isArray(inventory.agents) ||
      inventory.agents.length > 4096
    )
      throw new Error("Invalid daemon inventory");
    return { version: health.protocol_version, inventory };
  } catch (error) {
    throw Object.assign(new Error("Daemon inventory unavailable"), {
      inventoryUnavailable: true,
      protocolVersion: health.protocol_version,
    });
  }
}
