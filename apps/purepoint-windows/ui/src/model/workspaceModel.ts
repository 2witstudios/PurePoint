// Port of apps/purepoint-macos/purepoint-macos/Models/WorkspaceModel.swift (WIN-6.1).
//
// The sidebar's view models for one project's manifest. They are plain immutable data, compared
// structurally (`structurallyEqual`), so a snapshot that changes any field, including a nested
// agent rename, reaches the sidebar, and an unchanged one does not.

import type {
  AgentEntry,
  AgentStatus,
  SignalSnapshot,
  SpawnPlacement,
  TriggerSummary,
  WorktreeStatus,
} from '../protocol';
import {
  type AgentSignalPresentation,
  UNKNOWN_SIGNAL_PRESENTATION,
  signalPresentation,
} from './agentSignalSnapshot.ts';

export interface AgentModel {
  readonly id: string;
  readonly name: string;
  readonly agentType: string;
  readonly status: AgentStatus;
  readonly prompt: string;
  readonly startedAt: string;
  readonly sessionId: string | null;
  readonly suspended: boolean;
  readonly command: string | null;
  readonly signal: SignalSnapshot | null;
  /** The tab this agent was spawned for, if any. */
  readonly placement: SpawnPlacement | null;
  /**
   * The daemon drives this agent over a structured protocol: it has a conversation to render and
   * no terminal to attach.
   */
  readonly isChat: boolean;
  /**
   * How its process ended, once it has: 0 is done, another code failed, none broken. The daemon
   * reports all three as `broken`.
   */
  readonly exitCode: number | null;
  /** How many of its triggers are on and paused; null for a terminal. */
  readonly triggers: TriggerSummary | null;
  /** What it may do, by name; null when it may do everything. */
  readonly role: string | null;
}

export interface WorktreeModel {
  readonly id: string;
  readonly name: string;
  readonly path: string;
  readonly branch: string;
  readonly status: WorktreeStatus;
  readonly agents: readonly AgentModel[];
  readonly baseBranch: string | null;
  readonly parentWorktreeId: string | null;
}

type Defaulted<T, K extends keyof T> = Omit<T, K> & Partial<Pick<T, K>>;

export type AgentModelInit = Defaulted<
  AgentModel,
  | 'sessionId'
  | 'suspended'
  | 'command'
  | 'signal'
  | 'placement'
  | 'isChat'
  | 'exitCode'
  | 'triggers'
  | 'role'
>;

export type WorktreeModelInit = Defaulted<WorktreeModel, 'baseBranch' | 'parentWorktreeId'>;

/** Swift's memberwise `AgentModel.init`, with the same defaults. */
export function makeAgentModel(init: AgentModelInit): AgentModel {
  return {
    id: init.id,
    name: init.name,
    agentType: init.agentType,
    status: init.status,
    prompt: init.prompt,
    startedAt: init.startedAt,
    sessionId: init.sessionId ?? null,
    suspended: init.suspended ?? false,
    command: init.command ?? null,
    signal: init.signal ?? null,
    placement: init.placement ?? null,
    isChat: init.isChat ?? false,
    exitCode: init.exitCode ?? null,
    triggers: init.triggers ?? null,
    role: init.role ?? null,
  };
}

export function makeWorktreeModel(init: WorktreeModelInit): WorktreeModel {
  return {
    ...init,
    baseBranch: init.baseBranch ?? null,
    parentWorktreeId: init.parentWorktreeId ?? null,
  };
}

/**
 * A manifest agent entry as the adapter accepts it: the generated `AgentEntry`, except that
 * `prompt` and `suspended` may be missing, as Swift's decoder allows (older manifests).
 */
export type AgentEntryInput = Omit<AgentEntry, 'prompt' | 'suspended'> & {
  readonly prompt?: string | null;
  readonly suspended?: boolean;
};

/** Swift's `AgentModel.init(from: AgentEntry)`; without its prompt, as `rootAgentModels`. */
export function agentModelFromEntry(entry: AgentEntryInput): AgentModel {
  return makeAgentModel({
    id: entry.id,
    name: entry.name,
    agentType: entry.agentType,
    status: entry.status,
    prompt: '',
    startedAt: entry.startedAt,
    sessionId: entry.sessionId ?? null,
    suspended: entry.suspended ?? false,
    command: entry.command ?? null,
    signal: entry.signal ?? null,
    placement: entry.placement ?? null,
    isChat: entry.mode === 'chat',
    exitCode: entry.exitCode ?? null,
    triggers: entry.triggerSummary ?? null,
    role: entry.role ?? null,
  });
}

export function agentDisplayName(agent: AgentModel): string {
  return agent.name === '' ? agent.id : agent.name;
}

/** Whether the agent's process is alive (Swift `AgentStatus.isAlive`, over the daemon's two states). */
export function isAgentAlive(agent: AgentModel): boolean {
  return agent.status === 'running';
}

/** Its process ended with exit code 0: done, not broken. */
export function isAgentDone(agent: AgentModel): boolean {
  return !isAgentAlive(agent) && agent.exitCode === 0;
}

/**
 * Swift `AgentModel.signalPresentation(available:now:)` (WIN-7.7): unknown when the project cannot
 * be reached, Suspended for a suspended agent, otherwise its signal's presentation while the
 * process is alive.
 */
export function agentSignalPresentation(
  agent: AgentModel,
  available = true,
  nowMs: number = Date.now(),
): AgentSignalPresentation {
  if (!available) return UNKNOWN_SIGNAL_PRESENTATION;
  if (agent.suspended) {
    return { label: 'Suspended', eventId: null, needsAttention: false, detail: '' };
  }
  if (agent.signal === null) return UNKNOWN_SIGNAL_PRESENTATION;
  return signalPresentation(agent.signal, agent.id, {
    sessionId: agent.sessionId,
    available: isAgentAlive(agent),
    nowMs,
  });
}

/**
 * Deep equality over plain data (objects, arrays, primitives), as Swift's synthesized `==`.
 * Object key order does not matter; a key whose value is `undefined` counts as absent.
 */
export function structurallyEqual(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  if (typeof a !== 'object' || typeof b !== 'object' || a === null || b === null) return false;
  if (Array.isArray(a) !== Array.isArray(b)) return false;
  if (Array.isArray(a) && Array.isArray(b)) {
    return a.length === b.length && a.every((item, index) => structurallyEqual(item, b[index]));
  }
  const left = a as Record<string, unknown>;
  const right = b as Record<string, unknown>;
  const keys = new Set([...Object.keys(left), ...Object.keys(right)]);
  for (const key of keys) {
    if (!structurallyEqual(left[key], right[key])) return false;
  }
  return true;
}
