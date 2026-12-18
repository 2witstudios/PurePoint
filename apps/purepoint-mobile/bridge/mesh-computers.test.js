import test from "node:test";
import assert from "node:assert/strict";
import path from "node:path";
import { deviceDaemons, meshComputers } from "./daemon.js";

const policy = {
  members: [
    { id: "m-studio", kind: "computer", name: "Studio", cert_serial: "01" },
    { id: "m-mini", kind: "computer", name: "2014mini", cert_serial: "02" },
    { id: "d-phone", kind: "device", name: "iPhone", cert_serial: "03" },
    { id: "m-gone", kind: "computer", name: "Old", cert_serial: "04" },
    { id: "m-pc", kind: "computer", name: "", cert_serial: "05" },
  ],
  revoked: [{ id: "m-gone" }],
};

test("given a roster, should list every other unrevoked computer by name through its virtual socket", () => {
  const listed = meshComputers(policy, "m-studio", "/mesh", "s1");
  assert.deepEqual(
    listed.map((m) => [m.id, m.name]),
    [
      ["m-mini", "2014mini"],
      ["m-pc", "m-pc"],
    ],
  );
  assert.deepEqual(listed[0].socket, {
    path: path.join("/mesh", "machines", "m-mini", "daemon.sock"),
    bind: "s1",
  });
});

test("given a device session in a mesh, should reach this computer first, then the others", async () => {
  const daemons = deviceDaemons({
    socket: "/pu/daemon.sock",
    session: "s1",
    name: "studio.local",
    meshDir: "/mesh",
    computer: "m-studio",
    roster: async () => policy,
  });
  const machines = await daemons.machines();
  assert.deepEqual(
    machines.map((m) => m.id),
    ["local", "m-mini", "m-pc"],
  );
  assert.deepEqual(machines[0].socket, { path: "/pu/daemon.sock", bind: "s1" });
  assert.equal(machines[0].name, "Studio", "this computer by its roster name");
  assert.equal((await daemons.resolve("m-mini")).name, "2014mini");
  await assert.rejects(daemons.resolve("m-gone"), /Unknown machine/);
});

test("given a roster that can't be read, should still reach this computer", async () => {
  const daemons = deviceDaemons({
    socket: "/pu/daemon.sock",
    session: "s1",
    meshDir: "/mesh",
    computer: "m-studio",
    roster: async () => {
      throw new Error("busy");
    },
  });
  assert.deepEqual(
    (await daemons.machines()).map((m) => m.id),
    ["local"],
  );
});
