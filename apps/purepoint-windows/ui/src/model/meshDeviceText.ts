// Port of apps/purepoint-macos/purepoint-macos/Models/MeshDeviceText.swift: the words Settings ›
// Machines & devices shows for a mesh row (C44). Pure, so it is tested without a view.
//
// Differences from Swift: the certificate date is formatted with `Intl` in the system locale
// (`date.formatted(.dateTime.year().month(.abbreviated).day())` on the Mac).

import type { MeshComputerRow } from './meshDeviceCatalog.ts';
import { presentMeshError } from './meshErrors.ts';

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

/** The words for each skip reason; one a newer daemon adds reads "skipped". */
const SKIPPED: Readonly<Record<string, string>> = {
  identity: 'wrong identity',
  rule: 'not allowed by a rule',
  timeout: 'timed out',
  version: 'no common protocol',
  unreachable: 'unreachable',
};

/** Why a route was skipped. */
export function skipReasonWords(reason: string): string {
  return Object.hasOwn(SKIPPED, reason) ? (SKIPPED[reason] ?? 'skipped') : 'skipped';
}

/** A certificate's day, in the system locale. */
export function meshDay(unixSeconds: number): string {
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
