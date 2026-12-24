// A chat's triggers as every view shows and edits them (docs/product/triggers.md): the words of a
// row (shared with Rust and Swift through crates/pu-core/tests/fixtures/triggers/rows.json), what
// Add offers, and the editor's form, which becomes the `TriggerDraft` the daemon stores. Pure.
import type {
  MessageDraft,
  PauseReason,
  Trigger,
  TriggerEvent,
  TriggerMessage,
  TriggerPause,
  TriggerRepeat,
  TriggerSpec,
  TriggerSummary,
} from '../protocol';

/** A trigger as the app writes it: its message may name a saved prompt to copy. */
export type TriggerDraft = TriggerSpec<MessageDraft>;

// MARK: - Words

const EVENT_TITLES: Readonly<Record<TriggerEvent, string>> = {
  turn_finished: 'Turn finishes',
  checks_failed: 'Checks fail',
  checks_passed: 'Checks pass',
  review: 'Review or comment',
  conflict: 'Merge conflict',
  closed: 'Merged or closed',
};

const PULL_REQUEST_EVENTS: readonly TriggerEvent[] = [
  'checks_failed',
  'checks_passed',
  'review',
  'conflict',
  'closed',
];

const SUBSCRIBED_EVENTS: readonly TriggerEvent[] = ['checks_failed', 'review', 'conflict'];

const REPEAT_TITLES: Readonly<Record<TriggerRepeat, string>> = {
  once: 'Once',
  every: 'Every time',
  until_passes: 'Until it passes',
  until_done: 'Until it’s done',
};

const PAUSE_WORDS: Readonly<Record<Exclude<PauseReason, 'limit' | 'stuck'>, string>> = {
  stopped: 'you stopped it',
  turn_failed: 'the turn failed',
  check_error: "the check couldn't start",
  delivery_uncertain: 'the message may not have arrived',
  cut_short: 'its turn was cut short',
  no_retries: 'its old trigger allowed no retries',
  comment_limit: '10 pull request updates in a row',
  github_failures: "can't read GitHub",
  github_unavailable: 'gh is missing or signed out',
  manifest_tracked: '.pu/manifest-v2.json is in Git',
  git_unreadable: "can't read Git",
};

export const eventTitle = (event: TriggerEvent): string => EVENT_TITLES[event];
export const repeatTitle = (repeat: TriggerRepeat): string => REPEAT_TITLES[repeat];
export const isLoop = (repeat: TriggerRepeat): boolean =>
  repeat === 'until_passes' || repeat === 'until_done';
export const roundsText = (rounds: number): string =>
  rounds === 1 ? '1 round' : `${String(rounds)} rounds`;

export const triggersCountText = (count: number): string =>
  count === 1 ? '1 trigger' : `${String(count)} triggers`;

// MARK: - List

export interface TriggerRow {
  readonly id: string;
  readonly title: string;
  /** One short status; null when it hasn't fired or a person switched it off. Never the message it sends. */
  readonly status: string | null;
  /** Shows Resume in place of the switch. */
  readonly paused: boolean;
  readonly on: boolean;
}

function agoText(at: number, now: number): string {
  const minutes = Math.floor((now - at) / 60_000);
  if (minutes < 1) return 'just now';
  if (minutes < 60) return `${String(minutes)} min ago`;
  const hours = Math.floor(minutes / 60);
  return hours < 24 ? `${String(hours)} h ago` : `${String(Math.floor(hours / 24))} d ago`;
}

function pauseWords({ reason, detail }: TriggerPause, limit: number): string {
  if (reason === 'stuck') return detail == null ? 'Stuck' : `Stuck: ${detail}`;
  return `Paused: ${reason === 'limit' ? `${roundsText(limit)} reached` : PAUSE_WORDS[reason]}`;
}

const pauseText = (pause: TriggerPause, limit: number): string =>
  pauseWords(pause, limit) + (pause.holds === true ? ' · those below wait for it' : '');

function statusText({ spec, enabled, round, last, paused }: Trigger, now: number): string | null {
  const { action, repeat } = spec;
  const limit = spec.limit ?? DEFAULT_LIMITS[loopFor(action.kind)];
  const command = action.kind === 'run' ? action.command.trim().split(/\s+/, 2).join(' ') : null;
  if (paused != null) return pauseText(paused, limit);
  if (enabled && isLoop(repeat) && round > 0) {
    const name = action.kind === 'send' ? action.message.prompt : command;
    const rounds = `${String(round)} of ${String(limit)}`;
    return name == null ? `Round ${rounds}` : `${name}, round ${rounds}`;
  }
  if (last == null) return null;
  const ago = agoText(last.at_ms, now);
  switch (last.outcome) {
    case 'sent':
      return ago;
    case 'done':
      return `Done ${ago}`;
    default:
      return command === null ? ago : `${command} ${last.outcome} ${ago}`;
  }
}

export function triggerRow(trigger: Trigger, now: number): TriggerRow {
  return {
    id: trigger.id,
    title: eventTitle(trigger.spec.event),
    status: statusText(trigger, now),
    paused: trigger.paused != null,
    on: trigger.enabled,
  };
}

