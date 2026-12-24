// How a member joins, in Settings › Machines & devices (C46, V8). "Add a phone or tablet…" shows a
// single-use invite as a QR (`mesh_invite`, 5 minutes); "Add a machine…" shows a code to paste or a
// command to run there (15 minutes). Either way an admin approves the join: Approve… asks them to
// compare the characters the new member shows, with an access level for a phone or tablet; a machine
// is a full member, so its sheet has none (V5.1). With no mesh yet, the first invite makes one and
// shows its recovery key once. "Join a mesh" is the other side: this PC takes a code.
// The device words are the shared fixture's (`docs/reference/fixtures/mesh-device-join`).
import { type ReactNode, useCallback, useEffect, useRef, useState } from 'react';
import {
  type ApproveAdmin,
  MESH_DEVICE_JOIN_TEXTS as TEXTS,
  type MeshDeviceInvite,
  type PendingRow,
  deviceJoinText,
  isMachineJoin,
  localTime,
} from '../../model/meshDeviceJoin.ts';
import type { MeshPreset } from '../../model/meshGrants.ts';
import type { AdminRefusal, MachinesInTheWay } from '../../model/meshAdmins.ts';
import type { DaemonRefusal } from '../../model/meshMachines.ts';
import {
  EVERY_MACHINE,
  PAGE_WORDS,
  PRESETS,
  PRESET_HELP,
  PRESET_NAMES,
  joinCodeFrom,
  pageWords,
} from '../../model/machinesPage.ts';
import type { MemberKind } from '../../protocol';
import { onCloseHeld, quitWindow } from '../../services/windowChrome.ts';
import { ModalSheet } from '../shell/ModalSheet.tsx';
import { AdminCheckNotes, passedOver, useAdminCheck } from './AdminDialogs.tsx';
import { InviteQrCode } from './InviteQrCode.tsx';
import type { MachineTarget } from './MeshDialogs.tsx';
import { CopyButton, Dialog, DialogButtons, useSettled } from './settingsParts.tsx';

/** Unix seconds now. */
const wallClock = () => Date.now() / 1000;

/**
 * The invite sheet: a phone's QR to scan, or a machine's code to paste, until it expires; then New
 * code. An admin approves the join afterwards, here or on another admin machine.
 */
