// "Role <role>" in the palette's prompt step (ROLE-13): which role the agent starts in, Full unless
// its definition says another, over a line that says what holds it to that. A role the person has
// not approved as its file is now shows what there is to approve, and nothing starts before that.
import { useEffect, useId, useState } from 'react';
import {
  FULL_ROLE,
  roleNote,
  roleReview,
  type RoleNote,
  type RoleSource,
} from '../../model/roles.ts';
import type { RoleInfo } from '../../protocol';

/** The roles where the agent starts: null until they are read, and where there are none. */
export function useRoles(source: RoleSource | null) {
  const [read, setRead] = useState<{
    readonly source: RoleSource;
    readonly roles: readonly RoleInfo[] | null;
  } | null>(null);
  const [again, setAgain] = useState(0);
  useEffect(() => {
    if (source === null) return;
    let current = true;
    void source.list().then((roles) => {
      if (current) setRead({ source, roles });
    });
    return () => {
      current = false;
    };
  }, [source, again]);
  return {
    roles: read?.source === source ? read.roles : null,
    reload: () => {
      setAgain((count) => count + 1);
    },
  };
}

export function PaletteRole({
  source,
  roles,
  agent,
  value,
  onChange,
  onApproved,
}: {
  source: RoleSource;
  roles: readonly RoleInfo[];
  /** The kind of agent that starts. */
  agent: string;
  value: string;
  onChange: (role: string) => void;
  onApproved: () => void;
}) {
  const id = useId();
  const chosen = roles.find((role) => role.name === value);
  const note = roleNote(value, chosen, agent);
  const names = roles.map((role) => role.name);
  return (
    <div className="palette-role">
      <div className="palette-role-row">
        <label htmlFor={id}>Role</label>
        <select
          id={id}
          data-testid="palette-role"
          value={value}
          onChange={(event) => {
            onChange(event.target.value);
          }}
        >
          {(names.includes(value) ? names : [value, ...names]).map((name) => (
            <option key={name} value={name}>
              {name === FULL_ROLE ? 'Full' : name}
            </option>
          ))}
        </select>
      </div>
      {note !== null && <Note note={note} />}
      {chosen !== undefined && note?.awaitsApproval === true && (
        <Approval key={chosen.digest} role={chosen} source={source} onApproved={onApproved} />
      )}
    </div>
  );
}

function Note({ note }: { note: RoleNote }) {
  return (
    <div className="palette-role-note" data-blocks={note.blocks} role="status">
      {note.text}
    </div>
  );
}

/** A role's file, or what changed in it, and the button that approves it. Settings shows it too. */
export function Approval({
  role,
  source,
  onApproved,
}: {
  role: RoleInfo;
  source: Pick<RoleSource, 'approve'>;
  onApproved: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  return (
    <div className="palette-role-approval">
      <div
        className="palette-role-lines"
        role="region"
        aria-label={role.approved_before === undefined ? 'The role' : 'What changed'}
        tabIndex={0}
      >
        {roleReview(role).map((line, index) => (
          <div key={index} data-kind={line.kind}>
            <span aria-hidden="true">{SIGNS[line.kind]}</span>
            {(line.kind === 'added' || line.kind === 'removed') && (
              <span className="palette-role-kind">{line.kind}: </span>
            )}
            {line.text}
          </div>
        ))}
      </div>
      {error !== null && (
        <div className="palette-role-note" role="alert">
          {error}
        </div>
      )}
      <button
        type="button"
        className="palette-role-approve"
        disabled={busy}
        onClick={() => {
          setBusy(true);
          void source.approve(role).then((problem) => {
            setBusy(false);
            setError(problem);
            // One that changed meanwhile is read again, and looked at again.
            onApproved();
          });
        }}
      >
        Approve {role.name}
      </button>
    </div>
  );
}

const SIGNS = { same: '  ', added: '+ ', removed: '- ', gap: '⋯' } as const;
