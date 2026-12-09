// Port of apps/purepoint-macos/purepoint-macos/Models/DeviceCatalog.swift (LANP-12/13, LANP-15):
// the devices Settings › Devices lists and how each is reached.
//
// Differences from Swift: there is no paired-computer kind (that is the iPad's: Windows hosts
// Point Guard like the Mac), and "this PC" replaces "this Mac".
import { endpointHostClass } from '../model/piChatDomain.ts';
import type { SfSymbolName } from '../theme/icons.ts';

/**
 * How a device is reached. Shown as status only; routes are never managed on their own. Labels
 * follow the shared address rule (`hostClass`): tailnet addresses and `*.ts.net` are Tailscale;
 * private-network addresses and the `.local` name are the local network, shown as Wi-Fi.
 */
export type DeviceRoute = 'wifi' | 'tailscale' | 'ssh';

export const ROUTE_TITLES: Record<DeviceRoute, string> = {
  wifi: 'Wi-Fi',
  tailscale: 'Tailscale',
  ssh: 'SSH',
};

export const ROUTE_SYMBOLS: Record<DeviceRoute, SfSymbolName> = {
  wifi: 'wifi',
  tailscale: 'network',
  ssh: 'terminal',
};

/**
 * The route an endpoint (`wss://host:port/v1`, or a bare host) uses; null for loopback, public
 * and malformed hosts, which are never phone routes.
 */
export function routeOf(endpoint: string): DeviceRoute | null {
  switch (endpointHostClass(endpoint)) {
    case 'tailnet':
      return 'tailscale';
    case 'private':
    case 'local':
      return 'wifi';
    default:
      return null;
  }
}

/**
 * Unique routes of `endpoints`, in the order they first appear (the bridge orders endpoints
 * `.local` first, then LAN addresses, then tailnet).
 */
export function routesFor(endpoints: readonly string[]): DeviceRoute[] {
  const seen: DeviceRoute[] = [];
  for (const endpoint of endpoints) {
    const route = routeOf(endpoint);
    if (route !== null && !seen.includes(route)) seen.push(route);
  }
  return seen;
}

/** "Wi-Fi · Tailscale", or null when nothing listens. */
export function routeSummary(endpoints: readonly string[]): string | null {
  const routes = routesFor(endpoints);
  return routes.length === 0 ? null : routes.map((route) => ROUTE_TITLES[route]).join(' · ');
}

/** What a device is: this PC hosts Point Guard; SSH computers run agents; the rest control. */
export type DeviceKind = 'thisComputer' | 'sshComputer' | 'phone' | 'tablet';

/** One entry in Settings › Devices. */
export interface DeviceEntry {
  readonly id: string;
  readonly name: string;
  readonly kind: DeviceKind;
  readonly routes: readonly DeviceRoute[];
  /** Secondary line: the SSH destination. */
  readonly detail: string | null;
}

export function deviceSymbol(kind: DeviceKind): SfSymbolName {
  switch (kind) {
    case 'thisComputer':
      return 'desktopcomputer';
    case 'sshComputer':
      return 'server.rack';
    case 'phone':
      return 'iphone';
    case 'tablet':
      return 'ipad';
  }
}

export function isComputer(kind: DeviceKind): boolean {
  return kind === 'thisComputer' || kind === 'sshComputer';
}

export interface DeviceCatalog {
  readonly computers: readonly DeviceEntry[];
  readonly phonesAndTablets: readonly DeviceEntry[];
}

export interface SshComputer {
  readonly id: string;
  readonly name: string;
  readonly sshHost: string;
}

export interface Controller {
  readonly id: string;
  readonly name: string;
}

/**
 * Devices grouped as Settings › Devices lists them: Computers run agents (this PC with its
 * listening endpoints first, then SSH-added computers); Phones & tablets control them, a tablet
 * when its name says iPad (the name the device paired with).
 */
export function buildDeviceCatalog({
  thisComputer,
  sshComputers = [],
  controllers = [],
}: {
  thisComputer: { name: string; endpoints: readonly string[] } | null;
  sshComputers?: readonly SshComputer[];
  controllers?: readonly Controller[];
}): DeviceCatalog {
  const computers: DeviceEntry[] = [];
  if (thisComputer !== null)
    computers.push({
      id: 'this-computer',
      name: thisComputer.name,
      kind: 'thisComputer',
      routes: routesFor(thisComputer.endpoints),
      detail: null,
    });
  for (const computer of sshComputers)
    computers.push({
      id: computer.id,
      name: computer.name,
      kind: 'sshComputer',
      routes: ['ssh'],
      detail: computer.sshHost,
    });
  const phonesAndTablets = controllers.map((controller): DeviceEntry => ({
    id: controller.id,
    name: controller.name,
    kind: controller.name.toLowerCase().includes('ipad') ? 'tablet' : 'phone',
    routes: [],
    detail: null,
  }));
  return { computers, phonesAndTablets };
}

/**
 * The text form of a pairing code, for Copy on this PC and Paste or typing on a phone or tablet.
 * Matches `pu phone pair --text` and the iPhone's `PairingCode.pastePrefix`.
 */
export const PAIRING_TEXT_PREFIX = 'purepoint-pair:';

export function pairingText(payload: string): string {
  return PAIRING_TEXT_PREFIX + payload;
}

/**
 * The QR JSON inside pasted or typed text: surrounding whitespace trimmed and the
 * `purepoint-pair:` prefix dropped when present. Validation stays with the code parser.
 */
export function pairingJson(text: string): string {
  const trimmed = text.trim();
  return trimmed.startsWith(PAIRING_TEXT_PREFIX)
    ? trimmed.slice(PAIRING_TEXT_PREFIX.length)
    : trimmed;
}
