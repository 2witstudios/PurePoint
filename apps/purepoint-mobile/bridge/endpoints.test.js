import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import {
  allowedHost,
  bindableHost,
  hostClass,
  pairingEndpoint,
  pairingEndpoints,
  orderEndpoints,
  compatibilityEndpoint,
  endpointURL,
} from "./endpoints.js";

const vectors = JSON.parse(
  readFileSync(new URL("../address-rule/vectors.json", import.meta.url), "utf8"),
);
const url = (host) => `wss://${host.includes(":") ? `[${host}]` : host}:8787/v1`;

test("given the shared address vectors, the bridge rule should accept and classify every accepted host", () => {
  for (const { host, class: kind } of vectors.accept) {
    assert.equal(hostClass(host), kind, host);
    assert.equal(allowedHost(host), true, host);
    assert.doesNotThrow(() => pairingEndpoint(url(host)), host);
  }
});

test("given the shared address vectors, the bridge rule should reject public, link-local and malformed hosts", () => {
  for (const { host, why } of vectors.reject) {
    assert.equal(allowedHost(host), false, `${host} (${why})`);
    let parsed = null;
    try {
      parsed = new URL(url(host));
    } catch {}
    // Hosts the URL parser rewrites into an accepted form are out of reach of a URL anyway.
    if (parsed && parsed.hostname.replace(/^\[|\]$/g, "") === host.toLowerCase())
      assert.throws(() => pairingEndpoint(url(host)), `${host} (${why})`);
  }
});

test("given a host name, a listener should bind only explicit IP addresses", () => {
  assert.equal(bindableHost("192.168.1.20"), true);
  assert.equal(bindableHost("100.64.0.1"), true);
  assert.equal(bindableHost("studio.local"), false);
  assert.equal(bindableHost("localhost"), false);
  assert.equal(bindableHost("0.0.0.0"), false);
  assert.equal(bindableHost("::"), false);
});

test("given endpoints from every route, they should be ordered local name, LAN, then tailnet", () => {
  const ordered = orderEndpoints([
    "wss://100.94.14.74:8787/v1",
    "wss://192.168.1.20:8787/v1",
    "wss://studio.local:8787/v1",
    "wss://[fd12::5]:8787/v1",
    "wss://192.168.1.20:8787/v1",
  ]);
  assert.deepEqual(ordered, [
    "wss://studio.local:8787/v1",
    "wss://192.168.1.20:8787/v1",
    "wss://[fd12::5]:8787/v1",
    "wss://100.94.14.74:8787/v1",
  ]);
  assert.equal(compatibilityEndpoint(ordered), "wss://100.94.14.74:8787/v1");
  assert.equal(
    compatibilityEndpoint(ordered.slice(0, 3)),
    "wss://192.168.1.20:8787/v1",
  );
  assert.equal(compatibilityEndpoint([]), null);
  assert.equal(endpointURL("fd12::5", 8787), "wss://[fd12::5]:8787/v1");
});

test("given an endpoint list, it should be bounded, unique and contain the compatibility endpoint", () => {
  const lan = "wss://192.168.1.20:8787/v1";
  const tail = "wss://100.94.14.74:8787/v1";
  assert.deepEqual(pairingEndpoints([lan, tail], tail), [lan, tail]);
  assert.throws(() => pairingEndpoints([], undefined));
  assert.throws(() => pairingEndpoints([lan, lan], lan));
  assert.throws(() => pairingEndpoints([lan], tail));
  assert.throws(() => pairingEndpoints([lan, "wss://8.8.8.8:8787/v1"], lan));
  assert.throws(() => pairingEndpoints(Array(9).fill(0).map((_, i) => `wss://10.0.0.${i + 1}:8787/v1`)));
});
