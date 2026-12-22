// Settings › Devices admin actions on a mesh member (C42, C44; Rev 2.8.4 ruling 16). On an admin
// computer: Grant… a preset (View, Control, Manage) on every computer or one, the member's grants
// each with Revoke…, and Remove from Mesh… (an admin member takes the paper key, MESH-ISSUE.23).
// On a computer, Restart Daemon…, Update… or Wake (C51) for any computer whose grants on it allow
// them (MESH-ADMIN). Every change goes to this computer's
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
import { meshNameProblem } from '../../model/meshName.ts';

/** A computer a grant may name as its target. */
export interface MeshGrantTarget {
  readonly id: string;
  readonly name: string;
}

/**
 * A computer's own admin actions (C51): Restart Daemon… and Update… while it is online, Wake while
 * it is offline; each absent when this computer's grants on it don't allow it. Phones and tablets
 * have none.
 */
export interface MeshComputerAdmin {
  readonly offline: boolean;
  readonly onRestart?: (() => void) | undefined;
  readonly onUpdate?: (() => void) | undefined;
  readonly onWake?: (() => void) | undefined;
}

/** The admin actions under one member's row. */
export function MeshMemberAdmin({
  name,
  grants,
  computer,
  onGrant,
  onRevoke,
  onRemove,
  onRename,
}: {
  name: string;
  grants: readonly MeshMemberGrant[];
  computer?: MeshComputerAdmin | undefined;
  /** Grant… and Remove from Mesh…, on an admin only. */
  onGrant?: (() => void) | undefined;
  onRevoke: (grant: MeshMemberGrant) => void;
  onRemove?: (() => void) | undefined;
  /** Rename… (MESH-NAME), on an admin only, for a computer. */
  onRename?: (() => void) | undefined;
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
        {computer?.offline === true && computer.onWake !== undefined && (
          <button type="button" className="settings-button" onClick={computer.onWake}>
            {MESH_ADMIN_TEXTS.wake}
          </button>
        )}
        {computer?.offline === false && computer.onRestart !== undefined && (
          <button type="button" className="settings-button" onClick={computer.onRestart}>
            {MESH_ADMIN_TEXTS.restart}
          </button>
        )}
        {computer?.offline === false && computer.onUpdate !== undefined && (
          <button type="button" className="settings-button" onClick={computer.onUpdate}>
            {MESH_ADMIN_TEXTS.update}
          </button>
        )}
        {onRename !== undefined && (
          <button type="button" className="settings-button" onClick={onRename}>
            {MESH_ADMIN_TEXTS.rename}
          </button>
        )}
        {onGrant !== undefined && (
          <button type="button" className="settings-button" onClick={onGrant}>
            {MESH_ADMIN_TEXTS.grant}
          </button>
        )}
        {onRemove !== undefined && (
          <button
            type="button"
            className="settings-button settings-button-destructive"
            onClick={onRemove}
          >
            {MESH_ADMIN_TEXTS.remove}
          </button>
        )}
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

/**
 * Rename… (MESH-NAME): a new name for member `member`, checked as you type as the daemon will
 * check it (`meshNameProblem`); Rename is off until it passes or while it is the same name. The
 * daemon's refusal shows under the field, and the dialog stays open with the name typed.
 */
export function MeshRenameDialog({
  name,
  member,
  roster,
  onRename,
  onCancel,
}: {
  name: string;
  member: string;
  roster: readonly { readonly id: string; readonly name: string }[];
  /** Sends the rename: the daemon's refusal as a line, or null once it is signed. */
  onRename: (name: string) => Promise<string | null>;
  onCancel: () => void;
}) {
  const [draft, setDraft] = useState(name);
  const [sending, setSending] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const title = meshAdminText(MESH_ADMIN_TEXTS.renameTitle, name);
  const trimmed = draft.trim();
  const problem = meshNameProblem(draft, member, roster);
  const submit = () => {
    if (sending || problem !== null || trimmed === name) return;
    setSending(true);
    setRefusal(null);
    void onRename(trimmed).then((refused) => {
      setSending(false);
      setRefusal(refused);
    });
  };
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
        data-testid="devices-mesh-rename"
        onKeyDown={(event) => {
          if (event.key === 'Escape') {
            event.stopPropagation();
            onCancel();
          }
        }}
      >
        <h2 className="sidebar-confirm-title">{title}</h2>
        <p className="sidebar-confirm-message">{MESH_ADMIN_TEXTS.renameMessage}</p>
        <input
          className="settings-text-field"
          autoComplete="off"
          spellCheck={false}
          autoFocus
          aria-label={MESH_ADMIN_TEXTS.renameField}
          placeholder={MESH_ADMIN_TEXTS.renameField}
          value={draft}
          onChange={(event) => {
            setDraft(event.target.value);
            setRefusal(null);
          }}
          onKeyDown={(event) => {
            if (event.key === 'Enter') submit();
          }}
        />
        {problem !== null && trimmed !== '' ? (
          <p className="settings-error" role="alert" data-testid="devices-mesh-rename-problem">
            {problem}
          </p>
        ) : (
          refusal !== null && (
            <p className="settings-error" role="alert" data-testid="devices-mesh-rename-refusal">
              {refusal}
            </p>
          )
        )}
        <div className="sidebar-confirm-buttons">
          <button type="button" onClick={onCancel}>
            Cancel
          </button>
          <button
            type="button"
            data-default="true"
            disabled={sending || problem !== null || trimmed === name}
            onClick={submit}
          >
            {MESH_ADMIN_TEXTS.renameConfirm}
          </button>
        </div>
      </div>
    </div>
  );
}

/** Remove from Mesh… on an admin member: the mesh's paper key, asked for once (MESH-ISSUE.23). */
export function MeshRecoveryKeyDialog({
  name,
  onRemove,
  onCancel,
}: {
  name: string;
  onRemove: (recoveryKey: string) => void;
  onCancel: () => void;
}) {
  const [key, setKey] = useState('');
  const title = meshAdminText(MESH_ADMIN_TEXTS.recoveryTitle, name);
  const trimmed = key.trim();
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
        data-testid="devices-mesh-recovery-key"
        onKeyDown={(event) => {
          if (event.key === 'Escape') {
            event.stopPropagation();
            onCancel();
          }
        }}
      >
        <h2 className="sidebar-confirm-title">{title}</h2>
        <p className="sidebar-confirm-message">
          {meshAdminText(MESH_ADMIN_TEXTS.recoveryMessage, name)}
        </p>
        <input
          className="settings-text-field"
          type="password"
          autoComplete="off"
          spellCheck={false}
          aria-label={MESH_ADMIN_TEXTS.recoveryField}
          placeholder={MESH_ADMIN_TEXTS.recoveryField}
          value={key}
          onChange={(event) => {
            setKey(event.target.value);
          }}
        />
        <div className="sidebar-confirm-buttons">
          <button type="button" onClick={onCancel}>
            Cancel
          </button>
          <button
            type="button"
            data-default="true"
            disabled={trimmed === ''}
            onClick={() => {
              onRemove(trimmed);
            }}
          >
            {MESH_ADMIN_TEXTS.recoveryConfirm}
          </button>
        </div>
      </div>
    </div>
  );
}
