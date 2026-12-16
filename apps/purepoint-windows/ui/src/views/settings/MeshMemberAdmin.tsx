// Settings › Devices admin actions on a mesh member (C42, C44; Rev 2.8.4 ruling 16), shown only on
// an admin computer: Grant… a preset (View, Control, Manage) on every computer or one, the
// member's grants each with Revoke…, Remove from Mesh…, and on a computer Restart Daemon…,
// Update… or Wake (C51). Every change goes to this computer's
// daemon (`MeshFollower.adminRequests`), which signs a new policy; the roster is read again after.
// The words are the shared fixture's (`docs/reference/fixtures/mesh-grants`, `MESH_ADMIN_TEXTS`).
import { useState } from 'react';
import {
  MESH_ADMIN_TEXTS,
  MESH_PRESETS,
  type MeshMemberGrant,
  type MeshPreset,
  meshAdminText,
} from '../../model/meshGrants.ts';

/** A computer a grant may name as its target. */
export interface MeshGrantTarget {
  readonly id: string;
  readonly name: string;
}

/**
 * A computer's own admin actions (C51): Restart Daemon… and Update… while it is online, Wake while
 * it is offline. Phones and tablets have none.
 */
export interface MeshComputerAdmin {
  readonly offline: boolean;
  readonly onRestart: () => void;
  readonly onUpdate: () => void;
  readonly onWake: () => void;
}

/** The admin actions under one member's row. */
export function MeshMemberAdmin({
  name,
  grants,
  computer,
  onGrant,
  onRevoke,
  onRemove,
}: {
  name: string;
  grants: readonly MeshMemberGrant[];
  computer?: MeshComputerAdmin | undefined;
  onGrant: () => void;
  onRevoke: (grant: MeshMemberGrant) => void;
  onRemove: () => void;
}) {
  return (
    <div className="devices-mesh-admin">
      {grants.length > 0 && (
        <ul className="devices-mesh-grants" aria-label={`Grants of ${name}`}>
          {grants.map((grant, index) => (
            <li key={index} className="settings-row devices-mesh-grant">
              <span className="devices-detail">{grantLine(grant)}</span>
              <span className="settings-spacer" />
              <button
                type="button"
                className="settings-button"
                aria-label={`${MESH_ADMIN_TEXTS.revokeGrant} ${grant.label} on ${grant.to}`}
                onClick={() => {
                  onRevoke(grant);
                }}
              >
                {MESH_ADMIN_TEXTS.revokeGrant}
              </button>
            </li>
          ))}
        </ul>
      )}
      <div className="settings-row">
        <span className="settings-spacer" />
        {computer !== undefined && computer.offline && (
          <button type="button" className="settings-button" onClick={computer.onWake}>
            {MESH_ADMIN_TEXTS.wake}
          </button>
        )}
        {computer !== undefined && !computer.offline && (
          <>
            <button type="button" className="settings-button" onClick={computer.onRestart}>
              {MESH_ADMIN_TEXTS.restart}
            </button>
            <button type="button" className="settings-button" onClick={computer.onUpdate}>
              {MESH_ADMIN_TEXTS.update}
            </button>
          </>
        )}
        <button type="button" className="settings-button" onClick={onGrant}>
          {MESH_ADMIN_TEXTS.grant}
        </button>
        <button
          type="button"
          className="settings-button settings-button-destructive"
          onClick={onRemove}
        >
          {MESH_ADMIN_TEXTS.remove}
        </button>
      </div>
    </div>
  );
}

/** "Control on Every computer · in p-… · until <date>". */
export function grantLine(grant: MeshMemberGrant): string {
  const parts = [`${grant.label} on ${grant.to}`];
  if (grant.projects !== null) parts.push(`in ${grant.projects.join(', ')}`);
  if (grant.expiresAt !== null)
    parts.push(`until ${new Date(grant.expiresAt * 1000).toLocaleDateString()}`);
  return parts.join(' · ');
}

/** Grant… : a preset, on every computer or one (never the member itself). */
export function MeshGrantSheet({
  name,
  targets,
  onGrant,
  onCancel,
}: {
  name: string;
  targets: readonly MeshGrantTarget[];
  onGrant: (preset: MeshPreset, target: string) => void;
  onCancel: () => void;
}) {
  const [preset, setPreset] = useState<MeshPreset>('view');
  const [target, setTarget] = useState('*computers');
  const title = meshAdminText(MESH_ADMIN_TEXTS.grantTitle, name);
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
        data-testid="devices-mesh-grant-sheet"
        onKeyDown={(event) => {
          if (event.key === 'Escape') {
            event.stopPropagation();
            onCancel();
          }
        }}
      >
        <h2 className="sidebar-confirm-title">{title}</h2>
        <div role="radiogroup" aria-label="Preset">
          {(Object.keys(MESH_PRESETS) as MeshPreset[]).map((candidate) => (
            <label key={candidate} className="settings-row">
              <input
                type="radio"
                name="mesh-grant-preset"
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
        <div className="sidebar-confirm-buttons">
          <button type="button" onClick={onCancel}>
            Cancel
          </button>
          <button
            type="button"
            data-default="true"
            onClick={() => {
              onGrant(preset, target);
            }}
          >
            {MESH_ADMIN_TEXTS.draftConfirm}
          </button>
        </div>
      </div>
    </div>
  );
}
