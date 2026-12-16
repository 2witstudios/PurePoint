import { pointGuardAcp } from "./point-guard-acp.js";
import os from "node:os";
import path from "node:path";
import { access, lstat, rm } from "node:fs/promises";
import { constants } from "node:fs";
import { randomUUID } from "node:crypto";
import { Rpc } from "./rpc.js";
import { Controller } from "./controller.js";
import { serve } from "./network.js";
import { createDaemons } from "./daemon.js";
import { probeHome } from "./machine-home.js";
import { launchArguments, nativeSessions, ensureToken } from "./setup.js";
import {
  openRuntimeState,
  writePrivateJSON,
  privatePath,
} from "./runtime-state.js";
import { nativeProviderSetup } from "./native-provider.js";
import {
  serveAdmin,
  AdminError,
  setDeviceTerminals,
  setDeviceWorkspaceManagement,
  renameDevice,
} from "./admin.js";
import {
  platformDefaults,
  hostLabel,
  hostCopy,
  ownerPipeName,
  piChildPath,
} from "./platform.js";
import { startRemote } from "./remote.js";
import { LockError } from "./lock-helper.js";
import {
  hostClass,
  bindableHost,
  orderEndpoints,
  compatibilityEndpoint,
  capEndpoints,
} from "./endpoints.js";
import { lanAddresses, localName, startListenerSet } from "./lan.js";
import { startupFailure } from "./runtime-errors.js";
import { watchAppLifetime } from "./app-lifetime.js";

const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
function idle(c) {
  return (
    !c.busy &&
    !c.state.isStreaming &&
    !c.pendingMutations &&
    !c.pendingEnqueue &&
    !c.queue.length &&
    !c.dialogs.size
  );
}
const endpoint = (scheme, host, server) =>
  `${scheme}://${host.includes(":") ? "[" + host + "]" : host}:${server.address().port}/v1`;
/**
 * Remote peers must arrive from the tailnet, or from a private network when
 * phones on this network are allowed (LANP-7), or loopback in serve mode.
 */
export function peerAllowed(mode, lan = true) {
  return (raw) => {
    const address = raw.startsWith("::ffff:") ? raw.slice(7) : raw;
    if (mode === "serve") return address === "127.0.0.1" || address === "::1";
    const kind = hostClass(address);
    return (
      kind === "loopback" || kind === "tailnet" || (lan && kind === "private")
    );
  };
}
/** LAN addresses, or none when interfaces cannot be read (explicit hosts stay wanted). */
export function safeLanAddresses(read = lanAddresses) {
  try {
    return read();
  } catch {
    return [];
  }
}
/** Explicit listener hosts from the app (`PI_MOBILE_HOSTS`, comma separated, and legacy `PI_MOBILE_HOST`). */
export function explicitHosts(env, lan) {
  const hosts = [
    ...new Set(
      [
        ...String(env.PI_MOBILE_HOSTS ?? "").split(","),
        env.PI_MOBILE_HOST ?? "",
      ]
        .map((host) => host.trim())
        .filter(Boolean),
    ),
  ];
  for (const host of hosts)
    if (!bindableHost(host)) throw new Error("Invalid phone listener host.");
  return hosts.filter((host) => lan || hostClass(host) !== "private");
}
const NO_ROUTE = {
  lan: [
    "No private network or Tailscale address is available on this computer.",
    "Join a Wi-Fi or wired network, or connect Tailscale; phone access starts automatically.",
  ],
  tailnet: [
    "Phones on this network are turned off, and Tailscale is not connected.",
    "Connect Tailscale, or turn on Allow phones on this network; phone access starts automatically.",
  ],
};
const COLLISION = new Set(["EADDRINUSE", "EACCES"]);
function collisionRecovery({ host, code }, listening) {
  const route = hostClass(host) === "tailnet" ? "Tailscale" : "network";
  const cause =
    code === "EACCES"
      ? "permission to listen was refused"
      : "another program is using the phone port";
  return {
    code: "remote_bind_failed",
    message: `Phones cannot reach this computer on its ${route} address ${host}: ${cause}.`,
    recovery:
      "Quit the program using the phone port (or set a different PI_MOBILE_PORT), then restart Point Guard when idle." +
      (listening ? " Other routes keep working." : ""),
  };
}
/**
 * One remote surface over every route (LANP-2): explicit and LAN listeners,
 * plus headless tailnet discovery. `endpoints()` lists only listening
 * addresses; `chatURL()` is the compatibility endpoint for installed apps.
 */
