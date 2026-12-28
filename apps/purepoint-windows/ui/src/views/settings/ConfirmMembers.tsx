// Which phones and machines may answer for the person on this PC (HAND-5.12): those they haven't
// confirmed here, together but for the ones that an agent let in. Nothing while there are none; on
// the page of one that is confirmed, the way to take that back.
// Where it first matters: at "Never ask me", under Machines & devices, and once this PC joined.
// Swift's counterpart is `ConfirmMembersCard` in MachineDetail.swift.
import { useState } from 'react';
import type { MeshRosterMember } from '../../model/meshDeviceCatalog.ts';
import {
  type DaemonRefusal,
  type MeshRoster,
  refusalMessage,
  unconfirmedMembers,
} from '../../model/meshMachines.ts';
import { PAGE_WORDS, letInByAgents, memberKind, pageWords } from '../../model/machinesPage.ts';
import { localMachineName } from '../../model/meshName.ts';
import { plainText } from '../../model/roles.ts';
import type { MeshFollower } from '../../services/meshStream.ts';
import { Card } from './settingsParts.tsx';

/** What the person says of phones and machines, by ID, told to the daemon; null when it is so. */
export interface SaysWhose {
  readonly confirm: (members: readonly string[]) => Promise<DaemonRefusal | null>;
  readonly notMine: (member: string) => Promise<DaemonRefusal | null>;
}

export const saysWhose = (mesh: Pick<MeshFollower, 'confirmMembers' | 'notMine'>): SaysWhose => ({
  confirm: (members) => mesh.confirmMembers(members),
  notMine: (member) => mesh.notMine(member),
});

/** Anybody can have a name, so the ID stands beside it. */
function MemberLabel({ member }: { member: MeshRosterMember }) {
  return (
    <span className="machines-confirm-member">
      {plainText(member.name)}
      <small>{`${memberKind(member)} · ${member.id}`}</small>
    </span>
  );
}

/** Tell the daemon something, and show why it wasn't taken. */
function useSaying(roster: MeshRoster | null) {
  const [working, setWorking] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  const say = (told: Promise<DaemonRefusal | null>) => {
    setWorking(true);
    void told.then((refusal) => {
      setFailure(refusal && refusalMessage(refusal, null, roster));
      setWorking(false);
    });
  };
  const shown = failure !== null && (
    <p className="machines-text settings-error" role="alert">
      {failure}
    </p>
  );
  return { working, shown, say };
}

export function ConfirmMembersCard({
  roster,
  only = null,
  whose,
}: {
  roster: MeshRoster | null;
  /** One member's, on its own page. */
  only?: string | null;
  whose: SaysWhose;
}) {
  if (roster === null) return null;
  const name = localMachineName(roster, null);
  if (only !== null && roster.known?.has(only) === true) {
    return <MineCard name={name} member={only} roster={roster} whose={whose} />;
  }
  const open = unconfirmedMembers(roster);
  if (!open.some(({ id }) => only === null || id === only)) return null;
  return (
    <Card title={pageWords(PAGE_WORDS.confirmTitle, { name })} testId="machines-confirm">
      <ConfirmMembers roster={roster} only={only} whose={whose} />
    </Card>
  );
}

/** One that may answer for the person here, and the way to take that back. */
function MineCard({
  name,
  member,
  roster,
  whose,
}: {
  name: string;
  member: string;
  roster: MeshRoster;
  whose: SaysWhose;
}) {
  const { working, shown, say } = useSaying(roster);
  return (
    <Card title={pageWords(PAGE_WORDS.mineTitle, { name })} testId="machines-mine">
      <p className="machines-text">{pageWords(PAGE_WORDS.mineText, { name })}</p>
      {shown}
      <div className="machines-confirm-part">
        <button
          type="button"
          className="settings-button"
          disabled={working}
          onClick={() => {
            say(whose.notMine(member));
          }}
        >
          {PAGE_WORDS.mineEnd}
        </button>
        <small className="machines-confirm-note">{PAGE_WORDS.mineEndText}</small>
      </div>
    </Card>
  );
}

/** Those the person hasn't confirmed here, to confirm together or singly. */
export function ConfirmMembers({
  roster,
  only = null,
  whose,
}: {
  roster: MeshRoster;
  only?: string | null;
  whose: SaysWhose;
}) {
  const [leftOut, setLeftOut] = useState<ReadonlySet<string>>(new Set());
  const { working, shown, say } = useSaying(roster);
  const open = unconfirmedMembers(roster).filter(({ id }) => only === null || id === only);
  const isByAnAgent = ({ id }: MeshRosterMember) =>
    roster.letIn.some(({ member }) => member === id);
  const together = only === null ? open.filter((member) => !isByAnAgent(member)) : [];
  const singly = only === null ? open.filter(isByAnAgent) : open;
  const chosen = together.map(({ id }) => id).filter((id) => !leftOut.has(id));
  const run = (members: readonly string[]) => {
    say(whose.confirm(members));
  };
  return (
    <>
      <p className="machines-text">{PAGE_WORDS.confirmText}</p>
      {shown}
      {together.length > 0 && (
        <div className="machines-confirm-part">
          {together.map((member) => (
            <label key={member.id}>
              <input
                type="checkbox"
                checked={!leftOut.has(member.id)}
                disabled={working}
                onChange={({ target }) => {
                  const next = new Set(leftOut);
                  if (target.checked) next.delete(member.id);
                  else next.add(member.id);
                  setLeftOut(next);
                }}
              />
              <MemberLabel member={member} />
            </label>
          ))}
          <button
            type="button"
            className="settings-button settings-button-primary"
            disabled={working || chosen.length === 0}
            onClick={() => {
              run(chosen);
            }}
          >
            {chosen.length === together.length ? PAGE_WORDS.confirmAll : PAGE_WORDS.confirmChosen}
          </button>
        </div>
      )}
      {singly.map((member) => (
        <div key={member.id} className="machines-confirm-part">
          <MemberLabel member={member} />
          {only === null &&
            letInByAgents(roster, member.id).map((sentence) => (
              <p key={sentence} className="settings-error">
                {sentence}
              </p>
            ))}
          <button
            type="button"
            className="settings-button"
            aria-label={`${PAGE_WORDS.confirmOne}: ${plainText(member.name)}`}
            disabled={working}
            onClick={() => {
              run([member.id]);
            }}
          >
            {PAGE_WORDS.confirmOne}
          </button>
        </div>
      ))}
    </>
  );
}
