// Token-based APNs: an ES256 provider token and one HTTP/2 request per push.
import { connect } from "node:http2";
import { createPrivateKey, sign } from "node:crypto";

export const HOSTS = {
  production: "https://api.push.apple.com",
  development: "https://api.sandbox.push.apple.com",
};

// Apple rejects tokens older than an hour and throttles refreshes more often
// than every 20 minutes.
const TOKEN_LIFETIME_S = 50 * 60;

/** A provider token minter that reuses each token for 50 minutes. */
export function providerTokens({ keyP8, keyId, teamId }) {
  const key = createPrivateKey(keyP8.replace(/\\n/g, "\n"));
  let cached = null;
  return (now = Math.floor(Date.now() / 1000)) => {
    if (cached && now - cached.iat < TOKEN_LIFETIME_S && now >= cached.iat) return cached.jwt;
    const part = (o) => Buffer.from(JSON.stringify(o)).toString("base64url");
    const input = `${part({ alg: "ES256", kid: keyId })}.${part({ iss: teamId, iat: now })}`;
    const signature = sign("sha256", Buffer.from(input), { key, dsaEncoding: "ieee-p1363" });
    cached = { iat: now, jwt: `${input}.${signature.toString("base64url")}` };
    return cached.jwt;
  };
}

/**
 * What a push's APNs answer means for the sender:
 * sent, gone (drop this device), retry (later) or failed (do not retry).
 */
export function classify(status, reason) {
  if (status === 200) return "sent";
  if (status === 410) return "gone";
  if (status === 400 && ["BadDeviceToken", "DeviceTokenNotForTopic"].includes(reason)) return "gone";
  if (status === 429 || status >= 500) return "retry";
  if (status === 403 && ["ExpiredProviderToken", "InvalidProviderToken"].includes(reason)) return "retry";
  return "failed";
}

/** Send one request over HTTP/2. Resolves `{ status, reason }`. */
export function http2Request({ origin, path, headers, body, timeoutMs = 10_000 }) {
  return new Promise((resolve, reject) => {
    const session = connect(origin);
    const done = (fn, value) => {
      session.close();
      fn(value);
    };
    session.on("error", (error) => done(reject, error));
    const req = session.request({ ":method": "POST", ":path": path, ...headers });
    req.setTimeout(timeoutMs, () => req.close());
    let status = 0;
    const chunks = [];
    req.on("response", (h) => (status = h[":status"]));
    req.on("data", (c) => chunks.push(c));
    req.on("error", (error) => done(reject, error));
    req.on("end", () => {
      let reason;
      try {
        reason = JSON.parse(Buffer.concat(chunks).toString("utf8") || "{}").reason;
      } catch {
        reason = undefined;
      }
      done(resolve, { status, reason });
    });
    req.end(body);
  });
}

/** Push one notification to one registration. */
export async function push({ registration, payload, pushType, priority, collapseId, expiration }, { token, request = http2Request }) {
  const headers = {
    authorization: `bearer ${token()}`,
    "apns-topic": registration.topic,
    "apns-push-type": pushType,
    "apns-priority": String(priority),
    "content-type": "application/json",
  };
  if (collapseId) headers["apns-collapse-id"] = collapseId;
  if (expiration !== undefined) headers["apns-expiration"] = String(expiration);
  const { status, reason } = await request({
    origin: HOSTS[registration.environment],
    path: `/3/device/${registration.token}`,
    headers,
    body: JSON.stringify(payload),
  });
  return { result: classify(status, reason), status, reason };
}
