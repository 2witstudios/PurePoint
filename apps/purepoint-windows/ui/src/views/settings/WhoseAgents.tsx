// "Which of these are yours?" (HAND-5.15): the agents and terminals on this PC of which PurePoint
// doesn't know who is behind them, for the person to say which are theirs. It waits here, and never
// comes up by itself. Nothing while there are none. Swift's counterpart is WhoseAgentsCard.swift.
import { useCallback, useEffect, useRef, useState } from 'react';
import { PAGE_WORDS, pageWords } from '../../model/machinesPage.ts';
import { refusalText } from '../../model/meshErrors.ts';
import { plainText } from '../../model/roles.ts';
import type { Request, Response, WhoseAgent } from '../../protocol';
import {
  type DaemonRequester,
  describeRequestError,
  localDaemonClient,
} from '../../services/daemonConnection.ts';
import { Card } from './settingsParts.tsx';

type Asked = Extract<Response, { type: 'agents_whose' }>;

/** An agent can become unknown, or be answered for on a phone, while the page is open. */
const READ_EVERY_MS = 15_000;

/** What it is and where, with its ID: an agent can name itself. */
function about({ id, terminal, project, from }: WhoseAgent): string {
  const parts = [
    terminal === true ? PAGE_WORDS.kindTerminal : PAGE_WORDS.kindAgent,
    project === undefined ? PAGE_WORDS.whoseHome : plainText(project),
  ];
  if (from !== undefined) parts.push(pageWords(PAGE_WORDS.whoseFrom, { name: plainText(from) }));
  return [...parts, id].join(' · ');
}

export function WhoseAgentsCard({ client = localDaemonClient }: { client?: DaemonRequester }) {
  const [asked, setAsked] = useState<Asked | null>(null);
  const [chosen, setChosen] = useState<ReadonlySet<string>>(new Set());
  const [saving, setSaving] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  /** Counts requests, so an answer that a newer one overtook doesn't show. */
  const latest = useRef(0);

  const send = useCallback(
    (request: Request): Promise<string | null> => {
      latest.current += 1;
      const mine = latest.current;
      return client.send(request).then((answer) => {
        if (answer.type === 'error') return refusalText(answer);
        if (answer.type !== 'agents_whose') return 'Unexpected reply';
        if (mine === latest.current) setAsked(answer);
        return null;
      }, describeRequestError);
    },
    [client],
  );
  useEffect(() => {
    // What can't be read is tried again; the page says itself that the daemon doesn't answer.
    void send({ type: 'agents_whose' });
    return () => {
      latest.current += 1;
    };
  }, [send]);
  useEffect(() => {
    if (saving) return;
    const timer = setInterval(() => {
      if (!document.hidden) void send({ type: 'agents_whose' });
    }, READ_EVERY_MS);
    return () => {
      clearInterval(timer);
    };
  }, [saving, send]);

  if (asked === null || asked.agents.length === 0) return null;
  const { agents, lost } = asked;
  const mine = agents.filter(({ id }) => chosen.has(id)).map(({ id }) => id);
  const answer = async () => {
    setSaving(true);
    const refused = await send({
      type: 'agents_say_whose',
      mine,
      // Exactly those that were shown.
      not_mine: agents.filter(({ id }) => !chosen.has(id)).map(({ id }) => id),
    });
    // One of them may be gone.
    if (refused !== null) await send({ type: 'agents_whose' });
    setFailure(refused);
    setSaving(false);
  };
  return (
    <Card title={PAGE_WORDS.whoseTitle} testId="whose-agents">
      <p className="machines-text">
        {lost ? PAGE_WORDS.whoseLost : PAGE_WORDS.whoseUnknown} {PAGE_WORDS.whoseMeans}
      </p>
      {failure !== null && (
        <p className="machines-text settings-error" role="alert">
          {failure}
        </p>
      )}
      <div className="machines-confirm-part">
        {agents.map((agent) => (
          <label key={agent.id}>
            <input
              type="checkbox"
              checked={chosen.has(agent.id)}
              disabled={saving}
              onChange={({ target }) => {
                const next = new Set(chosen);
                if (target.checked) next.add(agent.id);
                else next.delete(agent.id);
                setChosen(next);
              }}
            />
            <span className="machines-confirm-member">
              {plainText(agent.name)}
              <small>{about(agent)}</small>
            </span>
          </label>
        ))}
        <button
          type="button"
          className="settings-button"
          disabled={saving}
          onClick={() => {
            void answer();
          }}
        >
          {mine.length === 0
            ? PAGE_WORDS.whoseNone
            : mine.length === agents.length
              ? PAGE_WORDS.confirmAll
              : PAGE_WORDS.confirmChosen}
        </button>
        <small className="machines-confirm-note">{PAGE_WORDS.whoseCareful}</small>
      </div>
    </Card>
  );
}
