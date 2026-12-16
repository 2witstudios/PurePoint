// Port of apps/purepoint-macos/purepoint-macos/Models/DeviceCatalog.swift: the computers Settings ›
// Devices lists outside the mesh group (this PC, SSH-added computers) and how each is reached.
// Phones and tablets are mesh devices only (C47: LANP pairing is gone), listed from the roster.
//
// Differences from Swift: "this PC" replaces "this Mac".
import type { SfSymbolName } from '../theme/icons.ts';

/** How a computer is reached. Shown as status only. */
export type DeviceRoute = 'ssh';

export const ROUTE_TITLES: Record<DeviceRoute, string> = {
  ssh: 'SSH',
};

export const ROUTE_SYMBOLS: Record<DeviceRoute, SfSymbolName> = {
  ssh: 'terminal',
};

/** What a computer is: this PC hosts Point Guard; SSH computers run agents. */
export type DeviceKind = 'thisComputer' | 'sshComputer';

/** One computer in Settings › Devices. */
export interface DeviceEntry {
  readonly id: string;
  readonly name: string;
  readonly kind: DeviceKind;
  readonly routes: readonly DeviceRoute[];
  /** Secondary line: the SSH destination. */
  readonly detail: string | null;
}

export function deviceSymbol(kind: DeviceKind): SfSymbolName {
  return kind === 'thisComputer' ? 'desktopcomputer' : 'server.rack';
}

export interface DeviceCatalog {
  readonly computers: readonly DeviceEntry[];
}

export interface SshComputer {
  readonly id: string;
  readonly name: string;
  readonly sshHost: string;
}

/** The computers as Settings › Devices lists them: this PC first, then SSH-added computers. */
export function buildDeviceCatalog({
  thisComputer,
  sshComputers = [],
}: {
  thisComputer: { name: string } | null;
  sshComputers?: readonly SshComputer[];
}): DeviceCatalog {
  const computers: DeviceEntry[] = [];
  if (thisComputer !== null)
    computers.push({
      id: 'this-computer',
      name: thisComputer.name,
      kind: 'thisComputer',
      routes: [],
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
  return { computers };
}
