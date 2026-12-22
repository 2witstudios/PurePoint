// Settings › Devices, C46 device join (Rev 2.8.5 rulings 17, 23 and 28): "Add a phone or tablet…"
// shows a single-use invite as a QR (`mesh_invite`, valid 5 minutes) on any computer in the
// mesh; "Waiting to join" lists the joins an admin can approve (`mesh_pending`), each with
// the 8 characters the phone shows and when its invite was used. Approve… asks the admin to compare
// those characters with the phone, with a preset on every computer or one; a machine is a full
// member, so its sheet has no preset (V5.1). Refuse… asks first.
// The words are the shared fixture's (`docs/reference/fixtures/mesh-device-join`).
import { useCallback, useEffect, useRef, useState } from 'react';
import {
  MESH_DEVICE_JOIN_TEXTS as TEXTS,
  type MeshDeviceInvite,
  type PendingRow,
  deviceJoinText,
  isMachineJoin,
  localTime,
} from '../../model/meshDeviceJoin.ts';
import { MESH_ADMIN_TEXTS, MESH_PRESETS, type MeshPreset } from '../../model/meshGrants.ts';
import type { DaemonRefusal } from '../../model/meshMachines.ts';
import { ModalSheet } from '../shell/ModalSheet.tsx';
import { InviteQrCode } from './InviteQrCode.tsx';
import type { MeshGrantTarget } from './MeshMemberAdmin.tsx';

/** Unix seconds now. */
const wallClock = () => Date.now() / 1000;

/** The invite sheet: a QR until it expires, then New code. */
export function MeshInviteSheet({
  invite,
  onDone,
  now = wallClock,
  tickMs = 1000,
}: {
  /** Ask this computer's daemon for a new invite. */
  invite: () => Promise<MeshDeviceInvite | DaemonRefusal>;
  onDone: () => void;
  /** Unix seconds. */
  now?: () => number;
  tickMs?: number;
}) {
  const [shown, setShown] = useState<MeshDeviceInvite | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [nowSeconds, setNowSeconds] = useState(now);

  // Each new invite replaces the daemon's last one, so only the answer to the latest request is
  // shown: an older one landing after it is a code the daemon no longer accepts. One that lands
  // after the sheet closed is dropped too.
  const open = useRef(true);
  const latest = useRef(0);
  const fetchInvite = useCallback(() => {
    latest.current += 1;
    const request = latest.current;
    return invite().then((answer) => {
      if (!open.current || request !== latest.current) return;
      if ('payload' in answer) {
        setShown(answer);
        setFailure(null);
      } else {
        setShown(null);
        setFailure(answer.message);
      }
      setNowSeconds(now());
    });
  }, [invite, now]);

  useEffect(() => {
    open.current = true;
    void fetchInvite();
    return () => {
      open.current = false;
    };
  }, [fetchInvite]);

  useEffect(() => {
    const timer = setInterval(() => {
      setNowSeconds(now());
    }, tickMs);
    return () => {
      clearInterval(timer);
    };
  }, [now, tickMs]);

  const expired = shown !== null && nowSeconds >= shown.expiresAt;
  return (
    <ModalSheet title={TEXTS.inviteTitle} onDone={onDone} width={420} testId="devices-mesh-invite">
      <div className="devices-add">
        <p className="settings-caption">{TEXTS.inviteHelp}</p>
        {failure !== null && (
          <p className="settings-error" role="alert">
            {failure}
          </p>
        )}
        {shown !== null && !expired && (
          <>
            <InviteQrCode payload={shown.payload} />
            <p className="settings-caption" data-testid="devices-mesh-invite-expires">
              {deviceJoinText(TEXTS.inviteExpires, { time: localTime(shown.expiresAt) })}
            </p>
          </>
        )}
        {expired && (
          <p className="settings-caption" data-testid="devices-mesh-invite-expired">
            {TEXTS.inviteExpired}
          </p>
        )}
        <div className="settings-row">
          <span className="settings-spacer" />
          {/* The sheet's header carries Done (TEXTS.inviteDone). */}
          <button
            type="button"
            className="settings-button"
            onClick={() => {
              void fetchInvite();
            }}
          >
            {TEXTS.inviteNew}
          </button>
        </div>
      </div>
    </ModalSheet>
  );
}

