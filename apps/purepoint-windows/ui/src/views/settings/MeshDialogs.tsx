// Settings › Machines & devices' dialogs for a member: Rename… (MESH-NAME), the recovery key (removing
// an admin, MESH-ISSUE.23, or becoming one), and a phone's or tablet's access: Customize… for the
// exact operations and Change… for the machines it may use. A machine has neither (V5.1).
import { useState } from 'react';
import { MESH_ADMIN_TEXTS, meshAdminText } from '../../model/meshGrants.ts';
import { meshNameProblem } from '../../model/meshName.ts';
import {
  type DeviceAccess,
  EVERY_MACHINE,
  PAGE_WORDS,
  customizeGroups,
} from '../../model/machinesPage.ts';
import { Dialog, DialogButtons } from './settingsParts.tsx';

/** A machine a device may be let use. */
export interface MachineTarget {
  readonly id: string;
  readonly name: string;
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
  roster: readonly MachineTarget[];
  /** Sends the rename: the daemon's refusal as a line, or null once it is signed. */
  onRename: (name: string) => Promise<string | null>;
  onCancel: () => void;
}) {
  const [draft, setDraft] = useState(name);
  const [sending, setSending] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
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
    <Dialog
      title={meshAdminText(MESH_ADMIN_TEXTS.renameTitle, name)}
      testId="machines-rename"
      onCancel={onCancel}
    >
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
        <p className="settings-error" role="alert" data-testid="machines-rename-problem">
          {problem}
        </p>
      ) : (
        refusal !== null && (
          <p className="settings-error" role="alert" data-testid="machines-rename-refusal">
            {refusal}
          </p>
        )
      )}
      <DialogButtons
        confirm={MESH_ADMIN_TEXTS.renameConfirm}
        disabled={sending || problem !== null || trimmed === name}
        onConfirm={submit}
        onCancel={onCancel}
      />
    </Dialog>
  );
}

/**
 * The mesh's recovery key, typed in once: to remove an admin, or to make this PC one. It stays open
 * until the daemon answers; a refusal shows under the field, for another key.
 */
export function RecoveryKeyDialog({
  title,
  message,
  confirm,
  onSubmit,
  onCancel,
}: {
  title: string;
  message: string;
  confirm: string;
  /** Sends the key: the daemon's refusal as a line, or null once it is done and this can close. */
  onSubmit: (recoveryKey: string) => Promise<string | null>;
  onCancel: () => void;
}) {
  const [key, setKey] = useState('');
  const [sending, setSending] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const trimmed = key.trim();
  const submit = () => {
    if (sending || trimmed === '') return;
    setSending(true);
    setRefusal(null);
    void onSubmit(trimmed).then((refused) => {
      setSending(false);
      setRefusal(refused);
    });
  };
  return (
    <Dialog title={title} testId="machines-recovery-field" onCancel={sending ? null : onCancel}>
      <p className="sidebar-confirm-message">{message}</p>
      <input
        className="settings-text-field"
        type="password"
        autoComplete="off"
        spellCheck={false}
        autoFocus
        aria-label={MESH_ADMIN_TEXTS.recoveryField}
        placeholder={MESH_ADMIN_TEXTS.recoveryField}
        value={key}
        // Not disabled: it would lose the focus, and Escape would close Settings.
        readOnly={sending}
        onChange={(event) => {
          setKey(event.target.value);
          setRefusal(null);
        }}
        onKeyDown={(event) => {
          if (event.key === 'Enter') submit();
        }}
      />
      {refusal !== null && (
        <p className="settings-error" role="alert">
          {refusal}
        </p>
      )}
      <DialogButtons
        confirm={sending ? PAGE_WORDS.recoveryWorking : confirm}
        disabled={sending || trimmed === ''}
        onConfirm={submit}
        onCancel={sending ? null : onCancel}
      />
    </Dialog>
  );
}

/** Customize…: exactly which operations a device may use. The only place their names appear. */
export function CustomizeDialog({
  name,
  access,
  onSave,
  onCancel,
}: {
  name: string;
  access: DeviceAccess;
  onSave: (ops: readonly string[]) => void;
  onCancel: () => void;
}) {
  const [chosen, setChosen] = useState<ReadonlySet<string>>(access.ops);
  return (
    <Dialog title={`What ${name} can do`} testId="machines-customize" onCancel={onCancel}>
      {!access.uniform && (
        <p className="sidebar-confirm-message">
          Its access now differs between machines, or is limited to some projects or a time. Saving
          replaces that with what you choose here.
        </p>
      )}
      <div className="machines-ops">
        {customizeGroups(access.ops).map((group) => (
          <fieldset key={group.name}>
            <legend>{group.name}</legend>
            {group.ops.map((op) => (
              <label key={op}>
                <input
                  type="checkbox"
                  checked={chosen.has(op)}
                  onChange={(event) => {
                    const next = new Set(chosen);
                    if (event.target.checked) next.add(op);
                    else next.delete(op);
                    setChosen(next);
                  }}
                />
                <span className="settings-mono">{op}</span>
              </label>
            ))}
          </fieldset>
        ))}
      </div>
      <DialogButtons
        confirm="Save"
        onConfirm={() => {
          onSave([...chosen]);
        }}
        onCancel={onCancel}
      />
    </Dialog>
  );
}

/** Which machines a device may use: every one, or only those ticked. */
export function MachineTargetsDialog({
  name,
  current,
  machines,
  onSave,
  onCancel,
}: {
  name: string;
  /** `EVERY_MACHINE`, or member IDs. */
  current: readonly string[];
  machines: readonly MachineTarget[];
  onSave: (targets: readonly string[]) => void;
  onCancel: () => void;
}) {
  const [every, setEvery] = useState(current.includes(EVERY_MACHINE));
  const [chosen, setChosen] = useState<ReadonlySet<string>>(
    () => new Set(machines.map(({ id }) => id).filter((id) => every || current.includes(id))),
  );
  return (
    <Dialog title={`Which machines ${name} can use`} testId="machines-targets" onCancel={onCancel}>
      <div className="machines-choices" role="radiogroup" aria-label="Machines">
        <label>
          <input
            type="radio"
            name="machines-targets"
            checked={every}
            onChange={() => {
              setEvery(true);
            }}
          />
          <span>
            Every machine
            <small>Machines you add later too.</small>
          </span>
        </label>
        <label>
          <input
            type="radio"
            name="machines-targets"
            checked={!every}
            onChange={() => {
              setEvery(false);
            }}
          />
          <span>Only these</span>
        </label>
      </div>
      <div className="machines-choices machines-choices-nested">
        {machines.map((machine) => (
          <label key={machine.id}>
            <input
              type="checkbox"
              disabled={every}
              checked={every || chosen.has(machine.id)}
              onChange={(event) => {
                const next = new Set(chosen);
                if (event.target.checked) next.add(machine.id);
                else next.delete(machine.id);
                setChosen(next);
              }}
            />
            <span>{machine.name}</span>
          </label>
        ))}
      </div>
      <DialogButtons
        confirm="Save"
        disabled={!every && chosen.size === 0}
        onConfirm={() => {
          onSave(every ? [EVERY_MACHINE] : [...chosen]);
        }}
        onCancel={onCancel}
      />
    </Dialog>
  );
}
