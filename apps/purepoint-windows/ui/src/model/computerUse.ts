// How much agents may do with the apps on a computer (HAND-5.7): the names, the sentences and how a
// rule reads. The same wherever the app shows a level; Swift's counterpart is `ComputerTrust` in
// Models/Roles.swift.
import type { ComputerTrust, ShownComputerRule } from '../protocol';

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
