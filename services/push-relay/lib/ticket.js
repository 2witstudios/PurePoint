// Push tickets: an APNs token, topic and environment sealed with the relay's
// secret. The daemon stores and presents a ticket but can neither read the
// token inside it nor forge one for another device.
import { createCipheriv, createDecipheriv, hkdfSync, randomBytes } from "node:crypto";

const PREFIX = "pt1.";
const INFO = "purepoint push ticket v1";

function keyFor(secret) {
  if (typeof secret !== "string" || secret.length < 32) {
    throw new Error("TICKET_SECRET must be at least 32 characters");
  }
  return Buffer.from(hkdfSync("sha256", secret, Buffer.alloc(0), INFO, 32));
}

/** Seal one registration. `now` is seconds since the epoch. */
export function issueTicket({ token, topic, environment }, secret, now = Math.floor(Date.now() / 1000)) {
  const iv = randomBytes(12);
  const cipher = createCipheriv("aes-256-gcm", keyFor(secret), iv);
  cipher.setAAD(Buffer.from(PREFIX));
  const body = Buffer.concat([
    cipher.update(JSON.stringify({ t: token, p: topic, e: environment, i: now })),
    cipher.final(),
  ]);
  return PREFIX + Buffer.concat([iv, body, cipher.getAuthTag()]).toString("base64url");
}

/**
 * The registration inside a ticket, or null when it was not sealed with any of
 * the given secrets (the current one first; older ones allow rotation).
 */
export function openTicket(ticket, secrets) {
  if (typeof ticket !== "string" || !ticket.startsWith(PREFIX) || ticket.length > 1024) return null;
  const raw = Buffer.from(ticket.slice(PREFIX.length), "base64url");
  if (raw.length < 12 + 16 + 2) return null;
  const iv = raw.subarray(0, 12);
  const tag = raw.subarray(raw.length - 16);
  const body = raw.subarray(12, raw.length - 16);
  for (const secret of secrets.filter(Boolean)) {
    try {
      const decipher = createDecipheriv("aes-256-gcm", keyFor(secret), iv);
      decipher.setAAD(Buffer.from(PREFIX));
      decipher.setAuthTag(tag);
      const json = Buffer.concat([decipher.update(body), decipher.final()]).toString("utf8");
      const { t, p, e, i } = JSON.parse(json);
      return { token: t, topic: p, environment: e, issuedAt: i };
    } catch {
      // Not this secret; try the next.
    }
  }
  return null;
}
