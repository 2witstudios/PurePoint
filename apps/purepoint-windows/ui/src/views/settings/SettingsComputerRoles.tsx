// Settings › Computer use, "Roles" (HAND-5.7): how much agents in each role may do with the apps on
// this computer. A level chosen here is written into the role's file, which stays the only place
// that says it. The rest of a role is only shown.
import { useCallback, useEffect, useRef, useState } from 'react';
import {
  COMPUTER_TRUSTS,
  levelThatCounts,
  approvedByAgent,
  listedRoles,
  type ListedRole,
  type RoleProject,
  roleRuleWords,
  roleTrouble,
  TRUST_TITLES,
} from '../../model/computerUse.ts';
import { refusalText } from '../../model/meshErrors.ts';
import { plainText } from '../../model/roles.ts';
import type { ComputerTrust, Request, RoleInfo } from '../../protocol';
import { type DaemonRequester, describeRequestError } from '../../services/daemonConnection.ts';
import { openExternal, openInDefaultApp } from '../../services/opener.ts';
import { Approval } from '../palette/PaletteRole.tsx';
import { SettingsCaption } from './SettingsGroup.tsx';
import { Card, Dialog, DialogButtons } from './settingsParts.tsx';

const HOW_TO_MAKE_ONE =
  'https://github.com/2witstudios/PurePoint/blob/main/docs/guide/roles.md#make-your-own';