/** "Waiting to join": each row with its fingerprint and when its invite was used. */
export function MeshPendingJoins({
  rows,
  admin,
  onApprove,
  onRefuse,
}: {
  rows: readonly PendingRow[];
  /** Whether this computer is an admin: only then Approve… and Refuse…. */
  admin: boolean;
  onApprove: (row: PendingRow) => void;
  onRefuse: (row: PendingRow) => void;
}) {
  return (
    <div data-testid="devices-mesh-pending">
      {rows.map((row) => (
        <div
          key={row.memberId}
          className="devices-row"
          data-testid={`devices-mesh-pending-${row.memberId}`}
        >
          <div className="settings-row devices-row-top">
            <div className="devices-label-text">
              <div className="devices-name-row">
                <span className="devices-name">{row.name}</span>
                <span className="devices-detail devices-fingerprint">{row.fingerprint}</span>
              </div>
              <span className="devices-detail">
                {[
                  deviceJoinText(TEXTS.usedAt, { time: localTime(row.at) }),
                  row.via === null ? null : deviceJoinText(TEXTS.via, { computer: row.via }),
                ]
                  .filter((part) => part !== null)
                  .join(' · ')}
              </span>
            </div>
            <span className="settings-spacer" />
            {admin && (
              <>
                <button
                  type="button"
                  className="settings-button"
                  aria-label={`${TEXTS.approve} ${row.name}`}
                  onClick={() => {
                    onApprove(row);
                  }}
                >
                  {TEXTS.approve}
                </button>
                <button
                  type="button"
                  className="settings-button settings-button-destructive"
                  aria-label={`${TEXTS.refuse} ${row.name}`}
                  onClick={() => {
                    onRefuse(row);
                  }}
                >
                  {TEXTS.refuse}
                </button>
              </>
            )}
          </div>
        </div>
      ))}
      {!admin && rows.length > 0 && (
        <p className="settings-caption" data-testid="devices-mesh-pending-not-admin">
          {TEXTS.pendingNotAdmin}
        </p>
      )}
    </div>
  );
}

/** Approve… : compare the fingerprint, then, for a phone or tablet, a preset on every computer or one. */
export function MeshApproveSheet({
  row,
  targets,
  onApprove,
  onCancel,
}: {
  row: PendingRow;
  targets: readonly MeshGrantTarget[];
  onApprove: (preset: MeshPreset, target: string) => void;
  onCancel: () => void;
}) {
  const [preset, setPreset] = useState<MeshPreset>('manage');
  const [target, setTarget] = useState('*computers');
  const title = deviceJoinText(TEXTS.approveTitle, { name: row.name });
  const machine = isMachineJoin(row.memberId);
  return (
    <div
      className="sidebar-confirm-backdrop"
      onPointerDown={(event) => {
        if (event.target === event.currentTarget) onCancel();
      }}
    >
      <div
        className="sidebar-confirm"
        role="dialog"
        aria-modal="true"
        aria-label={title}
        data-testid="devices-mesh-approve-sheet"
        onKeyDown={(event) => {
          if (event.key === 'Escape') {
            event.stopPropagation();
            onCancel();
          }
        }}
      >
        <h2 className="sidebar-confirm-title">{title}</h2>
        <p className="sidebar-confirm-message">
          {deviceJoinText(machine ? TEXTS.approveCompareMachine : TEXTS.approveCompare, {
            fingerprint: row.fingerprint,
            time: localTime(row.at),
          })}
        </p>
        {machine ? (
          <>
            <p className="sidebar-confirm-message">{TEXTS.approveMachineAccess}</p>
            {row.returningAdmin && (
              <p className="sidebar-confirm-message">{TEXTS.approveReturningAdmin}</p>
            )}
          </>
        ) : (
          <>
            <div role="radiogroup" aria-label="Preset">
              {(Object.keys(MESH_PRESETS) as MeshPreset[]).map((candidate) => (
                <label key={candidate} className="settings-row">
                  <input
                    type="radio"
                    name="mesh-approve-preset"
                    value={candidate}
                    checked={preset === candidate}
                    onChange={() => {
                      setPreset(candidate);
                    }}
                  />
                  <span>{MESH_ADMIN_TEXTS.presets[candidate]}</span>
                </label>
              ))}
            </div>
            <label className="settings-row">
              <span>{MESH_ADMIN_TEXTS.grantTarget}</span>
              <span className="settings-spacer" />
              <select
                className="settings-select"
                aria-label={MESH_ADMIN_TEXTS.grantTarget}
                value={target}
                onChange={(event) => {
                  setTarget(event.target.value);
                }}
              >
                <option value="*computers">{MESH_ADMIN_TEXTS.everyComputer}</option>
                {targets.map((computer) => (
                  <option key={computer.id} value={computer.id}>
                    {computer.name}
                  </option>
                ))}
              </select>
            </label>
          </>
        )}
        <div className="sidebar-confirm-buttons">
          <button type="button" onClick={onCancel}>
            Cancel
          </button>
          <button
            type="button"
            data-default="true"
            onClick={() => {
              onApprove(preset, target);
            }}
          >
            {TEXTS.approveConfirm}
          </button>
        </div>
      </div>
    </div>
  );
}
