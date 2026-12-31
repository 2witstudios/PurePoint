// Port of apps/purepoint-macos/purepoint-macos/Views/Settings/SettingsComputerUseView.swift
// (HAND-5.7): how much agents may do with the apps on this PC, and the person's own rules. Only what
// the daemon answered is ever shown as chosen.
import { useCallback, useEffect, useId, useRef, useState } from 'react';
import { useStore } from 'zustand';
import {
  levelChoices,
  NEVER_ASK,
  neverAskSince,
  type RoleProject,
  ruleWords,
  toolsToAsk,
  unheldNotice,
  unheldTool,
} from '../../model/computerUse.ts';
import { refusalText } from '../../model/meshErrors.ts';
import type { ComputerTool, ComputerTrust, Request, Response } from '../../protocol';
import {
  type DaemonRequester,
  describeRequestError,
  localDaemonClient,
} from '../../services/daemonConnection.ts';
import { type MeshFollower, sharedMeshFollower } from '../../services/meshStream.ts';
import { ConfirmMembersCard, saysWhose } from './ConfirmMembers.tsx';
import { WhoseAgentsCard } from './WhoseAgents.tsx';
import { AddComputerRule } from './SettingsComputerRule.tsx';
import { ComputerRoles, ConfirmFull } from './SettingsComputerRoles.tsx';
import { Card, Dialog, DialogButtons } from './settingsParts.tsx';
import { SettingsCaption, SettingsToggle } from './SettingsGroup.tsx';

type ComputerUse = Extract<Response, { type: 'computer_trust' }>;
type ComputerRequest = Extract<
  Request,
  {
    type:
      | 'computer_trust'
      | 'computer_trust_set'
      | 'never_ask_set'
      | 'computer_rule_add'
      | 'computer_rule_remove';
  }
>;

const COMPUTER = 'this PC';
/** Where thirdhand's install.ps1 puts it. It isn't on PATH. */
const THIRDHAND_SETTINGS = '& "$env:LOCALAPPDATA\\Programs\\thirdhand\\thirdhand.exe" settings';
/** How often the page reads again what a phone, a terminal or a card in a chat can change too. */
const READ_EVERY_MS = 15_000;

async function ask(client: DaemonRequester, request: ComputerRequest): Promise<ComputerUse> {
  const response = await client.send(request);
  if (response.type === 'computer_trust') return response;
  // Its last time was used, or somebody else took it back: what was wanted is so.
  const isGone = response.type === 'error' && response.code === 'RULE_GONE';
  if (request.type === 'computer_rule_remove' && isGone)
    return ask(client, { type: 'computer_trust' });
  throw new Error(response.type === 'error' ? refusalText(response) : 'Unexpected reply');
}

function Unheld({ tool, asking }: { tool: ComputerTool; asking: boolean }) {
  const { title, text } = asking
    ? { title: 'Asking thirdhand whether it can be held to a level…', text: '' }
    : unheldNotice(tool);
  return (
    <div className="machines-notice" role="status">
      <p>
        <strong>{title}</strong>
        <br />
        {text}
      </p>
    </div>
  );
}

