// What a chat's header shows of the apps on the computer (HAND-5.7): how much its agent may do with
// them, and which it is using now. The daemon answers once that changed. Swift's counterpart is
// AgentChatComputer.swift.
import { useEffect, useState } from 'react';
import type { AppInUse, ComputerLevel, Response } from '../protocol';
import type { DaemonRequester } from '../services/daemonConnection.ts';

export interface ChatComputer {
  /** Null while no level can be promised. */
  readonly level: ComputerLevel | null;
  readonly using: readonly AppInUse[];
  /** Nothing on the computer asks the person, whatever the level. */
  readonly neverAsks: boolean;
}

const NOTHING: ChatComputer = { level: null, using: [], neverAsks: false };
/** After a lost connection. */
const AGAIN_MS = 5000;
/** A step takes a moment and the next one follows: the line stays between them. */
const STAYS_MS = 4000;

const later = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

/** Tells `show` until `isOver`, or until the daemon says that this isn't for who asks. */
async function follow(
  client: DaemonRequester,
  agentId: string,
  show: (now: ChatComputer) => void,
  isOver: () => boolean,
): Promise<void> {
  let after: string | undefined;
  while (!isOver()) {
    const answer: Response | null = await client
      .send({ type: 'conversation_computer', agent_id: agentId, ...(after && { after }) })
      .catch(() => null);
    if (isOver()) return;
    if (answer === null) {
      show(NOTHING);
      after = undefined;
      await later(AGAIN_MS);
    } else if (answer.type === 'conversation_computer') {
      after = answer.revision;
      show({
        level: answer.level ?? null,
        using: answer.using,
        neverAsks: answer.never_ask,
      });
    } else {
      show(NOTHING);
      return;
    }
  }
}

/** `client` null: nothing is asked. */
export function useChatComputer(client: DaemonRequester | null, agentId: string): ChatComputer {
  const [now, setNow] = useState<{ of: string; is: ChatComputer }>({ of: agentId, is: NOTHING });
  useEffect(() => {
    if (client === null) return;
    let over = false;
    let clearing: ReturnType<typeof setTimeout> | undefined;
    const show = (is: ChatComputer) => {
      clearTimeout(clearing);
      if (is.using.length > 0 || is.level === null) {
        setNow({ of: agentId, is });
        return;
      }
      setNow((before) => ({ of: agentId, is: { ...is, using: before.is.using } }));
      clearing = setTimeout(() => {
        setNow({ of: agentId, is });
      }, STAYS_MS);
    };
    void follow(client, agentId, show, () => over);
    return () => {
      over = true;
      clearTimeout(clearing);
    };
  }, [client, agentId]);
  return client === null || now.of !== agentId ? NOTHING : now.is;
}
