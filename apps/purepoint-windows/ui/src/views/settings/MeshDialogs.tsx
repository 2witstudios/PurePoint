// Settings › Machines & devices' dialogs for a member: Rename… (MESH-NAME), the recovery key (removing
// an admin, MESH-ISSUE.23, or becoming one), and a phone's or tablet's access: Customize… for the
// exact operations and Change… for the machines it may use. A machine has neither (V5.1).
import { type Ref, useId, useLayoutEffect, useRef, useState } from 'react';
import { MESH_ADMIN_TEXTS, meshAdminText } from '../../model/meshGrants.ts';
import { meshNameProblem } from '../../model/meshName.ts';
import {
  type AdminChoice,
  type KeepAndDrop,
  type RecoveryRefusal,
  choiceText,
  droppedUnasked,
  keepAndDrop,
} from '../../model/meshAdmins.ts';
import {
  type DeviceAccess,
  EVERY_MACHINE,
  PAGE_WORDS,
  customizeGroups,
  pageWords,
} from '../../model/machinesPage.ts';
import { Dialog, DialogButtons, useSettled } from './settingsParts.tsx';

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
 * until the daemon answers; a refusal shows under the field, for another key. It lists every
 * machine that stays an admin, and the person can untick any but this PC. When the admins changed
 * meanwhile, the key wasn't used: it lists them again, with the key still typed in.
 */
export function RecoveryKeyDialog({
  title,
  message,
  confirm,
  admins: listed,
  onSubmit,
  onCancel,
}: {
  title: string;
  message: string;
  confirm: string;
  /** The other admins, as this opens: what the person saw is what is sent. */
  admins: readonly AdminChoice[];
  /** Sends the key: why it was refused, or null once it is done and this can close. */
  onSubmit: (recoveryKey: string, others: KeepAndDrop) => Promise<RecoveryRefusal | null>;
  onCancel: () => void;
}) {
  const [key, setKey] = useState('');
  const [admins, setAdmins] = useState(listed);
  const [dropped, setDropped] = useState<ReadonlySet<string>>(
    () => new Set(droppedUnasked(listed)),
  );
  const [added, setAdded] = useState<ReadonlySet<string>>(new Set());
  // Each list the daemon asked about again: the person reads it, then presses anew.
  const [asked, setAsked] = useState(0);
  const settled = useSettled(asked === 0 ? '' : String(asked));
  const list = useRef<HTMLFieldSetElement>(null);
  useLayoutEffect(() => {
    if (asked > 0) list.current?.focus();
  }, [asked]);
  const [sending, setSending] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const trimmed = key.trim();
  // The key can't remove the machine it is typed on, so this one has to be kept to go on.
  const ready =
    settled &&
    trimmed !== '' &&
    !admins.some(({ id, thisMachine }) => thisMachine && dropped.has(id));
  const submit = () => {
    if (sending || !ready) return;
    setSending(true);
    setRefusal(null);
    void onSubmit(trimmed, keepAndDrop(admins, dropped)).then((refused) => {
      setSending(false);
      setRefusal(refused?.line ?? null);
      const now = refused?.admins;
      if (now === undefined) return;
      const before = new Set(admins.map(({ id }) => id));
      setAdded(new Set(now.map(({ id }) => id).filter((id) => !before.has(id))));
      setDropped(new Set([...dropped, ...droppedUnasked(now, admins)]));
      setAdmins(now);
      setAsked(asked + 1);
    });
  };
  return (
    <Dialog
      title={title}
      description={message}
      testId="machines-recovery-field"
      onCancel={sending ? null : onCancel}
    >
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
          if (event.key === 'Enter' && !event.repeat) submit();
        }}
      />
      {admins.length > 0 && (
        <StayingAdmins
          list={list}
          admins={admins}
          dropped={dropped}
          added={added}
          busy={sending}
          onChange={setDropped}
        />
      )}
      {refusal !== null && (
        <p className="settings-error" role="alert">
          {refusal}
        </p>
      )}
      <DialogButtons
        confirm={sending ? PAGE_WORDS.recoveryWorking : confirm}
        busy={sending}
        disabled={!ready}
        onConfirm={submit}
        onCancel={sending ? null : onCancel}
      />
    </Dialog>
  );
}

/**
 * Every machine that is still an admin once the key is used, this PC first: it always is, and is only
 * asked about when the other side of a conflict removed it.
 */
function StayingAdmins({
  list,
  admins,
  dropped,
  added,
  busy,
  onChange,
}: {
  /** Takes the focus when the list changed. */
  list: Ref<HTMLFieldSetElement>;
  admins: readonly AdminChoice[];
  dropped: ReadonlySet<string>;
  /** Not in the list the person saw before. */
  added: ReadonlySet<string>;
  busy: boolean;
  onChange: (dropped: ReadonlySet<string>) => void;
}) {
  const help = useId();
  return (
    <fieldset
      ref={list}
      tabIndex={-1}
      className="machines-choices machines-staying"
      aria-describedby={help}
    >
      <legend>{PAGE_WORDS.keepTitle}</legend>
      <p id={help} className="settings-caption">
        {PAGE_WORDS.keepText}
      </p>
      {!admins.some(({ thisMachine }) => thisMachine) && (
        <label>
          <input type="checkbox" checked disabled />
          <span>
            {pageWords('<this>')}
            <small>{PAGE_WORDS.keepHere}</small>
          </span>
        </label>
      )}
      {admins
        .map((admin) => ({ ...admin, ...choiceText(admin, added.has(admin.id)) }))
        .map(({ id, name, note, warning }) => (
          <label key={id}>
            <input
              type="checkbox"
              checked={!dropped.has(id)}
              disabled={busy}
              onChange={(event) => {
                const next = new Set(dropped);
                if (event.target.checked) next.delete(id);
                else next.add(id);
                onChange(next);
              }}
            />
            <span>
              {name}
              <small>{note}</small>
              {warning !== null && <small className="machines-staying-warning">{warning}</small>}
            </span>
          </label>
        ))}
    </fieldset>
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
