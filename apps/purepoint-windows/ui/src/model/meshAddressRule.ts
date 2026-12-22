// The shared address rule (LANP-1), the port of the Swift `MeshAddressRule`: which hosts a mesh
// or device endpoint may name. Checked against apps/purepoint-mobile/address-rule/vectors.json,
// as the Swift rule and the bridge's `endpoints.js` are.

/** Why a host is an allowed endpoint (the shared address rule, LANP-1). */
export type HostClass = 'loopback' | 'private' | 'tailnet' | 'local';

const DNS_LABEL = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/;
const STRICT_IPV4 =
  /^(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)(?:\.(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)){3}$/;

/** The 16 bytes of an IPv6 literal without zone or dotted tail, or null. */
function ipv6Bytes(host: string): number[] | null {
  if (!/^[0-9a-f:]+$/.test(host)) return null;
  const halves = host.split('::');
  if (halves.length > 2) return null;
  const groups = (part: string | undefined) =>
    part === undefined || part === '' ? [] : part.split(':');
  const head = groups(halves[0]);
  const tail = groups(halves[1]);
  const all = [...head, ...tail];
  if (!all.every((group) => /^[0-9a-f]{1,4}$/.test(group))) return null;
  if (halves.length === 2 ? all.length > 7 : all.length !== 8) return null;
  const words = [...head, ...Array<string>(8 - all.length).fill('0'), ...tail].map((group) =>
    parseInt(group, 16),
  );
  return words.flatMap((word) => [word >> 8, word & 0xff]);
}

/**
 * The class of a URL host given without brackets, or null when it is not an allowed endpoint
 * (the Swift `MeshAddressRule.hostClass`, the bridge's `endpoints.js` `hostClass`; all are
 * checked against apps/purepoint-mobile/address-rule/vectors.json). Loopback, private-network
 * (10/8, 172.16/12, 192.168/16, fc00::/7), tailnet (100.64/10, fd7a:115c:a1e0::/48, `*.ts.net`)
 * and single-label `.local` hosts are accepted; public, link-local, wildcard, multicast,
 * zone-scoped, IPv4-mapped and malformed hosts are not.
 */
export function hostClass(raw: string): HostClass | null {
  const host = raw.toLowerCase();
  if (host === '127.0.0.1' || host === '::1' || host === 'localhost') return 'loopback';
  if (STRICT_IPV4.test(host)) {
    const [a = 0, b = 0] = host.split('.').map(Number);
    if (a === 100 && (b & 0xc0) === 64) return 'tailnet';
    if (a === 10 || (a === 172 && (b & 0xf0) === 16) || (a === 192 && b === 168)) return 'private';
    return null;
  }
  if (host.includes(':')) {
    // Zone IDs, IPv4-mapped and embedded dotted forms are never endpoints.
    const bytes = ipv6Bytes(host);
    if (bytes === null) return null;
    const tailnet = [0xfd, 0x7a, 0x11, 0x5c, 0xa1, 0xe0];
    if (tailnet.every((byte, index) => bytes[index] === byte)) return 'tailnet';
    return ((bytes[0] ?? 0) & 0xfe) === 0xfc ? 'private' : null;
  }
  const labels = host.split('.');
  if (!labels.every((label) => DNS_LABEL.test(label))) return null;
  if (labels.length === 2 && labels[1] === 'local') return 'local';
  if (labels.length >= 3 && host.endsWith('.ts.net')) return 'tailnet';
  return null;
}

/**
 * The class of an endpoint's host (`wss://host:port/v1`, or a bare host), or null. The host is
 * judged as written: the WHATWG URL parser would rewrite shorthand IPv4 (`10.0.1`) into a form
 * the rule accepts, as the bridge's `pairingEndpoint` notes.
 */
export function endpointHostClass(endpoint: string): HostClass | null {
  if (!endpoint.includes('://')) return hostClass(endpoint.replace(/^\[|\]$/g, ''));
  const written = /^[a-z][a-z0-9+.-]*:\/\/(?:\[([^\]]*)\]|([^/?#:]*))/i.exec(endpoint);
  const host = written?.[1] ?? written?.[2] ?? '';
  return host === '' ? null : hostClass(host);
}