export function combineRemote({ set, tailnet, lan }) {
  const endpoints = () =>
    orderEndpoints([
      ...(set?.endpoints() ?? []),
      ...(tailnet?.chatURL() ? [tailnet.chatURL()] : []),
    ]);
  const status = () => {
    const list = endpoints();
    const tail = tailnet?.status();
    const failed = set?.status().failed;
    // An address that exists but cannot be bound (another program holds the
    // port, or permission is refused) is a collision, not a missing network:
    // it is reported with recovery even while other routes listen.
    const collision = failed?.find(({ code }) => COLLISION.has(code));
    const extras = {
      ...(failed ? { failed } : {}),
      ...(collision ? collisionRecovery(collision, list.length > 0) : {}),
    };
    if (list.length)
      return {
        state: "listening",
        mode: tail?.state === "listening" ? tail.mode : "explicit",
        endpoints: list,
        lan,
        ...(tail && tail.state !== "listening" ? { tailnet: tail } : {}),
        ...extras,
      };
    if (tail && (!lan || tail.code === "serve_required"))
      return { ...tail, lan };
    const [message, recovery] = NO_ROUTE[lan ? "lan" : "tailnet"];
    return {
      state: "unavailable",
      code: "remote_unavailable",
      message,
      recovery,
      lan,
      ...(tail ? { tailnet: tail } : {}),
      ...extras,
    };
  };
  return {
    endpoints,
    chatURL: () => compatibilityEndpoint(endpoints()),
    status,
    refresh: async () => {
      await set?.refresh();
      await tailnet?.refresh?.();
    },
    shutdown: async () => {
      await Promise.all([set?.shutdown(), tailnet?.shutdown()]);
    },
  };
}
/** Wait for the exact owned RPC child, including the legacy close timeout path. */
async function closeOwnedRpc(rpc) {
  const child = rpc.child;
  await rpc.close();
  if (child.exitCode !== null || child.signalCode !== null) return;
  await new Promise((resolve) => {
    const timer = setTimeout(() => child.kill("SIGKILL"), 3000);
    child.once("exit", () => {
      clearTimeout(timer);
      resolve(null);
    });
    if (child.exitCode !== null || child.signalCode !== null) {
      clearTimeout(timer);
      resolve(null);
    }
  });
}
/** App-lifetime managed service; never adopts or signals a process from a readiness file. */
export async function runManaged(
  env = process.env,
  platform = platformDefaults({ env }),
) {
  const directory = env.POINT_GUARD_STATE_DIR ?? platform.stateDirectory;
  const copy = hostCopy(platform.hostKind);
  const hostInfo = {
    hostKind: platform.hostKind,
    hostLabel: hostLabel(os.hostname(), platform.hostKind),
  };
  const instanceId = env.POINT_GUARD_INSTANCE_ID ?? randomUUID();
  if (!uuid.test(instanceId))
    throw new Error("Invalid Point Guard launch identity.");
  let state,
    rpc,
    controller,
    trust,
    provider,
    admin,
    local,
    remote,
    acp,
    devices;
  let stage = "lock";
  let stopped = false;
  let shutdownPromise;
  let restarting = false;
  let persistError = false;
  let canceled = false;
  let ownershipLost = false;
  let ready = false;
  let stopWatchingApp = () => {};
  const checkCanceled = () => {
    if (ownershipLost) throw new LockError("lock_lost");
    if (canceled) throw new Error("Owned startup canceled.");
  };
  const onOwnershipLoss = () => {
    ownershipLost = true;
    controller?.fence();
    rpc?.fence();
    provider?.close();
    if (ready)
      shutdown()
        .then(() => process.exit(1))
        .catch(() => process.exit(1));
    else rpc?.close().catch(() => {});
  };
  const onSignal = () => {
    canceled = true;
    provider?.close();
    if (ready)
      shutdown()
        .then(() => process.exit(0))
        .catch(() => process.exit(1));
    else rpc?.close().catch(() => {});
  };
  // Install before the first state-lock await, so early quit cannot orphan an owned startup.
  process.once("SIGTERM", onSignal);
  process.once("SIGINT", onSignal);
  const descriptorFile = path.join(directory, "admin.json");
  const persist = async () => {
    if (!controller) return;
    const s = controller.state;
    await state.save({
      ...(s.sessionFile ? { selectedSessionPath: s.sessionFile } : {}),
      ...(s.model &&
      provider?.models.some(
        (m) => m.provider === s.model.provider && m.id === s.model.id,
      )
        ? { provider: s.model.provider, model: s.model.id }
        : {}),
    });
  };
  const shutdown = () => {
    if (shutdownPromise) return shutdownPromise;
    stopped = true;
    restarting = true;
    provider?.close();
    controller?.dispose();
    rpc?.fence();
    shutdownPromise = (async () => {
      // Reject future dispatch and unblock existing RPC before draining controller
      // work. Every accepted action settles before the last ownership FD closes.
      await Promise.all([
        local?.shutdown(),
        devices?.shutdown(),
        remote?.shutdown(),
        admin?.shutdown(),
        acp?.close().catch(() => {}),
      ]);
      if (rpc) await closeOwnedRpc(rpc);
      await controller?.drain();
      await persist().catch(() => {});
      await trust?.close();
      await rm(descriptorFile, { force: true });
      await state?.close();
      stopWatchingApp();
      process.removeListener("SIGTERM", onSignal);
      process.removeListener("SIGINT", onSignal);
    })();
    return shutdownPromise;
  };
  try {
    // Owner EOF follows the same drain as SIGTERM, even during startup.
    stopWatchingApp = watchAppLifetime(env, onSignal);
    checkCanceled();
    const ownershipDeadline = Date.now() + 5000;
    for (;;) {
      checkCanceled();
      try {
        state = await openRuntimeState(
          directory,
          env.POINT_GUARD_CLIENT_ID,
          instanceId,
          {
            helperPath: env.POINT_GUARD_LOCK_HELPER_PATH,
            onLost: onOwnershipLoss,
          },
        );
        break;
      } catch (error) {
        // A replacement can overlap its predecessor's drain. Only kernel
        // acquisition authorizes startup; a live owner still fails after 5s.
        if (
          (env.POINT_GUARD_APP_LIFETIME !== "stdin" &&
            env.POINT_GUARD_SUPERVISOR !== "systemd") ||
          error.code !== "lock_busy" ||
          Date.now() >= ownershipDeadline
        )
          throw error;
        await new Promise((resolve) => setTimeout(resolve, 100));
      }
    }
    checkCanceled();
    stage = "runtime";
    await rm(descriptorFile, { force: true });
    await rm(path.join(directory, "error.json"), { force: true });
    const pu = env.POINT_GUARD_PU_PATH;
    if (!pu || !path.isAbsolute(pu))
      throw new Error(`Bundled pu CLI path is missing. ${copy.reinstall}`);
    await access(pu, constants.X_OK);
    stage = "cwd";
    const cwd = env.PI_MOBILE_CWD
      ? path.resolve(env.PI_MOBILE_CWD)
      : (state.value.cwd ?? os.homedir());
    if (!(await lstat(cwd)).isDirectory())
      throw new Error(
        "Selected working folder is unavailable. Choose an existing folder in Point Guard setup.",
      );
    await state.save({ cwd });
    stage = "capabilities";
    const adminToken = await ensureToken(path.join(directory, "admin-token"));
    const chatToken = await ensureToken(
      path.join(directory, "desktop-chat-token"),
    );
    if (adminToken === chatToken)
      throw new Error(
        "Local capabilities collide. Restore separate private owner credentials.",
      );
    checkCanceled();
    stage = "credentials";
    provider = await nativeProviderSetup(state.value.desktopClientId);
    checkCanceled();
    stage = "trust";
    const { openTrustStore } = await import("./trust.js");
    trust = await openTrustStore({
      directory: path.join(directory, "trust"),
      helperPath: env.POINT_GUARD_LOCK_HELPER_PATH,
    });
    trust.on("lockLost", onOwnershipLoss);
    checkCanceled();
    stage = "pi";
    const [pathKey, pathValue] = piChildPath(env, pu);
    const childEnv = {
      ...env,
      [pathKey]: pathValue,
      POINT_GUARD_PU_PATH: pu,
      POINT_GUARD_MANAGED: "1",
      POINT_GUARD_PERSONAL_DIR: path.join(directory, "personal"),
    };
    // Never expose local owner service bootstrap configuration to extensions/tools.
    for (const key of Object.keys(childEnv))
      if (
        key.startsWith("POINT_GUARD_") &&
        key !== "POINT_GUARD_PU_PATH" &&
        key !== "POINT_GUARD_MANAGED" &&
        key !== "POINT_GUARD_PERSONAL_DIR" &&
        key !== "POINT_GUARD_WORKFLOW_SOURCE"
      )
        delete childEnv[key];
    const args = await launchArguments(cwd, {
      ...env,
      PI_MOBILE_SESSION: state.value.selectedSessionPath,
    });
    checkCanceled();
    rpc = new Rpc(process.execPath, args, cwd, childEnv);
    controller = new Controller(rpc, await nativeSessions());
    await controller.refresh();
    if (
      state.value.provider &&
      state.value.model &&
      provider.models.some(
        (m) =>
          m.provider === state.value.provider && m.id === state.value.model,
      )
    ) {
      await rpc.call("set_model", {
        provider: state.value.provider,
        modelId: state.value.model,
      });
      await controller.refresh();
    }
    checkCanceled();
    const { commands } = await rpc.call("get_commands");
    for (const name of ["skill:pu", "skill:pu-cli"])
      if (!commands.some((c) => c.source === "skill" && c.name === name))
        throw new Error(
          "Packaged Point Guard support is incomplete. Reinstall the complete app.",
        );
    await persist();
    const originalRequest = controller.request.bind(controller);
    controller.request = async (request) => {
      if (
        (restarting || persistError) &&
        !["sync", "sessions", "history"].includes(request.op)
      )
        throw new Error(
          "Point Guard needs an owned restart. Inspect history; uncertain input will not be replayed.",
        );
      const result = await originalRequest(request);
      if (["new", "resume"].includes(request.op)) await persist();
      return result;
    };
    controller.on("snapshot", () => {
      persist().catch(() => {
        persistError = true;
        controller.notice(
          "Session selection could not be saved. Restore private state before restarting.",
        );
      });
    });
    checkCanceled();
    const socket = path.join(
      env.POINT_GUARD_PU_HOME ?? path.join(os.homedir(), ".pu"),
      "daemon.sock",
    );
    const authority = `${socket}.projects.point-guard.json`;
    acp = pointGuardAcp({
      state,
      cwd,
      socket,
      publishAuthority: async (selection) => {
        state.assertHeld();
        if (selection)
          await writePrivateJSON(authority, selection, state.assertHeld);
        else await rm(authority, { force: true });
      },
    });
    await acp.prepare();
    stage = "listener";
    local = await serve(controller, {
      host: "127.0.0.1",
      port: 0,
      localAdmin: { token: chatToken, clientId: state.value.desktopClientId },
      pointGuard: acp,
    });
    // Mesh device sessions (C45) from this same runtime, so a device gets
    // Point Guard chat beside terminals (R21: one process serves both); the
    // daemon starts a headless bridge only when none is parked here.
    const { serveDevice } = await import("./device.js");
    devices = await serveDevice({
      socketPath: path.join(path.dirname(socket), "mesh", "device.sock"),
      daemonSocket: socket,
      controller,
      pointGuard: acp,
    });
    const nativeChatURL = endpoint("ws", "127.0.0.1", local);
    const port = Number(env.PI_MOBILE_PORT ?? 8787);
    if (!Number.isInteger(port) || port < 1 || port > 65535)
      throw new Error("Invalid phone listener port.");
    const listen = (host, allowPeer) =>
      serve(controller, {
        host,
        port,
        trust,
        tls: trust.tls,
        hostInfo,
        allowPeer,
        pointGuard: acp,
      });
    // LANP-7: "Allow phones on this network" (default on, D1). Off is tailnet only.
    const lan = env.PI_MOBILE_LAN !== "off";
    const phones = env.POINT_GUARD_PHONE !== "off";
    const explicit = explicitHosts(env, lan);
    const tailnet =
      !explicit.length && platform.discoverTailnet && phones
        ? // Headless hosts: discover, late-bind and rebind in the background.
          await startRemote({
            listen,
            port,
            peerAllowed: (mode) => peerAllowed(mode, lan),
          })
        : null;
    const set =
      explicit.length || (lan && phones)
        ? await startListenerSet({
            listen,
            port,
            // A failed interface read drops only LAN addresses; explicit hosts stay bound.
            addresses: () => [
              ...explicit,
              ...(lan && phones ? safeLanAddresses() : []),
            ],
            allowPeer: peerAllowed("interface", lan),
            // The Mac passes its Bonjour name; other hosts advertise their host name,
            // which mDNS (Avahi, Windows) answers. An unresolvable name only loses the race.
            name: lan
              ? localName(env.PI_MOBILE_LOCAL_NAME ?? os.hostname())
              : null,
          })
        : null;
    if (set || tailnet) remote = combineRemote({ set, tailnet, lan });
    const chatURL = () => remote?.chatURL() ?? null;
    const status = () => {
      const link = remote?.status();
      return {
        phase:
          ownershipLost || controller.error || persistError
            ? "failed"
            : "ready",
        instanceId,
        pid: process.pid,
        contractVersion: 1,
        nativeChatURL,
        chatURL: chatURL(),
        endpoints: remote?.endpoints() ?? [],
        ...(link ? { remote: link } : {}),
        // Any remote status with recovery is actionable, listening or not.
        ...(link?.code && link.recovery
          ? {
              remoteRecovery: {
                code: link.code,
                message: link.message,
                recovery: link.recovery,
              },
            }
          : {}),
        hostKind: hostInfo.hostKind,
        hostLabel: hostInfo.hostLabel,
        hostId: trust.hostId,
        certificateSHA256: trust.certificateSHA256,
        desktopClientId: state.value.desktopClientId,
        sessionId: controller.state.sessionId,
        provider: controller.state.model?.provider,
        model: controller.state.model?.id,
        cwd,
        ...(controller.error
          ? {
              recovery:
                "Point Guard stopped or transport failed. Inspect history, then restart the owned service. No uncertain prompt will be replayed.",
            }
          : {}),
      };
    };
    const exclusive = async (action) => {
      state.assertHeld();
      if (ownershipLost)
        throw new AdminError(
          "ownership_lost",
          "Point Guard ownership was lost. Wait for owned cleanup before restarting.",
        );
      if (!idle(controller))
        throw new AdminError(
          "busy",
          "Wait for Point Guard and its queued work to finish before applying setup changes.",
        );
      controller.pendingMutations++;
      const operation = controller.serial.then(() => {
        state.assertHeld();
        if (!controller.accepting || ownershipLost || stopped)
          throw new AdminError(
            "ownership_lost",
            "Point Guard is closing. No setup mutation was dispatched.",
          );
        return action();
      });
      controller.serial = operation.catch(() => {});
      try {
        return await operation;
      } finally {
        controller.pendingMutations--;
      }
    };
    checkCanceled();
    admin = await serveAdmin({
      ...(platform.adminTransport === "unix"
        ? { socketPath: path.join(directory, "admin", "admin.sock") }
        : {}),
      ...(platform.adminTransport === "pipe"
        ? { pipeName: ownerPipeName(directory) }
        : {}),
      token: adminToken,
      dispatch: async (r) => {
        state.assertHeld();
        if (ownershipLost || stopped)
          throw new AdminError(
            "ownership_lost",
            "Point Guard is closing. Wait for owned cleanup.",
          );
        switch (r.operation) {
          case "status":
            return status();
          case "backend.get":
            return acp.configuration();
          case "backend.configure":
            return exclusive(() => acp.configure(r));
          case "providers":
            return provider.list();
          case "auth.start":
            return provider.start(r.provider, r.type);
          case "auth.status":
            return provider.status(r.attemptId);
          case "auth.respond":
            return provider.respond(r.attemptId, r.promptId, r.value);
          case "auth.cancel":
            return provider.cancel(r.attemptId);
          case "model.select":
            return exclusive(async () => {
              provider.cancelActive();
              await rpc.call("set_model", {
                provider: r.provider,
                modelId: r.model,
              });
              await controller.refresh();
              await persist();
              return {};
            });
          case "runtime.configure":
            return exclusive(async () => {
              if (
                typeof r.cwd !== "string" ||
                !path.isAbsolute(r.cwd) ||
                !(await lstat(r.cwd)).isDirectory()
              )
                throw new AdminError(
                  "cwd",
                  "Choose an existing absolute working folder.",
                );
              provider.cancelActive();
              await state.save({ cwd: r.cwd });
              return { restartRequired: true };
            });
          case "runtime.restart":
            return exclusive(async () => {
              await persist();
              provider.cancelActive();
              return { restartRequired: true };
            });
          case "runtime.stop":
            return exclusive(async () => {
              restarting = true;
              setImmediate(() => shutdown().then(() => process.exit(0)));
              return {};
            });
          case "pairing.create": {
            const current = chatURL();
            if (!current)
              throw new AdminError(
                "unreachable",
                remote?.status().recovery ?? copy.unreachable,
              );
            // Every listening route, capped to what one pairing code carries (LANP-3).
            const endpoints = capEndpoints(remote.endpoints());
            if (r.endpoint !== undefined && !endpoints.includes(r.endpoint))
              throw new AdminError(
                "endpoint",
                "Enrollment must use this service’s actual phone endpoint.",
              );
            return trust.createEnrollment({
              endpoint: current,
              endpoints,
              ttlSeconds: r.ttlSeconds,
            });
          }
          case "pairing.status":
            return trust.enrollmentStatus(r.enrollmentId);
          case "pairing.revoke":
            trust.revokeEnrollment(r.enrollmentId);
            return {};
          case "devices.list":
            return { devices: trust.listDevices() };
          case "devices.workspaceManagement":
            return await setDeviceWorkspaceManagement(trust, r);
          case "devices.machineHome": {
            if (
              !uuid.test(r.deviceId) ||
              typeof r.enabled !== "boolean" ||
              typeof r.machineId !== "string"
            )
              throw new AdminError(
                "invalid",
                "Exact device, machine and Home permission required",
              );
            const scope = r.enabled
              ? (await probeHome(await createDaemons().resolve(r.machineId)))
                  .scope
              : null;
            return await trust.setMachineHome(r.deviceId, r.machineId, scope);
          }
          case "devices.terminals":
            return await setDeviceTerminals(trust, r);
          case "devices.rename":
            return await renameDevice(trust, r);
          case "devices.revoke":
            await trust.revokeDevice(r.deviceId);
            return {};
          case "devices.rotate":
            await trust.rotateDevice(r.deviceId);
            return {};
          default:
            throw new AdminError(
              "operation",
              "Unknown administrative operation.",
            );
        }
      },
    });
    checkCanceled();
    await writePrivateJSON(
      descriptorFile,
      {
        schemaVersion: 1,
        ...status(),
        ...(admin.socket
          ? { adminSocket: admin.socket }
          : { adminURL: admin.url }),
      },
      state.assertHeld,
    );
    checkCanceled();
    ready = true;
    return { shutdown, status };
  } catch (error) {
    if (state) await shutdown();
    else {
      stopWatchingApp();
      process.removeListener("SIGTERM", onSignal);
      process.removeListener("SIGINT", onSignal);
    }
    // Errors from SDK/network are intentionally not persisted verbatim.
    await privatePath(directory, true)
      .then(() =>
        writePrivateJSON(
          path.join(directory, "error.json"),
          startupFailure(error, canceled ? "canceled" : stage, instanceId),
        ),
      )
      .catch(() => {});
    throw error;
  }
}
