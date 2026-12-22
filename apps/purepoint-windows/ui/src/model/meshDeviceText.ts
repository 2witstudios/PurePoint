// Port of apps/purepoint-macos/purepoint-macos/Models/MeshDeviceText.swift: the words Settings ›
// Devices shows for a mesh row (C44). Pure, so it is tested without a view.
//
// Differences from Swift: the certificate date is formatted with `Intl` in the system locale
// (`date.formatted(.dateTime.year().month(.abbreviated).day())` on the Mac).

import type { MeshComputerRow } from './meshDeviceCatalog.ts';
import { presentMeshError } from './meshErrors.ts';

/** C30's label for a remote ID: `<name>:<id>`. */
export function meshLabel(name: string, memberId: string): string {
  return name + ':' + memberId;
}

/**
 * The row's state in a few words: "Checking…" before the first probe, the C43 table's title when a
 * refusal names a listed code, else the C31 state.
 */
export function meshRowState(row: MeshComputerRow): string | null {
  if (row.source === 'this') return 'This machine';
  if (row.checking) return 'Checking…';
  if (row.state === null) return null;
  if (row.error !== null) {
    const shown = presentMeshError(row.error.code, row.name, null);
    if (shown !== null) return shown.title;
  }
  switch (row.state) {
    case 'ok':
      return 'Connected';
    case 'unreachable':
      return `Can't reach ${row.name}`;
    case 'timeout':
      return 'Timed out';
    case 'not_granted':
      return `Not allowed on ${row.name}`;
    case 'revoked':
      return 'Removed from the mesh';
    case 'identity':
      return `${row.name} answered with the wrong identity`;
    case 'version':
      return `${row.name} runs an older PurePoint`;
    case 'expired':
      return 'Certificate expired';
    case 'not_listed':
      return `${row.name} doesn't know this machine yet`;
    case 'error':
      return 'Error';
    case 'self':
      return 'This machine';
  }
}

/**
 * What went wrong, under the state: the C43 table's message for a listed code, else the daemon's
 * message with its code. Null with no error. An `error` row is shown this way and never as offline
 * (#561 gate ruling).
 */
export function meshRowProblem(row: MeshComputerRow): string | null {
  if (row.error === null) return null;
  // Not a failure: the policy that added this machine is on its way (V9).
  if (row.state === 'not_listed')
    return 'It will once it gets the mesh policy that added this machine.';
  const shown = presentMeshError(row.error.code, row.name, null);
  return shown === null ? `${row.error.message} (${row.error.code})` : shown.message;
}

/** How it is reached and how it answered: route, round trip, versions, last seen. */
export function meshRowDetails(row: MeshComputerRow, nowSeconds: number): string[] {
  const parts: string[] = [];
  if (row.route === 'direct')
    parts.push(row.address === null ? 'Direct' : `Direct · ${row.address}`);
  else if (row.route === 'hub') parts.push('Through the hub');
  if (row.rttMs !== null) parts.push(`${String(row.rttMs)} ms`);
  if (row.daemonVersion !== null) parts.push(`PurePoint ${row.daemonVersion}`);
  if (row.policyVersion !== null) parts.push(`Policy ${String(row.policyVersion)}`);
  if (row.state !== 'ok' && row.lastSeen !== null) {
    parts.push('Last seen ' + meshAgo(row.lastSeen, nowSeconds));
  }
  return parts;
}

/** The words for each skip reason; one a newer daemon adds reads "skipped". */
const SKIPPED: Readonly<Record<string, string>> = {
  identity: 'wrong identity',
  rule: 'not allowed by a rule',
  timeout: 'timed out',
  version: 'no common protocol',
  unreachable: 'unreachable',
};

function skipReasonWords(reason: string): string {
  return Object.hasOwn(SKIPPED, reason) ? (SKIPPED[reason] ?? 'skipped') : 'skipped';
}

/** The routes it tried and why each was skipped. */
export function meshRowTried(row: MeshComputerRow): string | null {
  if (row.tried.length === 0) return null;
  return (
    'Tried ' +
    row.tried
      .map(
        (tried) =>
          `${tried.candidate}${tried.route === 'hub' ? ' through the hub' : ''} (${skipReasonWords(tried.skipped)})`,
      )
      .join(', ')
  );
}

/** "Admin", and when the certificate expires. */
export function meshMembership(
  admin: boolean,
  certNotAfter: number | null,
  nowSeconds: number,
  formatDay: (unixSeconds: number) => string = defaultDay,
): string | null {
  const parts: string[] = [];
  if (admin) parts.push('Admin');
  if (certNotAfter !== null) {
    const day = formatDay(certNotAfter);
    parts.push(
      certNotAfter < nowSeconds ? `Certificate expired ${day}` : `Certificate until ${day}`,
    );
  }
  return parts.length === 0 ? null : parts.join(' · ');
}

function defaultDay(unixSeconds: number): string {
  return new Date(unixSeconds * 1000).toLocaleDateString(undefined, {
    year: 'numeric',
    month: 'short',
    day: 'numeric',
  });
}

/** Seconds since `unix`, in words. */
export function meshAgo(unix: number, nowSeconds: number): string {
  const seconds = Math.max(0, Math.floor(nowSeconds) - Math.floor(unix));
  if (seconds < 60) return 'just now';
  if (seconds < 3600) return `${String(Math.floor(seconds / 60))} min ago`;
  if (seconds < 86_400) return `${String(Math.floor(seconds / 3600))} h ago`;
  return `${String(Math.floor(seconds / 86_400))} d ago`;
}
