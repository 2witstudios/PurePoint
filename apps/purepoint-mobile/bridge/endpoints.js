import { isIP, BlockList } from "node:net";

/**
 * The one address rule (LANP-1), shared with the iPhone and iPad apps through
 * `../address-rule/vectors.json`. Private-network, tailnet, loopback and
 * single-label `.local` hosts are accepted; public, link-local, wildcard,
 * multicast and malformed ones are not. Identity never comes from an address:
 * every accepted endpoint still needs the pinned certificate and `hostId`.
 */
const tailnet = new BlockList();
tailnet.addSubnet("100.64.0.0", 10, "ipv4");
tailnet.addSubnet("fd7a:115c:a1e0::", 48, "ipv6");
const privateNetwork = new BlockList();
privateNetwork.addSubnet("10.0.0.0", 8, "ipv4");
privateNetwork.addSubnet("172.16.0.0", 12, "ipv4");
privateNetwork.addSubnet("192.168.0.0", 16, "ipv4");
privateNetwork.addSubnet("fc00::", 7, "ipv6");

const label = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/;
const strictIPv4 =
  /^(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)(?:\.(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)){3}$/;

/** "loopback" | "tailnet" | "private" | "local" | null (rejected). */
export function hostClass(raw) {
  if (typeof raw !== "string") return null;
  const host = raw.toLowerCase();
  if (host === "127.0.0.1" || host === "::1" || host === "localhost")
    return "loopback";
  const family = isIP(host);
  if (family === 4) {
    if (!strictIPv4.test(host)) return null;
    if (tailnet.check(host, "ipv4")) return "tailnet";
    return privateNetwork.check(host, "ipv4") ? "private" : null;
  }
  if (family === 6) {
    // Zone IDs, IPv4-mapped and embedded dotted forms are never endpoints.
    if (host.includes("%") || host.includes(".")) return null;
    if (tailnet.check(host, "ipv6")) return "tailnet";
    return privateNetwork.check(host, "ipv6") ? "private" : null;
  }
  const labels = host.split(".");
  if (!labels.every((part) => label.test(part))) return null;
  if (labels.length === 2 && labels[1] === "local") return "local";
  if (labels.length >= 3 && host.endsWith(".ts.net")) return "tailnet";
  return null;
}

export function allowedHost(host) {
  return hostClass(host) !== null;
}

/** A listener binds only an explicit accepted IP address, never a name or wildcard. */
export function bindableHost(host) {
  return isIP(host) !== 0 && allowedHost(host);
}

export function pairingEndpoint(endpoint) {
  const url = new URL(endpoint);
  // The URL parser rewrites shorthand IPv4 (`10.0.1`) and IPv4-mapped IPv6 into forms
  // the rule accepts; the shared rule (and the apps) judge the host as written.
  const written = /^[a-z][a-z0-9+.-]*:\/\/(?:\[([^\]]*)\]|([^/?#:]*))/i.exec(
    String(endpoint),
  );
  if (
    !written ||
    !allowedHost(written[1] ?? written[2]) ||
    url.protocol !== "wss:" ||
    !allowedHost(url.hostname.replace(/^\[|\]$/g, "")) ||
    url.pathname !== "/v1" ||
    url.username ||
    url.password ||
    url.search ||
    url.hash
  )
    throw new Error(
      "Enrollment requires an explicit private-network, tailnet or loopback WSS endpoint ending in /v1.",
    );
  return url;
}

export const MAX_ENDPOINTS = 8;

/**
 * Validate an ordered endpoint list for one host. Every entry passes the
 * address rule, entries are unique, and the compatibility `endpoint` is one
 * of them.
 */
export function pairingEndpoints(endpoints, endpoint) {
  if (
    !Array.isArray(endpoints) ||
    endpoints.length < 1 ||
    endpoints.length > MAX_ENDPOINTS
  )
    throw new Error(`Enrollment carries 1–${MAX_ENDPOINTS} endpoints.`);
  const hrefs = endpoints.map((entry) => pairingEndpoint(entry).href);
  if (new Set(hrefs).size !== hrefs.length)
    throw new Error("Enrollment endpoints must be unique.");
  if (endpoint !== undefined && !hrefs.includes(pairingEndpoint(endpoint).href))
    throw new Error("The compatibility endpoint must be one of the endpoints.");
  return hrefs;
}

const rank = { local: 0, private: 1, tailnet: 2, loopback: 3 };
const hostOf = (url) => new URL(url).hostname.replace(/^\[|\]$/g, "");

/** Local hostname first, then LAN addresses, then tailnet (plan §3). Stable within a class. */
export function orderEndpoints(urls) {
  return [...new Set(urls)]
    .map((url, index) => ({
      url,
      index,
      rank: rank[hostClass(hostOf(url))] ?? 9,
    }))
    .sort((a, b) => a.rank - b.rank || a.index - b.index)
    .map((entry) => entry.url);
}

/**
 * The single `endpoint` installed apps understand: the first tailnet IP entry
 * (older apps accept only tailnet), otherwise the first private-network IP.
 */
export function compatibilityEndpoint(urls) {
  const ip = urls.filter((url) => isIP(hostOf(url)) !== 0);
  return (
    ip.find((url) => hostClass(hostOf(url)) === "tailnet") ??
    ip.find((url) => hostClass(hostOf(url)) === "private") ??
    urls[0] ??
    null
  );
}

/**
 * At most `max` endpoints for one pairing code (the apps accept 1–8), from an
 * ordered, unique list, always keeping the compatibility endpoint for installed apps.
 */
export function capEndpoints(ordered, max = MAX_ENDPOINTS) {
  const first = ordered.slice(0, max);
  if (ordered.length <= max) return first;
  const keep = compatibilityEndpoint(ordered);
  return keep && !first.includes(keep)
    ? [...first.slice(0, max - 1), keep]
    : first;
}

export function endpointURL(host, port) {
  return `wss://${host.includes(":") ? `[${host}]` : host}:${port}/v1`;
}