/** What the header shows: how many are on and how many of the chat's triggers are paused. */
export type TriggerCounts = Pick<TriggerSummary, 'on' | 'paused'>;

const isOn = ({ enabled, paused }: Trigger) => enabled && paused == null;

export function triggerCounts(triggers: readonly Trigger[]): TriggerCounts {
  const paused = triggers.filter((trigger) => trigger.paused != null).length;
  const on = triggers.filter(isOn).length;
  return { on, paused };
}

/** "Triggers, 2 on, 1 paused". */
export function triggersLabel({ on, paused }: TriggerCounts): string {
  return [
    'Triggers',
    `${String(on)} on`,
    ...(paused === 0 ? [] : [`${String(paused)} paused`]),
  ].join(', ');
}

// MARK: - Add

export interface EventGroup {
  readonly title: string;
  readonly events: readonly TriggerEvent[];
}

/** The events Add offers, by group. Pull request events are listed before a pull request exists. */
export function eventGroups(pullRequest: number | null): EventGroup[] {
  const title = pullRequest === null ? 'Pull request' : `Pull request #${String(pullRequest)}`;
  return [
    { title: 'This chat', events: ['turn_finished'] },
    { title, events: PULL_REQUEST_EVENTS },
  ];
}

/** What a message draft sends: its saved prompt's name, or its text. */
const messageSummary = (message: MessageDraft): string =>
  message.prompt ?? ('text' in message ? message.text : '');

export interface PresetLine {
  readonly title: string;
  /** The command it would run on the chat's machine. */
  readonly command: string | null;
  readonly detail: string;
}

/** One trigger of a preset, as it is shown before the preset is added. */
export function presetLine({ event, action, repeat, limit }: TriggerDraft): PresetLine {
  const often = isLoop(repeat)
    ? `${repeatTitle(repeat)} · ${roundsText(limit ?? DEFAULT_LIMITS[loopFor(action.kind)])}`
    : repeatTitle(repeat);
  const title = eventTitle(event);
  if (action.kind === 'send') {
    return { title, command: null, detail: `${messageSummary(action.message)} · ${often}` };
  }
  const onFail =
    action.on_fail === undefined ? '' : `If it fails: ${messageSummary(action.on_fail)} · `;
  return { title, command: action.command, detail: onFail + often };
}

// MARK: - Editor

/** A saved prompt: its name and the variables it asks for. */
export interface PromptInfo {
  readonly name: string;
  readonly variables: readonly string[];
}

export const MIN_LIMIT = 1;
export const MAX_LIMIT = 100;
const DEFAULT_LIMITS = { until_passes: 3, until_done: 20 } as const;

/** What a new trigger says first, shared through the fixture folder's starters.json. */
const STARTER_TEXT: Readonly<Record<TriggerEvent, string>> = {
  turn_finished: 'Review your changes, then commit.',
  checks_failed: 'Fix the failing checks, then push.',
  checks_passed: 'Checks are green. Mark the pull request ready.',
  review: 'Address the new feedback, then push.',
  conflict: 'Merge the base branch and resolve the conflicts.',
  closed: 'Summarize what shipped.',
};

/** The picker's values: typed text (or just the output), the stored copy, or a saved prompt. */
export const TEXT_CHOICE = 'text';
export const KEPT_CHOICE = 'kept';
const PROMPT_CHOICE = 'prompt:';

export interface MessageForm {
  readonly choice: string;
  readonly text: string;
  /** The chosen prompt's variables as typed. */
  readonly variables: Readonly<Record<string, string>>;
  /**
   * The message already stored, when it came from a saved prompt (or, for a check, was typed
   * elsewhere). Saving it again keeps that copy: later edits to the prompt never reach the chat.
   */
  readonly kept: TriggerMessage | null;
}

export type ActionKind = 'send' | 'run';

export interface TriggerForm {
  readonly event: TriggerEvent;
  readonly kind: ActionKind;
  readonly message: MessageForm;
  readonly command: string;
  readonly onFail: MessageForm;
  readonly repeat: TriggerRepeat;
  /** Rounds before a loop gives up. */
  readonly limit: number;
  /** Set outside the app and kept as they are. */
  readonly checkOptions: { readonly expect_exit?: number; readonly timeout_secs?: number };
}

const textMessage = (text: string): MessageForm => ({
  choice: TEXT_CHOICE,
  text,
  variables: {},
  kept: null,
});

const loopFor = (kind: ActionKind) => (kind === 'run' ? 'until_passes' : 'until_done');

export function newTriggerForm(event: TriggerEvent): TriggerForm {
  return {
    event,
    kind: 'send',
    message: textMessage(STARTER_TEXT[event]),
    command: '',
    onFail: textMessage(''),
    repeat: event === 'turn_finished' ? 'until_done' : 'every',
    limit: DEFAULT_LIMITS.until_done,
    checkOptions: {},
  };
}

