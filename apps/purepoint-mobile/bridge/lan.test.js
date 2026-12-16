import test from "node:test";
import assert from "node:assert/strict";
import { lanAddresses, localName, startListenerSet } from "./lan.js";
import {
  peerAllowed,
  explicitHosts,
  combineRemote,
  safeLanAddresses,
} from "./runtime.js";
import { pairingEndpoints, capEndpoints } from "./endpoints.js";

const v4 = (address, internal = false) => ({
  address,
  family: "IPv4",
  internal,
});
const v6 = (address, scopeid = 0) => ({
  address,
  family: "IPv6",
  internal: false,
  scopeid,
});

test("given interfaces, LAN addresses should be private, live and non-virtual only", () => {
  const found = lanAddresses({
    lo0: [v4("127.0.0.1", true)],
    en0: [
      v4("192.168.1.20"),
      v6("fe80::1", 4),
      v6("fd12::20"),
      v4("169.254.3.4"),
    ],
    en1: [v4("10.0.0.5"), v4("8.8.8.8")],
    utun3: [v4("100.94.14.74"), v6("fd7a:115c:a1e0::1")],
    docker0: [v4("172.17.0.1")],
    "vEthernet (WSL)": [v4("172.20.0.1")],
    bridge0: [v4("192.168.64.1")],
    "br-3f2a9c81d0e4": [v4("172.18.0.1")],
    "br-lan": [v4("192.168.8.1")],
  });
  // Docker's br-<12 hex> is virtual; a router's br-lan is a real network.
  assert.deepEqual(found, [
    "192.168.1.20",
    "10.0.0.5",
    "192.168.64.1",
    "192.168.8.1",
  ]);
  assert.ok(!found.includes("0.0.0.0"));
});

test("given a Bonjour name, it should become a .local endpoint host only when valid", () => {
  assert.equal(localName("Studio"), "studio.local");
  assert.equal(localName("Jonos-Mac-Studio.local"), "jonos-mac-studio.local");
  assert.equal(localName("bad name"), null);
  assert.equal(localName(""), null);
  assert.equal(localName(undefined), null);
});

function fakeListen(log, fail = new Set()) {
  return async (host, allowPeer) => {
    if (fail.has(host))
      throw Object.assign(new Error("in use"), { code: "EADDRINUSE" });
    log.push(["bind", host]);
    return { allowPeer, shutdown: async () => log.push(["close", host]) };
  };
}

test("given changing addresses, the listener set should bind each explicitly and rebind on change", async () => {
  const log = [];
  let current = ["192.168.1.20", "100.94.14.74"];
  const timers = [];
  const set = await startListenerSet({
    listen: fakeListen(log),
    port: 8787,
    addresses: () => current,
    allowPeer: () => true,
    name: "studio.local",
    setTimer: (fn) => (timers.push(fn), timers.length),
    clearTimer: () => {},
  });
  assert.deepEqual(log, [
    ["bind", "192.168.1.20"],
    ["bind", "100.94.14.74"],
  ]);
  assert.deepEqual(set.endpoints(), [
    "wss://studio.local:8787/v1",
    "wss://192.168.1.20:8787/v1",
    "wss://100.94.14.74:8787/v1",
  ]);
  current = ["192.168.1.31", "100.94.14.74"];
  await set.refresh();
  assert.deepEqual(log.slice(2), [
    ["close", "192.168.1.20"],
    ["bind", "192.168.1.31"],
  ]);
  // Without a LAN address the .local name is not advertised.
  current = ["100.94.14.74"];
  await set.refresh();
  assert.deepEqual(set.endpoints(), ["wss://100.94.14.74:8787/v1"]);
  await set.shutdown();
  assert.deepEqual(log.at(-1), ["close", "100.94.14.74"]);
  assert.deepEqual(set.endpoints(), []);
});

test("given a failed bind, the set should not advertise it and should retry it", async () => {
  const log = [];
  const fail = new Set(["192.168.1.20"]);
  const set = await startListenerSet({
    listen: fakeListen(log, fail),
    port: 8787,
    addresses: () => ["192.168.1.20", "10.0.0.5"],
    allowPeer: () => true,
    setTimer: () => 1,
    clearTimer: () => {},
  });
  assert.deepEqual(set.endpoints(), ["wss://10.0.0.5:8787/v1"]);
  assert.deepEqual(set.status().failed, [
    { host: "192.168.1.20", code: "EADDRINUSE" },
  ]);
  fail.clear();
  await set.refresh();
  assert.deepEqual(set.endpoints(), [
    "wss://192.168.1.20:8787/v1",
    "wss://10.0.0.5:8787/v1",
  ]);
  assert.equal(set.status().failed, undefined);
  await set.shutdown();
});

