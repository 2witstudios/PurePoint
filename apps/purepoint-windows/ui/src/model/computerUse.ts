// How much agents may do with the apps on a computer (HAND-5.7): the names, the sentences and how a
// rule reads. The same wherever the app shows a level; Swift's counterpart is `ComputerTrust` in
// Models/Roles.swift.
import type {
  AppInUse,
  ComputerAbout,
  ComputerLevel,
  ComputerRule,
  ComputerStep,
  ComputerTool,
  ComputerTrust,
  NeverAskSince,
  RoleInfo,
  ShownComputerRule,
  ShownRoleRule,
} from '../protocol';
import { meshDay } from './meshDeviceText.ts';
import { FULL_ROLE, plainText } from './roles.ts';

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

/** "Never ask me" (HAND-5.11): the same words wherever it is shown. Swift's counterpart is `NeverAsk`. */
export const NEVER_ASK = {
  title: 'Never ask me',
  /** Beside the level, in a chat's header. */
  chip: 'Never asks',
  means:
    'Agents send, pay, publish and submit without asking you. They also let in machines, phones and admins, and approve roles.',
  confirm: 'Never Ask Me',
  /** `computer`: "this PC". */
  details: (computer: string): string =>
    `It counts at once on ${computer}, for everything a tool asks, not only for apps. “Ask first” means yes while it is on. What agents let in stays when you turn this off: Settings › Machines & devices there shows it. An agent with a role lets nobody in, and the limits of a role still count. A “Never” rule counts only where the tool says what its question is about, which an older thirdhand doesn’t. What an agent itself asks in its chat stays as it is. The audit keeps the questions it answers.`,
} as const;

/** "On since Dec 27, 2026, 6:04 PM, turned on from “Phone”." `computer`: "this PC". */
export function neverAskSince({ at, device }: NeverAskSince, computer: string): string {
  const when = new Date(at * 1000).toLocaleString(undefined, {
    dateStyle: 'medium',
    timeStyle: 'short',
  });
  return `On since ${when}, turned on from ${device === undefined ? computer : `“${plainText(device)}”`}.`;
}

/**
 * What a chat's header says: "Ask me first", "Full · Never asks" or "Never asks"; null for nothing.
 * At Off the agent doesn't have the apps, and there is nothing to say of them.
 */
export function levelHeadline(level: ComputerLevel | null, neverAsks: boolean): string | null {
  const words = [
    ...(level === null || level.trust === 'off' ? [] : [TRUST_TITLES[level.trust]]),
    ...(neverAsks ? [NEVER_ASK.chip] : []),
  ];
  return words.length === 0 ? null : words.join(' · ');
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
        text: 'Your rules don’t count for it either. A newer thirdhand can be held to both. If you just updated it, start it once: choose Check again on its page in Agents & skills › Tools. That ends what agents are doing with it.',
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
    sentence:
      'Agents use your apps. What they ask you first is up to thirdhand, not to PurePoint. Once it can be held to a level, this is Ask me first.',
  };
  return [...levels.filter(({ trust }) => trust === 'off'), asItIs];
}

const capitalized = (text: string): string => text.charAt(0).toUpperCase() + text.slice(1);

const ANSWER_WORDS = { allow: 'Allow', ask: 'Ask first', never: 'Never' } as const;

const untilWords = (until: string): string =>
  `until ${new Date(until).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })}`;

export const RULE_REPLACES =
  'If you have a rule about exactly the same already, this one replaces it.';

/** What “Save on websites” is about, below the choice. */
export const KEEP_MEANS = 'Save or create something on a web page, where other people may see it.';

/** What a step does, in a rule that the person writes. Only a tool can tell the other two. */
export const RULE_STEPS: readonly (readonly [ComputerStep, string])[] = [
  ['send', 'Send something'],
  ['delete', 'Delete something'],
  ['pay', 'Pay'],
  ['publish', 'Publish'],
  ['install', 'Install'],
  ['share', 'Share something'],
  ['upload', 'Upload files'],
  ['keep', 'Save on websites'],
  ['sign_in', 'Sign in'],
  ['change', 'Change anything'],
];

/**
 * A rule that the person writes for every agent. "Always" isn't among them: it comes from a
 * question, where the person sees what it allows. Nor is a website, while thirdhand can't hold an
 * agent to one (HAND-2.8).
 */
export interface NewRule {
  readonly answer: 'ask' | 'never';
  /** Null: using the place at all. */
  readonly what: ComputerStep | null;
  readonly place: 'anywhere' | 'app';
  /** The path of its program; empty while none is chosen. */
  readonly app: string;
}

/** "Example" of `C:\\Program Files\\Example\\Example.exe`. */
export const programName = (path: string): string =>
  (path.split(/[\\/]/).at(-1) ?? path).replace(/\.exe$/i, '');

/** As the daemon takes it; null while something is missing. */
export function newRule({ answer, what, place, app }: NewRule): ComputerRule | null {
  const step: ComputerAbout = what === null ? {} : { what };
  if (place === 'anywhere') return what === null ? null : { answer, about: step };
  return app === '' ? null : { answer, about: { ...step, app, app_name: programName(app) } };
}

