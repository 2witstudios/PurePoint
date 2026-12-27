// How much agents may do with the apps on a computer (HAND-5.7): the names, the sentences and how a
// rule reads. The same wherever the app shows a level; Swift's counterpart is `ComputerTrust` in
// Models/Roles.swift.
import type { ComputerTool, ComputerTrust, ShownComputerRule } from '../protocol';

export const COMPUTER_TRUSTS: readonly ComputerTrust[] = ['off', 'ask', 'full'];

export const TRUST_TITLES: Readonly<Record<ComputerTrust, string>> = {
  off: 'Off',
  ask: 'Ask me first',
  full: 'Full',
};

/** What a level means, to be read before it is chosen. `computer`: "this PC", or a machine's name. */
export function trustSentence(trust: ComputerTrust, computer: string): string {
  switch (trust) {
    case 'off':
      return `Agents can’t use the apps on ${computer}.`;
    case 'ask':
      return 'Agents ask you before they use an app or website for the first time, and before they send, delete, pay, publish or install anything.';
    case 'full':
      return 'Agents use your apps for anything, without asking you, except where your rules say otherwise.';
  }
}

/** The first tool that a level says nothing of. While there is one, the app promises none. */
export const unheldTool = (tools: readonly ComputerTool[]): ComputerTool | undefined =>
  tools.find(({ held }) => held === false) ?? tools.find(({ held }) => held === undefined);

/**
 * The tools to start once and ask. One that said no is asked again only at Off: starting it anew
 * would end what agents do with it.
 */
export const toolsToAsk = (
  trust: ComputerTrust,
  tools: readonly ComputerTool[],
): readonly ComputerTool[] =>
  tools.filter(({ held }) => held === undefined || (!held && trust === 'off'));

/** What the page says of `tool`, which no level holds. */
export const unheldNotice = ({ held }: ComputerTool): { title: string; text: string } =>
  held === false
    ? {
        title: 'This thirdhand can’t be held to a level yet',
        text: 'Your rules don’t count for it either. A newer thirdhand can be held to both.',
      }
    : {
        title: 'PurePoint couldn’t ask thirdhand whether it can be held to a level',
        text: 'Until it can, no level and no rule counts.',
      };

/** One choice on the page. `trust` is what the daemon keeps for it. */
export interface LevelChoice {
  readonly trust: ComputerTrust;
  readonly title: string;
  readonly sentence: string;
}

/** The three levels; or, while a tool can't be held to one: without it, or as it is. */
export function levelChoices(computer: string, held: boolean): readonly LevelChoice[] {
  const levels = COMPUTER_TRUSTS.map((trust) => ({
    trust,
    title: TRUST_TITLES[trust],
    sentence: trustSentence(trust, computer),
  }));
  if (held) return levels;
  const asItIs = {
    trust: 'ask' as const,
    title: 'On, as it is now',
    sentence: 'Agents use your apps. What they ask you first is up to thirdhand, not to PurePoint.',
  };
  return [...levels.filter(({ trust }) => trust === 'off'), asItIs];
}

const capitalized = (text: string): string => text.charAt(0).toUpperCase() + text.slice(1);

export interface RuleWords {
  readonly says: string;
  /** What it is about. An app or a page chose the names in it. */
  readonly title: string;
  /** For whom, until when and how often it counts. */
  readonly counts: string;
}

export function ruleWords({ kept, about, whose }: ShownComputerRule): RuleWords {
  const { answer, until, times } = kept.rule;
  const says = {
    allow: kept.said_of === undefined ? 'Allow' : 'Always',
    ask: 'Ask first',
    never: 'Never',
  }[answer];
  const counts = [capitalized(whose)];
  if (until !== undefined) {
    const when = new Date(until);
    counts.push(
      `until ${when.toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })}`,
    );
  }
  if (times !== undefined) counts.push(times === 1 ? 'once more' : `${String(times)} times more`);
  return { says, title: capitalized(about), counts: counts.join(' · ') };
}
