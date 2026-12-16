import test from "node:test";
import assert from "node:assert/strict";
import {
  pushDeviceId,
  pushOperation,
  pushRegistration,
  registerPush,
  unregisterPush,
} from "./push.js";

const device = {
  label: "iPhone",
  relay: "https://relay.example",
  ticket: "t",
  preview_key: "k",
  previews: true,
  kinds: { question: true, permission: true, finished: false, error: false },
};

/** Three machines: a v22 one, a v21 one and one that is offline. */
function fleet() {
  const sent = [];
  const versions = { local: 22, newer: 23, old: 21 };
  const daemons = {
    machines: async () => [
      { id: "local", socket: "local.sock" },
      { id: "newer", socket: "newer.sock" },
      { id: "old", socket: "old.sock" },
      { id: "gone", socket: "gone.sock" },
    ],
  };
  const request = async (socket, frame) => {
    const id = socket.replace(".sock", "");
    if (!(id in versions)) throw new Error("connect ENOENT");
    if (frame.type === "health")
      return { type: "health_report", protocol_version: versions[id] };
    sent.push({ id, frame });
    return { type: "push_devices", devices: [] };
  };
  return { daemons, request, sent };
}

test("given a paired phone, push.register should register it on every v22 machine under its own id", async () => {
  const { daemons, request, sent } = fleet();
  const prefix = "m-qrstuvwxyz234567";
  const reply = await registerPush(
    {
      op: "push.register",
      host_prefix: prefix,
      device: { ...device, device_id: "someone-else", host_tag: "x" },
    },
    { deviceId: "3f2a-uuid", daemons, request },
  );
  assert.equal(reply.device_id, "phone-3f2a-uuid");
  assert.deepEqual(
    reply.machines.map((m) => [m.machine, m.result]),
    [
      ["local", "ok"],
      ["newer", "ok"],
      ["old", "unsupported"],
      ["gone", "failed"],
    ],
  );
  assert.equal(sent.length, 2);
  assert.equal(sent[1].frame.device.host_tag, `${prefix}/newer`);
  assert.equal(sent[0].frame.type, "push_register");
  // The phone cannot choose the device it registers or the machine tag.
  assert.equal(sent[0].frame.device.device_id, "phone-3f2a-uuid");
  assert.equal(sent[0].frame.device.host_tag, `${prefix}/local`);
  for (const host_prefix of ["../x", "m-a/b", "", "x".repeat(65), 7])
    await assert.rejects(
      registerPush(
        { device, host_prefix },
        { deviceId: "3f2a-uuid", daemons, request },
      ),
      /Invalid/,
    );
  assert.deepEqual(sent[0].frame.device.kinds, device.kinds);
});

test("given a revoked or unregistering phone, unregisterPush should remove only that phone", async () => {
  const { daemons, request, sent } = fleet();
  await unregisterPush("3f2a-uuid", { daemons, request });
  assert.deepEqual(
    sent.map((s) => s.frame),
    [
      { type: "push_unregister", device_id: "phone-3f2a-uuid" },
      { type: "push_unregister", device_id: "phone-3f2a-uuid" },
    ],
  );
});

test("given no paired identity or a bad registration, push should refuse", async () => {
  assert.throws(() => pushDeviceId(undefined), /paired device/);
  assert.throws(() => pushDeviceId("../x"), /paired device/);
  assert.throws(
    () => pushRegistration({ ...device, kinds: { question: true } }),
    /Invalid/,
  );
  assert.throws(
    () => pushRegistration({ ...device, ticket: "x".repeat(5000) }),
    /Invalid/,
  );
  assert.throws(() => pushRegistration(null), /Invalid/);
  assert.ok(
    pushOperation("push.register") &&
      pushOperation("push.unregister") &&
      !pushOperation("push_register"),
  );
});