test("given phones on this network turned off, peers should be tailnet or loopback only", () => {
  const on = peerAllowed("interface", true);
  const off = peerAllowed("interface", false);
  for (const peer of ["192.168.1.40", "::ffff:10.0.0.7", "fd12::9"]) {
    assert.equal(on(peer), true, peer);
    assert.equal(off(peer), false, peer);
  }
  for (const peer of ["100.94.14.74", "fd7a:115c:a1e0::2", "127.0.0.1"]) {
    assert.equal(on(peer), true, peer);
    assert.equal(off(peer), true, peer);
  }
  for (const peer of ["8.8.8.8", "169.254.1.1", "fe80::1", "2001:4860::1"]) {
    assert.equal(on(peer), false, peer);
    assert.equal(off(peer), false, peer);
  }
  assert.equal(peerAllowed("serve", true)("192.168.1.40"), false);
  assert.equal(peerAllowed("serve", true)("127.0.0.1"), true);
});

test("given explicit hosts, they should be validated and LAN ones dropped when LAN is off", () => {
  const env = {
    PI_MOBILE_HOSTS: "100.94.14.74, 192.168.1.20",
    PI_MOBILE_HOST: "100.94.14.74",
  };
  assert.deepEqual(explicitHosts(env, true), ["100.94.14.74", "192.168.1.20"]);
  assert.deepEqual(explicitHosts(env, false), ["100.94.14.74"]);
  assert.deepEqual(explicitHosts({}, true), []);
  for (const bad of ["0.0.0.0", "8.8.8.8", "studio.local", "::"])
    assert.throws(() => explicitHosts({ PI_MOBILE_HOSTS: bad }, true), bad);
});

test("given every route, the combined remote should list all endpoints and keep a tailnet compatibility endpoint", async () => {
  const set = {
    endpoints: () => [
      "wss://studio.local:8787/v1",
      "wss://192.168.1.20:8787/v1",
    ],
    status: () => ({ listening: ["192.168.1.20"] }),
    shutdown: async () => {},
  };
  const tailnet = {
    chatURL: () => "wss://100.94.14.74:8787/v1",
    status: () => ({
      state: "listening",
      mode: "interface",
      address: "100.94.14.74",
    }),
    shutdown: async () => {},
  };
  const both = combineRemote({ set, tailnet, lan: true });
  assert.deepEqual(both.endpoints(), [
    "wss://studio.local:8787/v1",
    "wss://192.168.1.20:8787/v1",
    "wss://100.94.14.74:8787/v1",
  ]);
  assert.equal(both.chatURL(), "wss://100.94.14.74:8787/v1");
  assert.equal(both.status().state, "listening");
  assert.equal(both.status().mode, "interface");

  // LAN without Tailscale: pairing is still offered over the LAN address (LANP-6).
  const down = {
    chatURL: () => null,
    status: () => ({
      state: "unavailable",
      code: "tailscale_missing",
      message: "m",
      recovery: "r",
    }),
    shutdown: async () => {},
  };
  const lanOnly = combineRemote({ set, tailnet: down, lan: true });
  assert.equal(lanOnly.chatURL(), "wss://192.168.1.20:8787/v1");
  assert.equal(lanOnly.status().state, "listening");
  assert.equal(lanOnly.status().tailnet.code, "tailscale_missing");

  const none = combineRemote({ set: null, tailnet: down, lan: false });
  assert.equal(none.chatURL(), null);
  assert.equal(none.status().code, "tailscale_missing");
  const empty = combineRemote({
    set: { ...set, endpoints: () => [] },
    tailnet: null,
    lan: true,
  });
  assert.equal(empty.status().code, "remote_unavailable");
  assert.match(empty.status().recovery, /Wi-Fi/);
});