export function MeshInviteSheet({
  kind,
  invite,
  approveStep,
  waiting,
  onDone,
  now = wallClock,
  tickMs = 1000,
}: {
  kind: MemberKind;
  /** Ask this computer's daemon for a new invite. */
  invite: (kind: MemberKind) => Promise<MeshDeviceInvite | DaemonRefusal>;
  /** A machine's last step: where to approve it. */
  approveStep: string;
  /** The joins waiting for an answer, above the code, which stays for the next one. */
  waiting?: ReactNode;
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
    return invite(kind).then((answer) => {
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
  }, [invite, kind, now]);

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
    <ModalSheet
      title={kind === 'device' ? TEXTS.inviteTitle : 'Add a machine'}
      onDone={onDone}
      width={460}
      testId="machines-invite"
    >
      <div className="machines-invite">
        {waiting}
        {kind === 'device' ? (
          <p className="settings-caption">{TEXTS.inviteHelp}</p>
        ) : (
          <ol className="machines-steps">
            <li>Install PurePoint on the other machine.</li>
            <li>
              There, open Settings › Machines &amp; devices, choose <b>Join a mesh</b> and paste
              this code. On a server, run the command instead.
            </li>
            <li>{approveStep}</li>
          </ol>
        )}
        {failure !== null && (
          <p className="settings-error" role="alert">
            {failure}
          </p>
        )}
        {shown !== null && !expired && (
          <>
            {kind === 'device' ? (
              <InviteQrCode payload={shown.payload} />
            ) : (
              <>
                <code className="machines-code" data-testid="machines-invite-code">
                  {shown.payload}
                </code>
                <div className="settings-row">
                  <CopyButton text={shown.payload} label="Copy Code" />
                  <CopyButton text={`pu mesh join ${shown.payload}`} label="Copy Command" />
                </div>
              </>
            )}
            <p className="settings-caption" data-testid="machines-invite-expires">
              {deviceJoinText(TEXTS.inviteExpires, { time: localTime(shown.expiresAt) })}
            </p>
          </>
        )}
        {expired && (
          <p className="settings-caption" data-testid="machines-invite-expired">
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

/**
 * Approve… : compare the characters, then, for a phone or tablet, choose what it may do and where,
 * or for a machine, whether it becomes an admin too. It stays open until the daemon answers: a
 * refusal means nobody joined, so it can be tried again.
 */
export function MeshApproveSheet({
  row,
  targets,
  askAdmin,
  adminElsewhere,
  onApprove,
  onCancel,
}: {
  row: PendingRow;
  targets: readonly MachineTarget[];
  /** Which machines stand in the way of a new admin; null where this PC can't make one. */
  askAdmin: (() => Promise<MachinesInTheWay>) | null;
  /** The machines that can make an admin, where this PC can't. */
  adminElsewhere: string;
  /** Approves it: why not, or null once it joined and this can close. */
  onApprove: (
    preset: MeshPreset,
    target: string,
    admin: ApproveAdmin,
  ) => Promise<AdminRefusal | null>;
  onCancel: () => void;
}) {
  const [preset, setPreset] = useState<MeshPreset>('manage');
  const [target, setTarget] = useState(EVERY_MACHINE);
  const [wanted, setWanted] = useState(false);
  const [sending, setSending] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const machine = isMachineJoin(row.memberId);
  // One that was an admin comes back as one: there is nothing to choose.
  const choice = machine && !row.returningAdmin;
  const check = useAdminCheck(choice && !row.needsUpdate ? askAdmin : null);
  // This PC may stop being one that can make admins while the box is ticked.
  const admin = wanted && askAdmin !== null && !row.needsUpdate && !check.blocked;
  const anyway = admin && check.anyway;
  const settled = useSettled(!wanted ? '' : admin ? passedOver(check) : 'not an admin');
  const approve = () => {
    setSending(true);
    setRefusal(null);
    void onApprove(preset, target, { admin, anyway }).then((refused) => {
      setSending(false);
      if (refused === null) return;
      if (refused.machines !== undefined) {
        check.show(refused.machines);
        return;
      }
      setRefusal(refused.line);
      if (admin) check.again();
    });
  };
  return (
    <Dialog
      title={deviceJoinText(TEXTS.approveTitle, { name: row.name })}
      description={deviceJoinText(machine ? TEXTS.approveCompareMachine : TEXTS.approveCompare, {
        fingerprint: row.fingerprint,
        time: localTime(row.at),
      })}
      testId="machines-approve"
      onCancel={sending ? null : onCancel}
    >
      {machine ? (
        <>
          <p className="sidebar-confirm-message">{TEXTS.approveMachineAccess}</p>
          {row.returningAdmin && (
            <p className="sidebar-confirm-message settings-warning">
              {TEXTS.approveReturningAdmin}
            </p>
          )}
          {choice &&
            (row.needsUpdate ? (
              <p className="sidebar-confirm-message">{PAGE_WORDS.adminApproveUpdate}</p>
            ) : askAdmin === null ? (
              adminElsewhere !== '' && (
                <p className="sidebar-confirm-message">
                  {pageWords(PAGE_WORDS.adminApproveElsewhere, { admins: adminElsewhere })}
                </p>
              )
            ) : (
              <>
                <div className="machines-choices">
                  <label>
                    <input
                      type="checkbox"
                      checked={admin}
                      disabled={check.blocked || sending}
                      onChange={(event) => {
                        setWanted(event.target.checked);
                      }}
                    />
                    <span>
                      {pageWords(PAGE_WORDS.adminApprove, { name: row.name })}
                      <small>{PAGE_WORDS.adminApproveText}</small>
                    </span>
                  </label>
                </div>
                {(admin || check.blocked) && <AdminCheckNotes check={check} busy={sending} />}
              </>
            ))}
        </>
      ) : (
        <>
          <div
            className="machines-choices"
            role="radiogroup"
            aria-label={PAGE_WORDS.deviceAccessTitle}
          >
            {PRESETS.map((candidate) => (
              <label key={candidate}>
                <input
                  type="radio"
                  name="machines-approve-preset"
                  checked={preset === candidate}
                  onChange={() => {
                    setPreset(candidate);
                  }}
                />
                <span>
                  {PRESET_NAMES[candidate]}
                  <small>{PRESET_HELP[candidate]}</small>
                </span>
              </label>
            ))}
          </div>
          <label className="settings-row machines-approve-target">
            <span>Which machines</span>
            <span className="settings-spacer" />
            <select
              className="settings-select"
              value={target}
              onChange={(event) => {
                setTarget(event.target.value);
              }}
            >
              <option value={EVERY_MACHINE}>Every machine</option>
              {targets.map((candidate) => (
                <option key={candidate.id} value={candidate.id}>
                  {candidate.name}
                </option>
              ))}
            </select>
          </label>
        </>
      )}
      {refusal !== null && (
        <p className="settings-error" role="alert">
          {refusal}
        </p>
      )}
      <DialogButtons
        confirm={
          sending
            ? PAGE_WORDS.approveWorking
            : anyway
              ? PAGE_WORDS.adminApproveAnyway
              : TEXTS.approveConfirm
        }
        busy={sending}
        disabled={(admin && check.found === null) || !settled}
        onConfirm={approve}
        onCancel={sending ? null : onCancel}
      />
    </Dialog>
  );
}

/**
 * A new mesh's recovery key, which PurePoint never shows again. The shell shows it above everything
 * (`ContentView.tsx`) until the person says they saved it, whatever closed or opened meanwhile.
 * Closing PurePoint asks first: the key is nowhere else.
 */
export function RecoveryKeySheet({
  recoveryKey,
  onSaved,
}: {
  recoveryKey: string;
  onSaved: () => void;
}) {
  const [saved, setSaved] = useState(false);
  const [quitting, setQuitting] = useState(false);
  /** Shown again, after closing PurePoint was called off. */
  const [again, setAgain] = useState(false);

  useEffect(() => {
    const listening = onCloseHeld(() => {
      setQuitting(true);
    });
    listening.catch((error: unknown) => {
      console.error('PurePoint: closing with an unsaved recovery key will not ask', error);
    });
    return () => {
      listening.then(
        (stop) => {
          stop();
        },
        () => undefined,
      );
    };
  }, []);

  if (quitting) {
    const goBack = () => {
      setQuitting(false);
      setAgain(true);
    };
    return (
      <Dialog
        key="quit"
        title={PAGE_WORDS.quitTitle}
        testId="machines-recovery-quit"
        onCancel={goBack}
      >
        <p className="sidebar-confirm-message">{pageWords(PAGE_WORDS.quitText)}</p>
        <div className="sidebar-confirm-buttons">
          <button type="button" onClick={quitWindow}>
            {PAGE_WORDS.quitConfirm}
          </button>
          <button type="button" data-default="true" autoFocus onClick={goBack}>
            {PAGE_WORDS.quitCancel}
          </button>
        </div>
      </Dialog>
    );
  }
  return (
    <Dialog
      key="save"
      title={PAGE_WORDS.recoveryKeyTitle}
      description={pageWords(PAGE_WORDS.recoveryKeyWhy)}
      testId="machines-recovery"
      onCancel={null}
    >
      {again && (
        <p className="sidebar-confirm-message settings-warning" role="alert">
          {PAGE_WORDS.recoveryKeyAgain}
        </p>
      )}
      <code className="machines-code" data-testid="machines-recovery-key">
        {recoveryKey}
      </code>
      <CopyButton text={recoveryKey} label="Copy Key" />
      <label className="settings-row machines-saved">
        <input
          type="checkbox"
          checked={saved}
          onChange={(event) => {
            setSaved(event.target.checked);
          }}
        />
        <span>I&apos;ve saved the recovery key</span>
      </label>
      <DialogButtons confirm="Continue" disabled={!saved} onConfirm={onSaved} onCancel={null} />
    </Dialog>
  );
}

/** The first invite on a PC in no mesh makes one first; its recovery key then shows by itself. */
export function CreateMeshSheet({
  create,
  onCreated,
  onJoin,
  onCancel,
}: {
  create: () => Promise<DaemonRefusal | null>;
  onCreated: () => void;
  /** Join the mesh another machine already has, instead of making one. */
  onJoin: () => void;
  onCancel: () => void;
}) {
  const [creating, setCreating] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  return (
    <Dialog
      title="Connect your machines and devices"
      testId="machines-create"
      onCancel={creating ? null : onCancel}
    >
      <p className="sidebar-confirm-message">
        PurePoint first makes your mesh: a private network of your own machines, phones and tablets.
        This PC becomes its admin, and approves everything that joins.
      </p>
      <p className="sidebar-confirm-message">{PAGE_WORDS.createElsewhere}</p>
      <button type="button" className="settings-button" disabled={creating} onClick={onJoin}>
        {PAGE_WORDS.firstJoinTitle}
      </button>
      {failure !== null && (
        <p className="settings-error" role="alert">
          {failure}
        </p>
      )}
      <DialogButtons
        confirm="Continue"
        disabled={creating}
        onConfirm={() => {
          setCreating(true);
          setFailure(null);
          void create().then((answer) => {
            setCreating(false);
            if (answer === null) onCreated();
            else setFailure(answer.message);
          });
        }}
        onCancel={creating ? null : onCancel}
      />
    </Dialog>
  );
}

/** Join a mesh: paste the code another machine showed. The daemon's refusal says why (C2.2). */
export function JoinMeshSheet({
  join,
  onDone,
}: {
  join: (code: string) => Promise<DaemonRefusal | null>;
  onDone: () => void;
}) {
  const [pasted, setPasted] = useState('');
  const [joining, setJoining] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  const code = joinCodeFrom(pasted);
  return (
    <Dialog title="Join a mesh" testId="machines-join" onCancel={joining ? null : onDone}>
      <p className="sidebar-confirm-message">{PAGE_WORDS.joinSheetText}</p>
      <p className="sidebar-confirm-message">{pageWords(PAGE_WORDS.joinSheetAccess)}</p>
      <p className="sidebar-confirm-message">{pageWords(PAGE_WORDS.joinSheetOldKey)}</p>
      <textarea
        className="settings-text-field settings-code-field"
        rows={4}
        spellCheck={false}
        autoFocus
        aria-label="Code"
        placeholder="Paste the code"
        value={pasted}
        onChange={(event) => {
          setPasted(event.target.value);
          setFailure(null);
        }}
      />
      {failure !== null && (
        <p className="settings-error" role="alert">
          {failure}
        </p>
      )}
      <DialogButtons
        confirm={joining ? PAGE_WORDS.joinWorking : 'Join'}
        disabled={joining || code === ''}
        onConfirm={() => {
          setJoining(true);
          setFailure(null);
          void join(code).then((refusal) => {
            setJoining(false);
            if (refusal === null) onDone();
            else setFailure(refusal.message);
          });
        }}
        onCancel={joining ? null : onDone}
      />
    </Dialog>
  );
}