export interface RuleWords {
  readonly says: string;
  /** What it is about. An app or a page chose the names in it. */
  readonly title: string;
  /** For whom, until when and how often it counts. */
  readonly counts: string;
}

export function ruleWords({ kept, about, whose }: ShownComputerRule): RuleWords {
  const { answer, until, times } = kept.rule;
  const counts = [capitalized(whose)];
  if (until !== undefined) counts.push(untilWords(until));
  if (times !== undefined) counts.push(times === 1 ? 'once more' : `${String(times)} times more`);
  return { says: ANSWER_WORDS[answer], title: capitalized(about), counts: counts.join(' · ') };
}

/** A rule in a role's file. It counts for that role, so it only says until when. */
export const roleRuleWords = ({ answer, about, until }: ShownRoleRule): RuleWords => ({
  says: ANSWER_WORDS[answer],
  title: capitalized(about),
  counts: until === undefined ? '' : capitalized(untilWords(until)),
});

/** A project on this computer, whose roles the page asks for. */
export interface RoleProject {
  readonly projectRoot: string;
  readonly projectName: string;
}

/** A role on the page, and the project it was read in, through which it is changed. */
export interface ListedRole {
  readonly key: string;
  readonly role: RoleInfo;
  readonly projectRoot: string;
  /** Where its file is, in words. */
  readonly where: string;
}

/**
 * Every role once: the person's own, by name, then the built-in ones. None at all without one of
 * their own. Full isn't listed: it is what an agent without a role has.
 */
export function listedRoles(
  answers: readonly { readonly project: RoleProject; readonly roles: readonly RoleInfo[] }[],
): readonly ListedRole[] {
  const listed = new Map<string, ListedRole>();
  for (const { project, roles } of answers) {
    for (const role of roles) {
      if (role.name === FULL_ROLE) continue;
      const inOne = role.place === 'project';
      const key = `${role.place}:${inOne ? project.projectRoot : ''}:${role.name}`;
      if (listed.has(key)) continue;
      const where = {
        built_in: 'Built in',
        machine: 'Every project',
        project: `Only in ${project.projectName}`,
      }[role.place];
      listed.set(key, { key, role, projectRoot: project.projectRoot, where });
    }
  }
  const all = [...listed.values()];
  const own = all.filter(({ role }) => role.place !== 'built_in');
  if (own.length === 0) return [];
  own.sort((a, b) => a.role.name.localeCompare(b.role.name) || a.where.localeCompare(b.where));
  return [...own, ...all.filter(({ role }) => role.place === 'built_in')];
}

/** What comes out for an agent: the stricter of its role's level and the computer's. */
export const levelThatCounts = (
  computer: ComputerTrust,
  role: ComputerTrust | undefined,
): ComputerTrust =>
  role !== undefined && COMPUTER_TRUSTS.indexOf(role) < COMPUTER_TRUSTS.indexOf(computer)
    ? role
    : computer;

/** Why an agent has its level. `computer`: "this PC". */
export const whyLevel = (
  { trust, computer: here, role }: ComputerLevel,
  computer: string,
): string =>
  role === undefined
    ? `That is the level of ${computer}.`
    : `${capitalized(computer)} allows ${TRUST_TITLES[here]}, and the role ${role} ${TRUST_TITLES[trust]}. The stricter one counts.`;

/** "Safari on this PC", for each app in use. The agent named it. */
export const appsInUse = (using: readonly AppInUse[], computer: string): string =>
  using.map(({ app, machine }) => `${plainText(app)} on ${machine ?? computer}`).join(' and ');

/** That an agent approved a role, and what the person had set. `computer`: "this PC". */
export function approvedByAgent(
  { approved, approved_by: by, role }: RoleInfo,
  computer: string,
): string | null {
  if (by === undefined || !approved) return null;
  const agent =
    by.agent_name === undefined ? 'An agent' : `The agent “${plainText(by.agent_name)}”`;
  const says = `${agent} approved it on ${meshDay(by.at)}, while “Never ask me” was on.`;
  if (by.raised_from === undefined) return says;
  const level = role?.computer?.level;
  const now = level === undefined ? `as much as ${computer} allows` : TRUST_TITLES[level];
  return `${says} You had set ${TRUST_TITLES[by.raised_from]}, now it says ${now}.`;
}

/** What stands in the way of a role, in place of what comes out for it; null for one that counts. */
export function roleTrouble({
  problem,
  approved,
  approved_before,
}: RoleInfo): { title: string; text: string; look?: string } | null {
  if (problem !== undefined) {
    return { title: 'This file can’t be used.', text: capitalized(plainText(problem)) };
  }
  if (approved) return null;
  const text = 'No agent can start in it until you approve it.';
  return approved_before === undefined
    ? { title: 'You haven’t approved it yet.', text, look: 'Look at it…' }
    : { title: 'Changed since you approved it.', text, look: 'Look at the change…' };
}
