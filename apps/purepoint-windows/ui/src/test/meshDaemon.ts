// This PC's mesh over a fake daemon, for tests: its roster (`mesh_status`), what the app asks of it,
// and the frames it sends.
import { act } from '@testing-library/react';
import { vi } from 'vitest';
import type { MeshStreamMessage } from '../model/meshDeviceCatalog.ts';
import type { MeshPolicyGrant } from '../model/meshGrants.ts';
import type { LetIn, MeshAdmin, Response } from '../protocol';
import { type MeshAdminRequest, type MeshBackend, MeshFollower } from '../services/meshStream.ts';
import type { SubscriptionStateEvent } from '../services/subscriptions.ts';

/** A follower over a fake daemon: `roster` answers `mesh_status`; `send` delivers a frame. */
export function meshFollower(
  roster: Response = { type: 'mesh_result', mesh: null },
  reply: (request: MeshAdminRequest) => Promise<Response> = () =>
    Promise.resolve({ type: 'ok' } as Response),
) {
  const request = vi.fn(reply);
  const status = vi.fn(() => Promise.resolve(roster));
  // A machine's page reads its last update by itself, so that isn't among what the person sent.
  const updateStatus = vi.fn((member: string): Promise<Response> =>
    Promise.resolve({ type: 'update_status', member, update: null }),
  );
  let handler: ((message: MeshStreamMessage) => void) | null = null;
  let stateHandler: ((state: SubscriptionStateEvent['state']) => void) | null = null;
  const backend: MeshBackend = {
    status,
    request: (sent) =>
      sent.type === 'mesh_update_status' ? updateStatus(sent.member) : request(sent),
    start: () => Promise.resolve(true),
    stop: () => Promise.resolve(true),
    onMessage: (listener) => {
      handler = listener;
      return () => {
        handler = null;
      };
    },
    onStreamState: (listener) => {
      stateHandler = listener;
      return () => {
        stateHandler = null;
      };
    },
  };
  return {
    follower: new MeshFollower(backend),
    request,
    status,
    updateStatus,
    send: (message: MeshStreamMessage) => {
      act(() => {
        handler?.(message);
      });
    },
    streamState: (state: SubscriptionStateEvent['state']) => {
      act(() => {
        stateHandler?.(state);
      });
    },
  };
}

export interface RosterOptions {
  readonly admin?: boolean;
  readonly grants?: readonly MeshPolicyGrant[];
  readonly status?: object;
  readonly members?: readonly object[];
  /** The other admins, as `mesh_status` lists them. */
  readonly admins?: readonly MeshAdmin[];
  /** Who added this PC; without it, an admin here is a founding one. */
  readonly addedBy?: string;
  /** What the daemon says of the policy; without it, whether anyone here was added. */
  readonly addedAdmins?: boolean;
  /** Whom agents here let in. */
  readonly letIn?: LetIn[];
  /** Who may answer for the person here; without it, everybody. */
  readonly known?: readonly string[];
  /** Who wanted to and isn't confirmed. */
  readonly tried?: readonly string[];
  /** Whether the person is still to be asked which are theirs. */
  readonly askWhose?: boolean;
  /** Whether this PC can approve joins. */
  readonly rootKey?: boolean;
}

export const MEMBERS = [
  { id: 'm-studio', kind: 'computer', name: 'studio', cert_serial: '2', admin: false },
  { id: 'm-attic', kind: 'computer', name: 'attic', cert_serial: '3', admin: false },
  { id: 'd-phone', kind: 'device', name: 'phone', cert_serial: '4', admin: false },
];

/** A `mesh_status` reply: this PC is `laptop`. */
export function rosterReply({
  admin = true,
  grants = [],
  status = {},
  members = MEMBERS,
  admins = [],
  addedBy,
  addedAdmins = addedBy !== undefined || admins.some(({ added_by }) => added_by !== undefined),
  letIn = [],
  known = (members as { id: string }[]).map(({ id }) => id),
  tried = [],
  askWhose = false,
  rootKey = admin,
}: RosterOptions = {}): Response {
  return {
    type: 'mesh_result',
    mesh: {
      mesh_id: 'x',
      name: 'Home',
      member_id: 'm-this',
      admin,
      policy_version: 4,
      cert_expires_at: 1,
      root_fingerprint: 'aa',
      founding: admin && addedBy === undefined,
      root_key: rootKey,
      added_admins: addedAdmins,
    },
    let_in: letIn,
    known,
    tried,
    ask_whose: askWhose,
    admins: [
      ...(admin
        ? [
            {
              member_id: 'm-this',
              founding: addedBy === undefined,
              ...(addedBy === undefined ? {} : { added_by: addedBy }),
            },
          ]
        : []),
      ...admins,
    ],
    policy: {
      mesh_id: 'x',
      name: 'Home',
      version: 4,
      issued_at: 1,
      admin_epoch: 1,
      hub: null,
      members: [
        { id: 'm-this', kind: 'computer', name: 'laptop', cert_serial: '1', admin },
        ...members,
      ],
      revoked: [],
      grants,
    },
    ...status,
  } as unknown as Response;
}
