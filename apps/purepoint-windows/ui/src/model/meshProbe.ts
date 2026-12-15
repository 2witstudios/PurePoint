// A mesh computer's health probe (C41) and what the app does next, from the shared table
// (docs/reference/fixtures/mesh-errors, its `probe` block; the Mac's `MeshProbe` in Models/MeshMachines.swift). The backend
// (`src-tauri/src/daemon/mesh.rs`) only names what the probe got; every verdict is decided here,
// over the table's columns (`offline`, `retry`) and texts, never per code.

import {
  type MeshErrorDetail,
  type MeshRetry,
  meshErrorRow,
  presentMeshError,
} from './meshErrors.ts';

/** What one probe on a mesh computer's virtual socket got (`expect.outcome` in the fixture). */
export type MeshProbeOutcome =
  /** The member's own `health`. */
  | { readonly kind: 'answered'; readonly protocolVersion?: number }
  /** An error reply (a health naming another computer is `PEER_IDENTITY`). */
  | { readonly kind: 'refused'; readonly code: string; readonly detail?: MeshErrorDetail | null }
  /** The virtual socket could not be opened; whether this computer's own daemon answers. */
  | { readonly kind: 'local'; readonly localDaemon: 'running' | 'stopped' }
  /** A deadline, a closed connection, a reply that is no health or error. */
  | { readonly kind: 'no_answer' };

/** What the row showed before this probe. */
export type MeshProbePrevious = 'connecting' | 'connected' | 'offline';

/** When to probe next: the table's `retry`, plus the normal interval and a strike's quick retry. */
export type MeshProbeRetry = 'probe' | 'strike' | MeshRetry;

export type MeshProbeVerdict =
  | { readonly verdict: 'connected'; readonly retry: MeshProbeRetry }
  /** The last state stays. */
  | { readonly verdict: 'keep'; readonly retry: MeshProbeRetry }
  /** One inconclusive probe; not reported. */
  | { readonly verdict: 'strike'; readonly retry: MeshProbeRetry }
  | {
      readonly verdict: 'offline';
      /** The table's title; null for the strike texts, which have none. */
      readonly title: string | null;
      readonly message: string;
      readonly retry: MeshProbeRetry;
    };

/** The fixture's `probe.texts`: why a computer is offline after three strikes. */
export const MESH_PROBE_TEXTS = {
  noAnswer: '<name> did not answer through the mesh.',
  localDaemonDown:
    "This computer's PurePoint daemon isn't running, so <name> can't be reached through the mesh.",
  noEndpoint: "This computer's daemon has no mesh endpoint for <name> yet.",
} as const;

/** Strikes in a row that turn a computer offline (the fixture's `strikesBeforeOffline`). */
export const MESH_STRIKES_BEFORE_OFFLINE = 3;

export interface MeshProbeContext {
  /** The computer's roster name. */
  readonly computerName: string;
  readonly memberId: string;
  readonly previous: MeshProbePrevious;
  /** Strikes in a row before this probe. */
  readonly strikes: number;
}

/** The verdict on one probe (the fixture's `probe` rules). */
export function meshProbeVerdict(
  outcome: MeshProbeOutcome,
  context: MeshProbeContext,
): MeshProbeVerdict {
  if (outcome.kind === 'answered') return { verdict: 'connected', retry: 'probe' };
  if (outcome.kind === 'refused') {
    const row = meshErrorRow(outcome.code);
    const shown = presentMeshError(
      outcome.code,
      context.computerName,
      outcome.detail ?? { member_id: context.memberId },
    );
    if (row !== undefined && shown !== null) {
      if (row.offline || context.previous !== 'connected') {
        return { verdict: 'offline', title: shown.title, message: shown.message, retry: row.retry };
      }
      return { verdict: 'keep', retry: row.retry };
    }
  }
  if (context.strikes + 1 < MESH_STRIKES_BEFORE_OFFLINE) {
    return { verdict: 'strike', retry: 'strike' };
  }
  const text =
    outcome.kind === 'local'
      ? outcome.localDaemon === 'stopped'
        ? MESH_PROBE_TEXTS.localDaemonDown
        : MESH_PROBE_TEXTS.noEndpoint
      : MESH_PROBE_TEXTS.noAnswer;
  return {
    verdict: 'offline',
    title: null,
    message: text.replaceAll('<name>', context.computerName),
    retry: 'reconnect',
  };
}
