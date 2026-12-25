import { test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "node:http2";
import { generateKeyPairSync, verify } from "node:crypto";
import { issueTicket, openTicket } from "../lib/ticket.js";
import { classify, http2Request, providerTokens } from "../lib/apns.js";
import { configFrom, register, send } from "../lib/handlers.js";

const SECRET = "s".repeat(40);
const TOKEN = "ab".repeat(32);
const env = { TICKET_SECRET: SECRET, APNS_KEY_P8: "unused", APNS_KEY_ID: "KEY123", APNS_TEAM_ID: "M96WTV3CKX" };
const alert = { aps: { alert: { title: "PurePoint", body: "An agent needs you" }, "mutable-content": 1 }, pp: { v: 1 } };

function ticketFor(topic = "dev.purepoint.ios", environment = "production") {
  return register({ apnsToken: TOKEN, topic, environment }, configFrom(env)).json.ticket;
}

test("given a sealed ticket, should open only with a secret that sealed it and hide the token", () => {
  const ticket = issueTicket({ token: TOKEN, topic: "dev.purepoint.ios", environment: "development" }, SECRET, 100);
  assert.ok(ticket.startsWith("pt1."));
  assert.ok(!ticket.includes(TOKEN) && !Buffer.from(ticket.slice(4), "base64url").toString("latin1").includes(TOKEN));
  assert.deepEqual(openTicket(ticket, [SECRET]), {
    token: TOKEN, topic: "dev.purepoint.ios", environment: "development", issuedAt: 100,
  });
  assert.equal(openTicket(ticket, ["x".repeat(40)]), null);
  assert.deepEqual(openTicket(ticket, ["x".repeat(40), SECRET])?.token, TOKEN, "a rotated-out secret still opens");
  const raw = Buffer.from(ticket.slice(4), "base64url");
  raw[20] ^= 1;
  assert.equal(openTicket(`pt1.${raw.toString("base64url")}`, [SECRET]), null, "tampering is refused");
  for (const bad of [undefined, 42, "", "pt1.", "pt2.abc", "pt1." + "A".repeat(2000)]) {
    assert.equal(openTicket(bad, [SECRET]), null);
  }
});

test("given an APNs key, should mint an ES256 provider token Apple can verify and reuse it for 50 minutes", () => {
  const { privateKey, publicKey } = generateKeyPairSync("ec", { namedCurve: "P-256" });
  const pem = privateKey.export({ type: "pkcs8", format: "pem" });
  // Vercel environment variables often hold the key with escaped newlines.
  const mint = providerTokens({ keyP8: pem.replace(/\n/g, "\\n"), keyId: "KEY123", teamId: "TEAM" });
  const jwt = mint(1000);
  const [header, claims, signature] = jwt.split(".");
  assert.deepEqual(JSON.parse(Buffer.from(header, "base64url")), { alg: "ES256", kid: "KEY123" });
  assert.deepEqual(JSON.parse(Buffer.from(claims, "base64url")), { iss: "TEAM", iat: 1000 });
  assert.ok(verify("sha256", Buffer.from(`${header}.${claims}`), { key: publicKey, dsaEncoding: "ieee-p1363" },
    Buffer.from(signature, "base64url")));
  assert.equal(mint(1000 + 49 * 60), jwt);
  assert.notEqual(mint(1000 + 50 * 60), jwt);
});

test("given APNs answers, should tell the sender to keep, drop or retry the device", () => {
  assert.equal(classify(200), "sent");
  assert.equal(classify(410, "Unregistered"), "gone");
  assert.equal(classify(400, "BadDeviceToken"), "gone");
  assert.equal(classify(400, "DeviceTokenNotForTopic"), "gone");
  assert.equal(classify(400, "PayloadTooLarge"), "failed");
  assert.equal(classify(429, "TooManyRequests"), "retry");
  assert.equal(classify(503), "retry");
  assert.equal(classify(403, "ExpiredProviderToken"), "retry");
  assert.equal(classify(403, "BadCertificate"), "failed");
});

test("given registrations, should issue tickets only for allowed topics, environments and tokens", () => {
  const config = configFrom(env);
  assert.equal(register({ apnsToken: TOKEN, topic: "com.2witstudios.PurePoint.ipad", environment: "development" }, config).status, 200);
  assert.deepEqual(register({ apnsToken: TOKEN, topic: "com.evil.app", environment: "production" }, config).json, { error: "unknown_topic" });
  assert.deepEqual(register({ apnsToken: TOKEN, topic: "dev.purepoint.ios", environment: "staging" }, config).json, { error: "bad_environment" });
  assert.deepEqual(register({ apnsToken: "nothex", topic: "dev.purepoint.ios", environment: "production" }, config).json, { error: "bad_token" });
  assert.deepEqual(register({ apnsToken: TOKEN, topic: "dev.purepoint.ios", environment: "__proto__" }, config).json, { error: "bad_environment" });
  assert.equal(register(null, config).status, 400);
  assert.equal(register({}, configFrom({})).status, 503, "no secret configured");
  assert.equal(register({ apnsToken: TOKEN, topic: "only.this", environment: "production" }, configFrom({ ...env, APNS_TOPICS: "only.this" })).status, 200);
});

test("given a debug build's sandbox environment, should issue a development ticket", () => {
  const ticket = ticketFor("dev.purepoint.ios", "sandbox");
  assert.equal(openTicket(ticket, [SECRET])?.environment, "development");
});

test("given a valid ticket, should push to the ticket's device and environment with the given headers", async () => {
  const calls = [];
  const deps = { token: () => "jwt", request: async (r) => (calls.push(r), { status: 200 }) };
  const ticket = ticketFor("com.2witstudios.PurePoint.ipad", "development");
  const out = await send({ ticket, payload: alert, collapseId: "agent-1", priority: 10, expiration: 0 }, configFrom(env), deps);
  assert.deepEqual(out, { status: 200, json: { result: "sent", status: 200 } });
  assert.equal(calls.length, 1);
  assert.equal(calls[0].origin, "https://api.sandbox.push.apple.com");
  assert.equal(calls[0].path, `/3/device/${TOKEN}`);
  assert.deepEqual(calls[0].headers, {
    authorization: "bearer jwt",
    "apns-topic": "com.2witstudios.PurePoint.ipad",
    "apns-push-type": "alert",
    "apns-priority": "10",
    "content-type": "application/json",
    "apns-collapse-id": "agent-1",
    "apns-expiration": "0",
  });
  assert.deepEqual(JSON.parse(calls[0].body), alert);
});

test("given a forged ticket or bad push, should refuse without contacting Apple", async () => {
  let called = false;
  const deps = { token: () => "jwt", request: async () => ((called = true), { status: 200 }) };
  const config = configFrom(env);
  const forged = issueTicket({ token: TOKEN, topic: "dev.purepoint.ios", environment: "production" }, "f".repeat(40));
  assert.equal((await send({ ticket: forged, payload: alert }, config, deps)).status, 401);
  const foreignTopic = issueTicket({ token: TOKEN, topic: "com.evil.app", environment: "production" }, SECRET);
  assert.equal((await send({ ticket: foreignTopic, payload: alert }, config, deps)).status, 401);
  const ticket = ticketFor();
  const big = { aps: { alert: { body: "x".repeat(5000) } } };
  assert.equal((await send({ ticket, payload: big }, config, deps)).status, 413);
  assert.equal((await send({ ticket, payload: { notAps: 1 } }, config, deps)).status, 400);
  assert.equal((await send({ ticket, payload: alert, priority: 7 }, config, deps)).status, 400);
  assert.equal((await send({ ticket, payload: alert, collapseId: "c".repeat(65) }, config, deps)).status, 400);
  assert.equal((await send({ ticket, payload: alert, expiration: -1 }, config, deps)).status, 400);
  assert.equal((await send({ ticket, payload: alert }, configFrom({ TICKET_SECRET: SECRET }), deps)).status, 503);
  assert.equal(called, false);
});

test("given Apple says the device is gone or is unreachable, should report gone or retry", async () => {
  const config = configFrom(env);
  const ticket = ticketFor();
  const gone = { token: () => "jwt", request: async () => ({ status: 410, reason: "Unregistered" }) };
  assert.deepEqual((await send({ ticket, payload: alert }, config, gone)).json, { result: "gone", status: 410, reason: "Unregistered" });
  const down = { token: () => "jwt", request: async () => { throw new Error("ECONNRESET"); } };
  assert.deepEqual((await send({ ticket, payload: alert }, config, down)).json, { result: "retry", status: 0, reason: "unreachable" });
});

test("given an HTTP/2 server, should send the request and read its status and reason", async () => {
  const seen = [];
  const server = createServer();
  server.on("stream", (stream, headers) => {
    let body = "";
    stream.on("data", (c) => (body += c));
    stream.on("end", () => {
      seen.push({ headers, body });
      stream.respond({ ":status": 400, "content-type": "application/json" });
      stream.end(JSON.stringify({ reason: "BadDeviceToken" }));
    });
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  try {
    const { port } = server.address();
    const out = await http2Request({
      origin: `http://127.0.0.1:${port}`,
      path: `/3/device/${TOKEN}`,
      headers: { "apns-topic": "dev.purepoint.ios" },
      body: "{}",
    });
    assert.deepEqual(out, { status: 400, reason: "BadDeviceToken" });
    assert.equal(seen[0].headers[":path"], `/3/device/${TOKEN}`);
    assert.equal(seen[0].headers["apns-topic"], "dev.purepoint.ios");
    assert.equal(seen[0].body, "{}");
  } finally {
    server.close();
  }
});

test("given a Vercel request, should accept only POST JSON and never cache the answer", async () => {
  const { route } = await import("../lib/vercel.js");
  const response = () => {
    const res = { headers: {}, code: 0, body: null };
    res.setHeader = (k, v) => (res.headers[k] = v);
    res.status = (c) => ((res.code = c), res);
    res.json = (b) => ((res.body = b), res);
    return res;
  };
  const handler = route(async (body) => ({ status: 200, json: { echo: body } }));
  const get = response();
  await handler({ method: "GET" }, get);
  assert.equal(get.code, 405);
  assert.equal(get.headers.allow, "POST");
  const post = response();
  await handler({ method: "POST", body: '{"a":1}' }, post);
  assert.deepEqual(post.body, { echo: { a: 1 } });
  assert.equal(post.headers["cache-control"], "no-store");
  const junk = response();
  await handler({ method: "POST", body: "{" }, junk);
  assert.deepEqual(junk.body, { echo: null });
});
