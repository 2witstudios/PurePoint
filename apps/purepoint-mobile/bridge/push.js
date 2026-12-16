/**
 * Push notifications for the phone (PUSH-4.2). The iPhone cannot reach a
 * machine's daemon itself, so it hands its relay ticket and preview key to the
 * bridge, which registers them with every machine whose daemon speaks
 * protocol 22. The bridge, not the phone, names the device (from its paired
 * identity) and each machine (`host_tag`), so a phone can only ever register
 * or remove itself. Revoking the phone removes it from every daemon.
 */
import { daemonRequest } from "./daemon.js";

export const pushOperations = Object.freeze([
  "push.register",
  "push.unregister",
]);
export const pushOperation = (op) => pushOperations.includes(op);
export const pushProtocolVersion = 22;
/** As the daemon's own limits (crates/pu-engine/src/push/registry.rs). */
const registrationBytes = 4096;
const machineLimit = 32;

/** The daemon's device id for a paired phone: stable, and never the phone's to choose. */
export function pushDeviceId(deviceId) {
  if (typeof deviceId !== "string" || !/^[A-Za-z0-9-]{1,58}$/.test(deviceId))
    throw new Error("Push needs a paired device");
  return `phone-${deviceId}`;
}

/**
 * @typedef {{ signal?: AbortSignal, check?: () => void, request?: typeof daemonRequest }} PushOptions
 */

const kindNames = ["question", "permission", "finished", "error"];

/** The registration the phone sent, without the fields the bridge sets. */
export function pushRegistration(device) {
  if (!device || typeof device !== "object" || Array.isArray(device))
    throw new Error("Invalid push registration");
  const { label, relay, ticket, preview_key, kinds, previews } = device;
  if (
    typeof label !== "string" ||
    typeof relay !== "string" ||
    typeof ticket !== "string" ||
    typeof preview_key !== "string" ||
    typeof previews !== "boolean" ||
    !kinds ||
    typeof kinds !== "object" ||
    !kindNames.every((name) => typeof kinds[name] === "boolean")
  )
    throw new Error("Invalid push registration");
  const registration = {
    label,
    relay,
    ticket,
    preview_key,
    previews,
    kinds: Object.fromEntries(kindNames.map((name) => [name, kinds[name]])),
  };
  if (Buffer.byteLength(JSON.stringify(registration)) > registrationBytes)
    throw new Error("Invalid push registration");
  return registration;
}

/**
 * @param {any} daemons
 * @param {(machine: any) => object} frameFor
 * @param {PushOptions} [options]
 *
 * Send one request to every machine that takes push, four at a time. A machine
 * that is offline, older than protocol 22 or refuses is reported, not thrown.
 */
async function eachMachine(
  daemons,
  frameFor,
  { signal, check = () => {}, request = daemonRequest } = {},
) {
  const machines = await daemons.machines();
  if (machines.length > machineLimit)
    throw new Error(`Fleet exceeds ${machineLimit}-machine query limit`);
  check();
  const results = [];
  for (let offset = 0; offset < machines.length; offset += 4) {
    results.push(
      ...(await Promise.all(
        machines.slice(offset, offset + 4).map(async (machine) => {
          try {
            const health = await request(
              machine.socket,
              { type: "health" },
              { signal, timeout: 5000 },
            );
            if (
              health.type !== "health_report" ||
              !(health.protocol_version >= pushProtocolVersion)
            )
              return { machine: machine.id, result: "unsupported" };
            check();
            const reply = await request(machine.socket, frameFor(machine), {
              signal,
              timeout: 10000,
            });
            return {
              machine: machine.id,
              result: reply.type === "push_devices" ? "ok" : "failed",
            };
          } catch (error) {
            if (signal?.aborted) throw error;
            return {
              machine: machine.id,
              result: "failed",
              reason: String(error?.message ?? error).slice(0, 200),
            };
          }
        }),
      )),
    );
    check();
  }
  return results;
}

/**
 * `push.register`: this phone, on every machine.
 * @param {any} r
 * @param {PushOptions & { deviceId: any, daemons: any }} options
 */
export async function registerPush(
  r,
  { deviceId, daemons, signal, check, request },
) {
  const device_id = pushDeviceId(deviceId);
  const registration = pushRegistration(r.device);
  // This computer's mesh member ID (`m-…`), so a tap finds it among the
  // phone's computers. One path segment: it prefixes each machine's tag.
  const prefix = r.host_prefix;
  if (
    prefix !== undefined &&
    (typeof prefix !== "string" || !/^[A-Za-z0-9-]{1,64}$/.test(prefix))
  )
    throw new Error("Invalid push registration");
  const machines = await eachMachine(
    daemons,
    (machine) => ({
      type: "push_register",
      device: {
        ...registration,
        device_id,
        host_tag: prefix ? `${prefix}/${machine.id}` : machine.id,
      },
    }),
    { signal, check, request },
  );
  return { device_id, machines };
}

/**
 * `push.unregister`, and revoking the phone: off every machine.
 * @param {any} deviceId
 * @param {PushOptions & { daemons: any }} options
 */
export async function unregisterPush(
  deviceId,
  { daemons, signal, check, request },
) {
  const device_id = pushDeviceId(deviceId);
  const machines = await eachMachine(
    daemons,
    () => ({ type: "push_unregister", device_id }),
    { signal, check, request },
  );
  return { device_id, machines };
}
