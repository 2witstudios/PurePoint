// Which phones and machines may answer for the person on this PC (HAND-5.12): those they haven't
// confirmed here, together but for the ones that an agent let in. Nothing while there are none.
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
import { Card } from './settingsParts.tsx';

/** Says to the daemon that these, by ID, may answer for the person here; null when it is so. */
export type ConfirmMembers = (members: readonly string[]) => Promise<DaemonRefusal | null>;

/** Anybody can have a name, so the ID stands beside it. */
function MemberLabel({ member }: { member: MeshRosterMember }) {
  return (
    <span className="machines-confirm-member">
      {plainText(member.name)}
      <small>{`${memberKind(member)} · ${member.id}`}</small>
    </span>
  );
}

export function ConfirmMembersCard({
  roster,
  only = null,
  confirm,
}: {
  roster: MeshRoster | null;
  /** One member's, on its own page. */
  only?: string | null;
  confirm: ConfirmMembers;
}) {
  const [leftOut, setLeftOut] = useState<ReadonlySet<string>>(new Set());
  const [working, setWorking] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  if (roster === null) return null;
  const open = unconfirmedMembers(roster).filter(({ id }) => only === null || id === only);
  if (open.length === 0) return null;
  const isByAnAgent = ({ id }: MeshRosterMember) =>
    roster.letIn.some(({ member }) => member === id);
  const together = only === null ? open.filter((member) => !isByAnAgent(member)) : [];
  const singly = only === null ? open.filter(isByAnAgent) : open;
  const chosen = together.map(({ id }) => id).filter((id) => !leftOut.has(id));
  const run = (members: readonly string[]) => {
    setWorking(true);
    void confirm(members).then((refusal) => {
      setFailure(refusal && refusalMessage(refusal, null, roster));
      setWorking(false);
    });
  };
  return (
    <Card
      title={pageWords(PAGE_WORDS.confirmTitle, { name: localMachineName(roster, null) })}
      testId="machines-confirm"
    >
      <p className="machines-text">{PAGE_WORDS.confirmText}</p>
      {failure !== null && (
        <p className="machines-text settings-error" role="alert">
          {failure}
        </p>
      )}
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
    </Card>
  );
}