/** The one question before agents may use the apps without asking. */
export function ConfirmFull({
  title,
  computer,
  onConfirm,
  onCancel,
}: {
  title: string;
  computer: string;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  return (
    <Dialog
      title={title}
      description={`They can send messages, delete files, pay and install on ${computer}, signed in as you. Nothing asks you first. Your “Never” and “Ask first” rules still count.`}
      testId="computer-use-full"
      onCancel={onCancel}
    >
      <DialogButtons confirm="Use Full" onConfirm={onConfirm} onCancel={onCancel} />
    </Dialog>
  );
}

type RoleRequest = Extract<Request, { type: 'role_list' | 'role_trust_set' | 'role_approve' }>;

async function ask(client: DaemonRequester, request: RoleRequest): Promise<readonly RoleInfo[]> {
  const response = await client.send(request);
  if (response.type === 'role_list') return response.roles;
  throw new Error(response.type === 'error' ? refusalText(response) : 'Unexpected reply');
}

/** Null when no project's could be read; `error` is the first thing that went wrong. */
async function readAll(
  client: DaemonRequester,
  projects: readonly RoleProject[],
): Promise<{ roles: readonly ListedRole[] | null; error: string | null }> {
  const answers = await Promise.allSettled(
    projects.map(async (project) => ({
      project,
      roles: await ask(client, { type: 'role_list', project_root: project.projectRoot }),
    })),
  );
  const read = answers.flatMap((it) => (it.status === 'fulfilled' ? [it.value] : []));
  const failed = answers.find((it) => it.status === 'rejected');
  return {
    roles: read.length === 0 && failed !== undefined ? null : listedRoles(read),
    error: failed === undefined ? null : describeRequestError(failed.reason),
  };
}

/** A level chosen for a role; `null`: what the computer allows. */
interface Choice {
  readonly listed: ListedRole;
  readonly trust: ComputerTrust | null;
}

export function ComputerRoles({
  client,
  projects,
  computer,
  trust,
}: {
  client: DaemonRequester;
  projects: readonly RoleProject[];
  /** "this PC". */
  computer: string;
  /** The computer's own level. */
  trust: ComputerTrust;
}) {
  const [roles, setRoles] = useState<readonly ListedRole[] | null>(null);
  const [failure, setFailure] = useState<{
    title: string;
    message: string;
    /** It was a choice that failed: the person makes it again themselves. */
    saves: boolean;
  } | null>(null);
  const [changing, setChanging] = useState(false);
  /** A choice that lets agents use the apps without asking waits for a yes of its own. */
  const [confirms, setConfirms] = useState<Choice | null>(null);
  /** The role whose file the person looks at. */
  const [looksAt, setLooksAt] = useState<string | null>(null);
  /** Counts readings, so one that a newer one overtook doesn't show. */
  const asked = useRef(0);

  const read = useCallback((): Promise<void> => {
    asked.current += 1;
    const mine = asked.current;
    return readAll(client, projects).then((answer) => {
      if (mine !== asked.current) return;
      setRoles(answer.roles);
      if (answer.error !== null) {
        setFailure({ title: 'Couldn’t read all your roles', message: answer.error, saves: false });
      }
    });
  }, [client, projects]);
  useEffect(() => {
    void read();
    return () => {
      asked.current += 1;
    };
  }, [read]);

  const set = ({ listed: { role, projectRoot }, trust: chosen }: Choice) => {
    if (changing) return;
    setChanging(true);
    void ask(client, {
      type: 'role_trust_set',
      project_root: projectRoot,
      name: role.name,
      digest: role.digest,
      ...(chosen === null ? {} : { trust: chosen }),
    })
      .then(
        () => {
          setFailure(null);
        },
        (error: unknown) => {
          setFailure({
            title: 'That wasn’t saved',
            message: describeRequestError(error),
            saves: true,
          });
        },
      )
      // Also after a refusal: the file may have changed meanwhile.
      .then(read)
      .finally(() => {
        setChanging(false);
      });
  };
  const choose = (choice: Choice) => {
    const was = levelThatCounts(trust, choice.listed.role.role?.computer?.level);
    const will = levelThatCounts(trust, choice.trust ?? undefined);
    if (will === 'full' && was !== 'full') setConfirms(choice);
    else set(choice);
  };
  const looked = roles?.find(({ key, role }) => key === looksAt && !role.approved);

  return (
    <div className="computer-use-part">
      {failure !== null && (
        <div className="machines-notice" data-tone="error" role="alert">
          <p>
            <strong>{failure.title}</strong>
            <br />
            {failure.message}
          </p>
          <button
            type="button"
            className="settings-button"
            onClick={() => {
              setFailure(null);
              void read();
            }}
          >
            {failure.saves ? 'OK' : 'Try again'}
          </button>
        </div>
      )}
      {roles !== null && (
        <>
          <Card title="Roles">
            {roles.length === 0 && (
              <p className="machines-text">
                {projects.length === 0
                  ? 'Open a project to see your roles. '
                  : `You have no roles of your own. Every agent may do what ${computer} allows. `}
                <button
                  type="button"
                  className="settings-link-button"
                  onClick={() => {
                    openExternal(HOW_TO_MAKE_ONE);
                  }}
                >
                  How to make a role
                </button>
              </p>
            )}
            {roles.map((listed) => (
              <RoleRow
                key={listed.key}
                listed={listed}
                computer={computer}
                trust={trust}
                changing={changing}
                onChoose={(chosen) => {
                  choose({ listed, trust: chosen });
                }}
                onLook={() => {
                  setLooksAt(listed.key);
                }}
              />
            ))}
          </Card>
          {roles.length > 0 && (
            <SettingsCaption>
              {`The stricter of a role and ${computer} counts, and the rules of both do. Choosing less counts at once on ${computer}. An agent that runs on another computer keeps its level there until it is started again. Choosing more counts for agents started from now on.`}
            </SettingsCaption>
          )}
        </>
      )}
      {confirms !== null && (
        <ConfirmFull
          title={`Let agents in the role ${confirms.listed.role.name} use your apps without asking?`}
          computer={computer}
          onConfirm={() => {
            setConfirms(null);
            set(confirms);
          }}
          onCancel={() => {
            setConfirms(null);
          }}
        />
      )}
      {looked !== undefined && (
        <Dialog
          title={
            looked.role.approved_before === undefined
              ? `The role ${looked.role.name}`
              : `What changed in the role ${looked.role.name}`
          }
          description="Approve it only if it says what you want."
          testId="computer-use-role-look"
          onCancel={() => {
            setLooksAt(null);
          }}
        >
          <Approval
            key={looked.role.digest}
            role={looked.role}
            source={{
              approve: ({ name, digest }) =>
                ask(client, {
                  type: 'role_approve',
                  project_root: looked.projectRoot,
                  name,
                  digest,
                }).then(() => null, describeRequestError),
            }}
            onApproved={() => {
              void read();
            }}
          />
          <div className="sidebar-confirm-buttons">
            <button
              type="button"
              onClick={() => {
                setLooksAt(null);
              }}
            >
              Close
            </button>
          </div>
        </Dialog>
      )}
    </div>
  );
}

function RoleRow({
  listed: { role, where },
  computer,
  trust,
  changing,
  onChoose,
  onLook,
}: {
  listed: ListedRole;
  computer: string;
  trust: ComputerTrust;
  changing: boolean;
  onChoose: (trust: ComputerTrust | null) => void;
  onLook: () => void;
}) {
  const { name, path, rules = [] } = role;
  const says = plainText(role.role?.description.trim() ?? '');
  const level = role.role?.computer?.level;
  const counts = levelThatCounts(trust, level);
  const trouble = roleTrouble(role);
  const byAgent = approvedByAgent(role, computer);
  const same = `Same as ${computer}`;
  return (
    <div className="computer-use-role" role="group" aria-label={`The role ${name}`}>
      <div className="computer-use-role-top">
        <span>
          <strong>{name}</strong>
          <small>{says === '' ? where : `${where} · ${says}`}</small>
        </span>
        {role.place === 'built_in' && (
          <span className="computer-use-role-fixed">
            {level === undefined ? same : TRUST_TITLES[level]}
          </span>
        )}
        {role.place !== 'built_in' && role.problem === undefined && (
          <select
            className="settings-select"
            aria-label={`How much agents in the role ${name} may do`}
            value={level ?? ''}
            disabled={!role.approved}
            // Not `disabled`: it would lose the keyboard's place while a change is saved.
            aria-disabled={changing || undefined}
            onChange={({ target }) => {
              onChoose(COMPUTER_TRUSTS.find((one) => one === target.value) ?? null);
            }}
          >
            <option value="">{same}</option>
            {COMPUTER_TRUSTS.map((one) => (
              <option key={one} value={one}>
                {TRUST_TITLES[one]}
              </option>
            ))}
          </select>
        )}
      </div>
      {trouble === null ? (
        <p className="computer-use-role-says">
          {`${computer.replace('this', 'On this')} now: `}
          <strong>{TRUST_TITLES[counts]}</strong>
          {level !== undefined && counts !== level && `, as ${computer} allows no more`}
        </p>
      ) : (
        <p
          className="computer-use-role-says"
          data-tone={trouble.look === undefined ? 'error' : 'waits'}
        >
          <strong>{trouble.title}</strong> {trouble.text}
        </p>
      )}
      {byAgent !== null && (
        <p className="computer-use-role-says" data-tone="waits" data-testid="role-by-agent">
          {byAgent}
        </p>
      )}
      {role.left_out !== undefined && (
        <p className="computer-use-role-says" data-tone="waits" data-testid="role-left-out">
          {plainText(role.left_out)}
        </p>
      )}
      {(rules.length > 0 || path !== undefined) && (
        <div className="computer-use-role-more">
          {rules.length > 0 && (
            <details>
              <summary>{rules.length === 1 ? '1 rule' : `${String(rules.length)} rules`}</summary>
              <ul>
                {rules.map((rule, index) => {
                  const words = roleRuleWords(rule);
                  return (
                    <li key={index} data-answer={rule.answer}>
                      <strong>{words.says}</strong>
                      <span>
                        {words.title}
                        {words.counts !== '' && <small>{words.counts}</small>}
                      </span>
                    </li>
                  );
                })}
              </ul>
            </details>
          )}
          {trouble?.look !== undefined && (
            <button type="button" className="settings-button" onClick={onLook}>
              {trouble.look}
            </button>
          )}
          {path !== undefined && (
            <button
              type="button"
              className="settings-link-button"
              aria-label={`Open the file of the role ${name}`}
              onClick={() => {
                openInDefaultApp(path);
              }}
            >
              Open file
            </button>
          )}
        </div>
      )}
    </div>
  );
}