/** A stored message in the form: typed text, the copy a chat keeps, or a preset's saved prompt. */
function storedMessage(form: MessageForm, message: TriggerMessage | MessageDraft): MessageForm {
  if (!('text' in message)) {
    const { prompt, variables = {} } = message;
    return { ...form, choice: PROMPT_CHOICE + prompt, variables };
  }
  return message.prompt == null
    ? textMessage(message.text)
    : { ...form, choice: KEPT_CHOICE, kept: message };
}

export const triggerForm = ({ spec }: Trigger): TriggerForm => specForm(spec);

/** The form of a chat's trigger, or of one a preset holds. */
export function specForm(spec: TriggerSpec<TriggerMessage | MessageDraft>): TriggerForm {
  const { event, action, repeat } = spec;
  const form: TriggerForm = {
    ...newTriggerForm(event),
    kind: action.kind,
    repeat,
    limit: spec.limit ?? DEFAULT_LIMITS[loopFor(action.kind)],
  };
  if (action.kind === 'send') {
    return { ...form, message: storedMessage(form.message, action.message) };
  }
  const onFail = action.on_fail;
  return {
    ...form,
    command: action.command,
    onFail:
      onFail == null
        ? form.onFail
        : 'text' in onFail
          ? { ...form.onFail, choice: KEPT_CHOICE, kept: onFail }
          : storedMessage(form.onFail, onFail),
    checkOptions: {
      ...(action.expect_exit !== undefined && { expect_exit: action.expect_exit }),
      ...(action.timeout_secs !== undefined && { timeout_secs: action.timeout_secs }),
    },
  };
}

/** Whether every event Subscribe to PR events is about has a trigger that is on. */
export function followsPullRequest(triggers: readonly Trigger[]): boolean {
  return SUBSCRIBED_EVENTS.every((event) =>
    triggers.some((trigger) => trigger.spec.event === event && isOn(trigger)),
  );
}

/** Send a message or run a check; a loop stays a loop, of the other kind. */
export function withKind(form: TriggerForm, kind: ActionKind): TriggerForm {
  if (form.kind === kind) return form;
  const loop = loopFor(kind);
  return {
    ...form,
    kind,
    repeat: isLoop(form.repeat) ? loop : form.repeat,
    limit: DEFAULT_LIMITS[loop],
  };
}

/** Only the choices that make sense for the event and action. */
export function repeatChoices({ event, kind }: TriggerForm): TriggerRepeat[] {
  return event === 'turn_finished' ? ['once', 'every', loopFor(kind)] : ['once', 'every'];
}

export interface PromptOption {
  readonly value: string;
  readonly title: string;
}

/** The message picker: `textTitle` first, then the stored copy, then the saved prompts. */
export function promptOptions(
  { kept, choice }: MessageForm,
  prompts: readonly PromptInfo[],
  textTitle: string,
): PromptOption[] {
  const names = new Set(prompts.map((prompt) => prompt.name));
  // The prompt a preset names stays its choice, listed here or not.
  if (choice.startsWith(PROMPT_CHOICE)) names.add(choice.slice(PROMPT_CHOICE.length));
  if (kept?.prompt != null) names.delete(kept.prompt);
  return [
    { value: TEXT_CHOICE, title: textTitle },
    ...(kept === null ? [] : [{ value: KEPT_CHOICE, title: kept.prompt ?? 'Custom message' }]),
    ...[...names].map((name) => ({ value: PROMPT_CHOICE + name, title: name })),
  ];
}

/** The variables the chosen saved prompt asks for. */
export function promptVariables(
  { choice, variables }: MessageForm,
  prompts: readonly PromptInfo[],
): readonly string[] {
  if (!choice.startsWith(PROMPT_CHOICE)) return [];
  return (
    prompts.find((prompt) => PROMPT_CHOICE + prompt.name === choice)?.variables ??
    Object.keys(variables)
  );
}

/** The message to store; null when only the output is sent. */
function messageDraft(form: MessageForm, prompts: readonly PromptInfo[]): MessageDraft | null {
  if (form.choice === KEPT_CHOICE) return form.kept;
  if (form.choice === TEXT_CHOICE) {
    const text = form.text.trim();
    return text === '' ? null : { text };
  }
  return {
    prompt: form.choice.slice(PROMPT_CHOICE.length),
    variables: Object.fromEntries(
      promptVariables(form, prompts).map((name) => [name, form.variables[name] ?? '']),
    ),
  };
}

/** The form as the daemon stores it; null while something it needs is missing. */
export function triggerDraft(
  form: TriggerForm,
  prompts: readonly PromptInfo[],
): TriggerDraft | null {
  const { event, repeat } = form;
  const used = form.kind === 'send' ? form.message : form.onFail;
  const complete = promptVariables(used, prompts).every(
    (name) => (used.variables[name] ?? '').trim() !== '',
  );
  if (!complete) return null;
  const message = messageDraft(used, prompts);
  const often = isLoop(repeat) ? { repeat, limit: form.limit } : { repeat };
  if (form.kind === 'send') {
    return message === null ? null : { event, action: { kind: 'send', message }, ...often };
  }
  const command = form.command.trim();
  if (command === '') return null;
  return {
    event,
    action: {
      kind: 'run',
      command,
      ...form.checkOptions,
      ...(message !== null && { on_fail: message }),
    },
    ...often,
  };
}