export function SettingsComputerUseView({
  client = localDaemonClient,
  projects,
  mesh = sharedMeshFollower(),
}: {
  client?: DaemonRequester;
  /** The projects on this PC. */
  projects: readonly RoleProject[];
  mesh?: MeshFollower;
}) {
  const roster = useStore(mesh.store, (state) => state.roster);
  useEffect(() => {
    void mesh.refreshRoster();
  }, [mesh]);
  const [current, setCurrent] = useState<ComputerUse | null>(null);
  const [failure, setFailure] = useState<{ request: ComputerRequest; message: string } | null>(
    null,
  );
  const [changing, setChanging] = useState(false);
  /** Tools are being started to ask whether they can be held to a level. */
  const [asking, setAsking] = useState(false);
  /** Full waits for a yes of its own. */
  const [confirmsFull, setConfirmsFull] = useState(false);
  const [confirmsNeverAsk, setConfirmsNeverAsk] = useState(false);
  const [addsRule, setAddsRule] = useState(false);
  const ids = useId();
  /** Counts requests, so an answer that a newer one overtook doesn't show. */
  const asked = useRef(0);

  const run = useCallback(
    (request: ComputerRequest): Promise<void> => {
      asked.current += 1;
      const mine = asked.current;
      return ask(client, request).then(
        (answer) => {
          if (mine !== asked.current) return;
          setCurrent(answer);
          setFailure(null);
        },
        (error: unknown) => {
          if (mine === asked.current) setFailure({ request, message: describeRequestError(error) });
        },
      );
    },
    [client],
  );
  // Nobody starts a tool at Off, so whether it can be held isn't known until it is asked here.
  const toAsk =
    current === null
      ? ''
      : toolsToAsk(current.trust, current.tools)
          .map(({ name }) => name)
          .join('\n');
  const askedTools = useRef('');
  useEffect(() => {
    if (toAsk === '' || toAsk === askedTools.current) return;
    askedTools.current = toAsk;
    const asks = toAsk.split('\n').map((name) => client.send({ type: 'own_tool_try', name }));
    // What went wrong shows as a tool that still can't be held.
    void Promise.allSettled([
      Promise.resolve().then(() => {
        setAsking(true);
      }),
      ...asks,
    ])
      .then(() => run({ type: 'computer_trust' }))
      .then(() => {
        setAsking(false);
      });
  }, [client, run, toAsk]);
  useEffect(() => {
    void run({ type: 'computer_trust' });
    return () => {
      asked.current += 1;
    };
  }, [run]);

  // A change that failed stays on screen until it is tried again.
  const follows =
    !changing && !asking && (failure?.request.type ?? 'computer_trust') === 'computer_trust';
  useEffect(() => {
    if (!follows) return;
    const timer = setInterval(() => {
      if (!document.hidden) void run({ type: 'computer_trust' });
    }, READ_EVERY_MS);
    return () => {
      clearInterval(timer);
    };
  }, [follows, run]);

  const change = (request: ComputerRequest) => {
    if (changing) return;
    setChanging(true);
    void run(request).finally(() => {
      setChanging(false);
    });
  };
  const choose = (trust: ComputerTrust) => {
    change({ type: 'computer_trust_set', trust });
  };

  // Nothing below may promise what thirdhand doesn't keep.
  const unheld = current === null ? undefined : unheldTool(current.tools);

  return (
    <div className="settings-pane computer-use" data-testid="settings-computer-use">
      {failure !== null && (
        <div className="machines-notice" data-tone="error" role="alert">
          <p>
            <strong>
              {failure.request.type === 'computer_trust'
                ? 'Couldn’t read this setting'
                : 'That wasn’t saved'}
            </strong>
            <br />
            {failure.message}
          </p>
          <button
            type="button"
            className="settings-button"
            onClick={() => {
              change(failure.request);
            }}
          >
            Try again
          </button>
        </div>
      )}
      <WhoseAgentsCard client={client} />
      {current === null && failure === null && (
        <div className="settings-progress" role="progressbar" aria-label="Loading" />
      )}
      {current !== null && (
        <>
          {unheld !== undefined && <Unheld tool={unheld} asking={asking} />}
          <div className="computer-use-part">
            <Card title="Apps on this PC">
              <div role="radiogroup" aria-label="How much agents may do">
                {levelChoices(COMPUTER, unheld === undefined).map(({ trust, title, sentence }) => (
                  <label key={trust} className="computer-use-level">
                    <input
                      type="radio"
                      name="computer-use-level"
                      aria-labelledby={`${ids}-${trust}`}
                      aria-describedby={`${ids}-${trust}-means`}
                      checked={
                        unheld === undefined
                          ? current.trust === trust
                          : (current.trust === 'off') === (trust === 'off')
                      }
                      // Not `disabled`: it would lose the keyboard's place while a change is saved.
                      aria-disabled={changing || undefined}
                      onChange={() => {
                        if (trust === 'full') setConfirmsFull(true);
                        else choose(trust);
                      }}
                    />
                    <span>
                      <strong id={`${ids}-${trust}`}>{title}</strong>
                      <small id={`${ids}-${trust}-means`}>{sentence}</small>
                    </span>
                  </label>
                ))}
              </div>
            </Card>
            <SettingsCaption>
              Counts at once, for every agent. Choosing less also stops what agents are doing in
              your apps now.
            </SettingsCaption>
          </div>
          <div className="computer-use-part">
            <Card title="Questions">
              <div className="computer-use-never-ask">
                <SettingsToggle
                  label={NEVER_ASK.title}
                  checked={current.never_ask}
                  disabled={changing}
                  onChange={(on) => {
                    if (on) setConfirmsNeverAsk(true);
                    else change({ type: 'never_ask_set', on: false });
                  }}
                />
                <small>{NEVER_ASK.means}</small>
                {current.never_ask && current.never_ask_since !== undefined && (
                  <small>{neverAskSince(current.never_ask_since, COMPUTER)}</small>
                )}
              </div>
            </Card>
            <SettingsCaption>{NEVER_ASK.details(COMPUTER)}</SettingsCaption>
          </div>
          {current.tools.length > 0 && (
            <div className="computer-use-part">
              <Card title="On this PC itself">
                {/* One that can’t be held to a level keeps none of this. */}
                {unheld === undefined && (
                  <>
                    <p className="machines-text">
                      From version 0.3.3 on, thirdhand asks you once, in a window on this PC,
                      whether PurePoint may answer for you. After your yes, its questions come in
                      the agent’s chat, and all you choose here counts.
                    </p>
                    <p className="machines-text">
                      Until then, and with an older thirdhand, only limits count: Off, Ask me first,
                      and your “Ask first” and “Never” rules. It asks in its own window, also with
                      Full or Never ask me, and each yes there is for one time only.
                    </p>
                  </>
                )}
                <p className="machines-text">
                  To open thirdhand’s own settings, click its icon beside the clock, which Windows
                  may keep under the arrow there, or run this in PowerShell:{' '}
                  <code>{THIRDHAND_SETTINGS}</code>
                </p>
              </Card>
            </div>
          )}
          <ConfirmMembersCard roster={roster} whose={saysWhose(mesh)} />
          <div className="computer-use-part">
            <Card
              title="Your rules"
              action={
                unheld === undefined && (
                  <button
                    type="button"
                    className="settings-button"
                    disabled={changing}
                    onClick={() => {
                      setAddsRule(true);
                    }}
                  >
                    Add a rule…
                  </button>
                )
              }
            >
              {current.rules.length === 0 && (
                <p className="machines-text">
                  No rules yet. When an agent asks, “Always” and “Never” add one here. You can add
                  one yourself too.
                </p>
              )}
              {current.rules.map((rule) => {
                const { says, title, counts } = ruleWords(rule);
                return (
                  <div
                    key={rule.kept.id}
                    className="computer-use-rule"
                    data-answer={rule.kept.rule.answer}
                  >
                    <strong>{says}</strong>
                    <span>
                      {title}
                      <small>{counts}</small>
                    </span>
                    <button
                      type="button"
                      className="settings-button"
                      disabled={changing}
                      aria-label={`Remove the rule: ${says}, ${title}`}
                      onClick={() => {
                        change({ type: 'computer_rule_remove', id: rule.kept.id });
                      }}
                    >
                      Remove
                    </button>
                  </div>
                );
              })}
            </Card>
            <SettingsCaption>
              {unheld === undefined
                ? 'They count at every level. If two rules disagree, the stricter one counts.'
                : 'None of them counts while thirdhand can’t be held to them.'}
            </SettingsCaption>
          </div>
          {unheld === undefined && (
            <ComputerRoles
              client={client}
              projects={projects}
              computer={COMPUTER}
              trust={current.trust}
            />
          )}
        </>
      )}
      {confirmsNeverAsk && (
        <Dialog
          title={`Never be asked on ${COMPUTER}?`}
          description={`${NEVER_ASK.means} ${NEVER_ASK.details(COMPUTER)}`}
          testId="computer-use-never-ask"
          onCancel={() => {
            setConfirmsNeverAsk(false);
          }}
        >
          <DialogButtons
            confirm={NEVER_ASK.confirm}
            onConfirm={() => {
              setConfirmsNeverAsk(false);
              change({ type: 'never_ask_set', on: true });
            }}
            onCancel={() => {
              setConfirmsNeverAsk(false);
            }}
          />
        </Dialog>
      )}
      {addsRule && (
        <AddComputerRule
          add={async (rule) => {
            const answer = await ask(client, { type: 'computer_rule_add', rule });
            // What was read before it doesn't show any more.
            asked.current += 1;
            setCurrent(answer);
          }}
          onClose={() => {
            setAddsRule(false);
          }}
        />
      )}
      {confirmsFull && (
        <ConfirmFull
          title="Let agents use your apps without asking?"
          computer={COMPUTER}
          onConfirm={() => {
            setConfirmsFull(false);
            choose('full');
          }}
          onCancel={() => {
            setConfirmsFull(false);
          }}
        />
      )}
    </div>
  );
}
