// The relay's two operations as plain functions of (body, config, deps), so they
// can be tested without Vercel or Apple. Neither logs or keeps a payload.
import { issueTicket, openTicket } from "./ticket.js";
import { HOSTS, providerTokens, push } from "./apns.js";

export const DEFAULT_TOPICS = ["dev.purepoint.ios", "com.2witstudios.PurePoint.ipad"];
// APNs accepts 4 KiB for an alert payload.
const MAX_PAYLOAD_BYTES = 4096;

/** Relay configuration from environment variables; missing APNs fields disable sending. */
export function configFrom(env) {
  return {
    secrets: [env.TICKET_SECRET, env.TICKET_SECRET_PREVIOUS].filter(Boolean),
    topics: (env.APNS_TOPICS ?? DEFAULT_TOPICS.join(","))
      .split(",")
      .map((t) => t.trim())
      .filter(Boolean),
    apns:
      env.APNS_KEY_P8 && env.APNS_KEY_ID && env.APNS_TEAM_ID
        ? { keyP8: env.APNS_KEY_P8, keyId: env.APNS_KEY_ID, teamId: env.APNS_TEAM_ID }
        : null,
  };
}

const reply = (status, json) => ({ status, json });
const isObject = (v) => v !== null && typeof v === "object" && !Array.isArray(v);

/** POST /v1/register {apnsToken, topic, environment} -> {ticket} */
export function register(body, config) {
  if (!config.secrets.length) return reply(503, { error: "not_configured" });
  if (!isObject(body)) return reply(400, { error: "bad_request" });
  const { apnsToken, topic } = body;
  // Debug apps send Apple's other name for it; tickets only ever hold "development".
  const environment = body.environment === "sandbox" ? "development" : body.environment;
  if (typeof apnsToken !== "string" || !/^[0-9a-fA-F]{32,200}$/.test(apnsToken)) {
    return reply(400, { error: "bad_token" });
  }
  if (!config.topics.includes(topic)) return reply(400, { error: "unknown_topic" });
  if (!Object.hasOwn(HOSTS, environment)) return reply(400, { error: "bad_environment" });
  const ticket = issueTicket({ token: apnsToken.toLowerCase(), topic, environment }, config.secrets[0]);
  return reply(200, { ticket });
}

/**
 * POST /v1/send {ticket, payload, priority?, collapseId?, expiration?}
 * -> {result: sent|gone|retry|failed, status, reason?}
 */
export async function send(body, config, deps) {
  if (!config.secrets.length || !config.apns) return reply(503, { error: "not_configured" });
  if (!isObject(body)) return reply(400, { error: "bad_request" });
  const registration = openTicket(body.ticket, config.secrets);
  // A ticket for a topic no longer served is as good as forged.
  if (!registration || !config.topics.includes(registration.topic) || !Object.hasOwn(HOSTS, registration.environment)) {
    return reply(401, { error: "bad_ticket" });
  }
  const { payload, collapseId, expiration } = body;
  const priority = body.priority ?? 10;
  if (!isObject(payload) || !isObject(payload.aps)) return reply(400, { error: "bad_payload" });
  if (Buffer.byteLength(JSON.stringify(payload)) > MAX_PAYLOAD_BYTES) {
    return reply(413, { error: "payload_too_large" });
  }
  if (priority !== 10 && priority !== 5) return reply(400, { error: "bad_priority" });
  if (collapseId !== undefined && (typeof collapseId !== "string" || Buffer.byteLength(collapseId) > 64)) {
    return reply(400, { error: "bad_collapse_id" });
  }
  if (expiration !== undefined && !(Number.isInteger(expiration) && expiration >= 0)) {
    return reply(400, { error: "bad_expiration" });
  }
  try {
    const { result, status, reason } = await push(
      { registration, payload, pushType: "alert", priority, collapseId, expiration },
      deps,
    );
    return reply(200, reason ? { result, status, reason } : { result, status });
  } catch {
    // Network failure reaching Apple: the sender may try again.
    return reply(200, { result: "retry", status: 0, reason: "unreachable" });
  }
}

/** The token minter for this process, created once per configuration. */
let minter = null;
export function tokensFor(config) {
  if (!minter || minter.apns !== config.apns) {
    minter = { apns: config.apns, token: providerTokens(config.apns) };
  }
  return minter.token;
}
