// Port of apps/purepoint-macos/purepoint-macos/Views/Settings/SettingsComputerUseView.swift
// (HAND-5.7): how much agents may do with the apps on this PC, and the person's own rules. Only what
// the daemon answered is ever shown as chosen.
import { useCallback, useEffect, useId, useRef, useState } from 'react';
import {
  COMPUTER_TRUSTS,
  TRUST_TITLES,
  ruleWords,
  trustSentence,
} from '../../model/computerUse.ts';
import { refusalText } from '../../model/meshErrors.ts';
import type { ComputerTrust, Request, Response } from '../../protocol';
import {
  type DaemonRequester,
  describeRequestError,
  localDaemonClient,
} from '../../services/daemonConnection.ts';
import { Card, Dialog, DialogButtons } from './settingsParts.tsx';
import { SettingsCaption } from './SettingsGroup.tsx';

type ComputerUse = Extract<Response, { type: 'computer_trust' }>;
type ComputerRequest = Extract<
  Request,
  { type: 'computer_trust' | 'computer_trust_set' | 'computer_rule_remove' }
>;

const COMPUTER = 'this PC';

async function ask(client: DaemonRequester, request: ComputerRequest): Promise<ComputerUse> {
  const response = await client.send(request);
  if (response.type === 'computer_trust') return response;
  throw new Error(response.type === 'error' ? refusalText(response) : 'Unexpected reply');
}

export function SettingsComputerUseView({
  client = localDaemonClient,
}: {
  client?: DaemonRequester;
}) {
  const [current, setCurrent] = useState<ComputerUse | null>(null);
  const [failure, setFailure] = useState<{ request: ComputerRequest; message: string } | null>(
    null,
  );
  const [changing, setChanging] = useState(false);
  /** Full waits for a yes of its own. */
  const [confirmsFull, setConfirmsFull] = useState(false);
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
  useEffect(() => {
    void run({ type: 'computer_trust' });
    return () => {
      asked.current += 1;
    };
  }, [run]);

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
      {current === null && failure === null && (
        <div className="settings-progress" role="progressbar" aria-label="Loading" />
      )}
      {current !== null && (
        <>
          <div className="computer-use-part">
            <Card title="Apps on this PC">
              <div role="radiogroup" aria-label="How much agents may do">
                {COMPUTER_TRUSTS.map((trust) => (
                  <label key={trust} className="computer-use-level">
                    <input
                      type="radio"
                      name="computer-use-level"
                      aria-labelledby={`${ids}-${trust}`}
                      aria-describedby={`${ids}-${trust}-means`}
                      checked={current.trust === trust}
                      // Not `disabled`: it would lose the keyboard's place while a change is saved.
                      aria-disabled={changing || undefined}
                      onChange={() => {
                        if (trust === 'full') setConfirmsFull(true);
                        else choose(trust);
                      }}
                    />
                    <span>
                      <strong id={`${ids}-${trust}`}>{TRUST_TITLES[trust]}</strong>
                      <small id={`${ids}-${trust}-means`}>{trustSentence(trust, COMPUTER)}</small>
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
            <Card title="Your rules">
              {current.rules.length === 0 && (
                <p className="machines-text">
                  No rules yet. When an agent asks, “Always” and “Never” add one here.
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
              They count at every level. If two rules disagree, the stricter one counts.
            </SettingsCaption>
          </div>
        </>
      )}
      {confirmsFull && (
        <Dialog
          title="Let agents use your apps without asking?"
          description={`They can send messages, delete files, pay and install on ${COMPUTER}, signed in as you. Nothing asks you first. Your “Never” and “Ask first” rules still count.`}
          testId="computer-use-full"
          onCancel={() => {
            setConfirmsFull(false);
          }}
        >
          <DialogButtons
            confirm="Use Full"
            onConfirm={() => {
              setConfirmsFull(false);
              choose('full');
            }}
            onCancel={() => {
              setConfirmsFull(false);
            }}
          />
        </Dialog>
      )}
    </div>
  );
}
