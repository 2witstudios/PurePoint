// Making another machine an admin: the dialog on its page, and what it shares with the approval
// sheet, the check for machines that would miss the change. One that is too old has to be updated
// first, and the new admin itself has to answer; any other that can't be reached can be passed over,
// by a button that says so.
import { useCallback, useEffect, useRef, useState } from 'react';
import { PAGE_WORDS, pageWords } from '../../model/machinesPage.ts';
import { nameList } from '../../model/meshAdminList.ts';
import type { AdminRefusal, MachinesInTheWay } from '../../model/meshAdmins.ts';
import { Dialog, DialogButtons, useSettled } from './settingsParts.tsx';

export interface AdminCheck {
  /** Null while the other machines are asked (up to 10 seconds). */
  readonly found: MachinesInTheWay | null;
  /** A machine is too old, or the new admin doesn't answer: it can't be made one yet. */
  readonly blocked: boolean;
  /** Only other machines that can't be reached are left: it takes `anyway`. */
  readonly anyway: boolean;
  /** Ask them again. */
  readonly again: () => void;
  /** What a refusal named, which is newer than the check. */
  readonly show: (machines: MachinesInTheWay) => void;
}

/** Asks the other machines when the dialog opens; `ask` is null where no admin can be made. */
export function useAdminCheck(ask: (() => Promise<MachinesInTheWay>) | null): AdminCheck {
  const [found, setFound] = useState<MachinesInTheWay | null>(null);
  // Only the answer to the latest check counts, and none that lands after a refusal or a close.
  const latest = useRef(0);
  const run = useCallback(() => {
    latest.current += 1;
    const check = latest.current;
    void ask?.().then((machines) => {
      if (check === latest.current) setFound(machines);
    });
  }, [ask]);
  useEffect(() => {
    run();
    return () => {
      latest.current += 1;
    };
  }, [run]);
  const blocked = found !== null && (found.needsUpdate.length > 0 || found.newAdmin !== null);
  return {
    found,
    blocked,
    anyway: !blocked && (found?.unreachable.length ?? 0) > 0,
    again: () => {
      setFound(null);
      run();
    },
    show: (machines) => {
      latest.current += 1;
      setFound(machines);
    },
  };
}

/** The machines that `anyway` passes over, which the person has to have read. */
export function passedOver({ anyway, found }: AdminCheck): string {
  return anyway ? (found?.unreachable ?? []).join('\n') : '';
}

/** What the check found, with Check Again; nothing once every machine answered well. */
export function AdminCheckNotes({ check, busy }: { check: AdminCheck; busy: boolean }) {
  const { found } = check;
  return (
    <>
      {/* Always there, so a screen reader hears it change. */}
      <p className="machines-check" role="status">
        {found === null ? PAGE_WORDS.adminChecking : ''}
      </p>
      {found !== null && (check.blocked || check.anyway) && (
        <div className="machines-check-found">
          <div role="alert">
            {found.needsUpdate.length > 0 && (
              <p className="sidebar-confirm-message settings-error">
                {pageWords(PAGE_WORDS.adminNeedsUpdate, {
                  names: nameList(found.needsUpdate, 'and'),
                })}
              </p>
            )}
            {found.newAdmin !== null && (
              <p className="sidebar-confirm-message settings-error">
                {pageWords(PAGE_WORDS.adminNotThere, { names: found.newAdmin })}
              </p>
            )}
            {found.unreachable.length > 0 && (
              <p className="sidebar-confirm-message settings-warning">
                {pageWords(PAGE_WORDS.adminUnreachable, {
                  names: nameList(found.unreachable, 'and'),
                })}
              </p>
            )}
          </div>
          <button type="button" className="settings-button" disabled={busy} onClick={check.again}>
            {PAGE_WORDS.adminCheckAgain}
          </button>
        </div>
      )}
    </>
  );
}

/** Make Admin… on a machine's page. It stays open until the daemon made it one, or says why not. */
export function MakeAdminDialog({
  name,
  hasDevices,
  ask,
  onMake,
  onCancel,
}: {
  name: string;
  /** The mesh has phones or tablets, whose version isn't known here. */
  hasDevices: boolean;
  /** Which machines stand in the way; stable, as it is asked again when it changes. */
  ask: () => Promise<MachinesInTheWay>;
  /** Makes it an admin (`anyway`: past machines that can't be reached): null once done. */
  onMake: (anyway: boolean) => Promise<AdminRefusal | null>;
  onCancel: () => void;
}) {
  const check = useAdminCheck(ask);
  const [sending, setSending] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const settled = useSettled(passedOver(check));
  const make = () => {
    setSending(true);
    setRefusal(null);
    void onMake(check.anyway).then((refused) => {
      setSending(false);
      if (refused === null) return;
      if (refused.machines !== undefined) {
        check.show(refused.machines);
        return;
      }
      setRefusal(refused.line);
      // The mesh may have changed, so what the person agreed to pass over may have too.
      check.again();
    });
  };
  return (
    <Dialog
      title={pageWords(PAGE_WORDS.adminMakeTitle, { name })}
      description={pageWords(PAGE_WORDS.adminMakeText, { name })}
      testId="machines-make-admin"
      onCancel={sending ? null : onCancel}
    >
      {hasDevices && <p className="sidebar-confirm-message">{PAGE_WORDS.adminMakeDevices}</p>}
      <AdminCheckNotes check={check} busy={sending} />
      {refusal !== null && (
        <p className="settings-error" role="alert">
          {refusal}
        </p>
      )}
      <DialogButtons
        confirm={
          sending
            ? PAGE_WORDS.adminWorking
            : check.anyway
              ? PAGE_WORDS.adminAnyway
              : PAGE_WORDS.adminConfirm
        }
        busy={sending}
        disabled={check.found === null || check.blocked || !settled}
        onConfirm={make}
        onCancel={sending ? null : onCancel}
      />
    </Dialog>
  );
}