test("given a host with many addresses, the pairing code should stay within 8 endpoints and keep the tailnet one", async () => {
  const many = Array.from(
    { length: 12 },
    (_, i) => `wss://10.0.0.${i + 1}:8787/v1`,
  );
  const set = {
    endpoints: () => ["wss://studio.local:8787/v1", ...many],
    status: () => ({ listening: [] }),
    shutdown: async () => {},
  };
  const tailnet = {
    chatURL: () => "wss://100.94.14.74:8787/v1",
    status: () => ({ state: "listening", mode: "interface" }),
    shutdown: async () => {},
  };
  const remote = combineRemote({ set, tailnet, lan: true });
  // Status lists every listening route; only the pairing code is capped.
  assert.equal(remote.endpoints().length, 14);
  const endpoints = capEndpoints(remote.endpoints());
  assert.equal(endpoints.length, 8);
  assert.equal(endpoints[0], "wss://studio.local:8787/v1");
  assert.equal(endpoints.at(-1), "wss://100.94.14.74:8787/v1");
  assert.equal(remote.chatURL(), "wss://100.94.14.74:8787/v1");
  assert.doesNotThrow(() => pairingEndpoints(endpoints, remote.chatURL()));
});

test("given at most 8 endpoints, capping should change nothing", () => {
  const few = ["wss://192.168.1.20:8787/v1", "wss://100.94.14.74:8787/v1"];
  assert.deepEqual(capEndpoints(few), few);
  const lanOnly = Array.from(
    { length: 10 },
    (_, i) => `wss://10.0.0.${i + 1}:8787/v1`,
  );
  assert.deepEqual(capEndpoints(lanOnly), lanOnly.slice(0, 8));
});

test("given an address another program holds, the combined remote should report a bind collision with recovery", () => {
  const set = {
    endpoints: () => ["wss://192.168.1.20:8787/v1"],
    status: () => ({
      listening: ["192.168.1.20"],
      failed: [{ host: "10.0.0.5", code: "EADDRINUSE" }],
    }),
    shutdown: async () => {},
  };
  const status = combineRemote({ set, tailnet: null, lan: true }).status();
  assert.equal(status.state, "listening");
  assert.equal(status.code, "remote_bind_failed");
  assert.match(status.message, /10\.0\.0\.5/);
  assert.match(status.recovery, /PI_MOBILE_PORT/);

  assert.match(status.recovery, /Other routes keep working/);

  // Held on every address: unavailable, and the copy never claims another route works.
  const held = {
    ...set,
    endpoints: () => [],
    status: () => ({
      listening: [],
      failed: [{ host: "192.168.1.20", code: "EADDRINUSE" }],
    }),
  };
  const none = combineRemote({ set: held, tailnet: null, lan: true }).status();
  assert.equal(none.state, "unavailable");
  assert.equal(none.code, "remote_bind_failed");
  assert.doesNotMatch(none.recovery, /Other routes/);

  // A vanished address is not a collision: no recovery is shown for it.
  const gone = {
    ...set,
    status: () => ({
      listening: ["192.168.1.20"],
      failed: [{ host: "10.0.0.5", code: "EADDRNOTAVAIL" }],
    }),
  };
  assert.equal(
    combineRemote({ set: gone, tailnet: null, lan: true }).status().code,
    undefined,
  );
});

test("given interfaces that cannot be read, LAN addresses should be empty so explicit hosts stay wanted", () => {
  const unreadable = () => {
    throw new Error("interfaces unavailable");
  };
  assert.deepEqual(safeLanAddresses(unreadable), []);
  assert.deepEqual(
    safeLanAddresses(() => ["192.168.1.20"]),
    ["192.168.1.20"],
  );
});

test("given a refresh while a recheck is binding, the set should keep exactly one timer", async () => {
  const armed = new Set();
  let release;
  const slow = new Promise((resolve) => (release = resolve));
  let calls = 0;
  const set = await startListenerSet({
    listen: async (host) => {
      calls += 1;
      if (calls === 2) await slow;
      return { shutdown: async () => {} };
    },
    port: 8787,
    addresses: () =>
      calls === 0 ? ["192.168.1.20"] : ["192.168.1.20", "10.0.0.5"],
    allowPeer: () => true,
    name: null,
    setTimer: (fn) => {
      const handle = { fn };
      armed.add(handle);
      return handle;
    },
    clearTimer: (handle) => armed.delete(handle),
  });
  assert.equal(armed.size, 1);
  // The timer fires (its handle is spent) and its tick waits on a slow bind.
  const [fired] = armed;
  armed.delete(fired);
  const ticking = fired.fn();
  const refreshed = set.refresh();
  release();
  await Promise.all([ticking, refreshed]);
  assert.equal(armed.size, 1);
  await set.shutdown();
});
