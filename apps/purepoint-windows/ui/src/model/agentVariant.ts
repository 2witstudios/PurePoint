// Port of apps/purepoint-macos/purepoint-macos/Models/AgentVariant.swift (WIN-6.6).
//
// The Mac keeps the agents added in Settings › Agents in a mutable static that
// `AgentConfigState` updates; here the caller passes them to `allVariants` explicitly.
import type { SfSymbolName } from '../theme/icons';
import { knownAgentName } from './agentChatSession.ts';

export type AgentVariantKind = 'agent' | 'terminal' | 'worktree' | 'childWorktree';

export interface AgentVariant {
  readonly id: string;
  readonly displayName: string;
  /** SF Symbol name; the view maps it to a Lucide icon (DEC-13). */
  readonly icon: SfSymbolName;
  readonly subtitle: string;
  readonly promptPlaceholder: string;
  readonly kind: AgentVariantKind;
}

export const CLAUDE: AgentVariant = {
  id: 'claude',
  displayName: 'Claude',
  icon: 'circle.fill',
  subtitle: 'AI coding agent',
  promptPlaceholder: 'Enter prompt...',
  kind: 'agent',
};

export const CODEX: AgentVariant = {
  id: 'codex',
  displayName: 'Codex',
  icon: 'diamond',
  subtitle: 'OpenAI coding CLI',
  promptPlaceholder: 'Enter prompt...',
  kind: 'agent',
};

export const OPENCODE: AgentVariant = {
  id: 'opencode',
  displayName: 'OpenCode',
  icon: 'diamond',
  subtitle: 'Open-source agent',
  promptPlaceholder: 'Enter prompt...',
  kind: 'agent',
};

export const TERMINAL: AgentVariant = {
  id: 'terminal',
  displayName: 'Terminal',
  icon: 'terminal',
  subtitle: 'Shell session',
  promptPlaceholder: 'Enter initial command (optional)...',
  kind: 'terminal',
};

/** The id matches Claude's: it is passed to the daemon as the agent type to spawn. */
export const WORKTREE: AgentVariant = {
  id: 'claude',
  displayName: 'Worktree',
  icon: 'arrow.triangle.branch',
  subtitle: 'Isolated branch',
  promptPlaceholder: 'Enter prompt...',
  kind: 'worktree',
};

/**
 * A child of the selected worktree. The palette offers it only while a worktree is selected; like
 * `WORKTREE` it creates a checkout and never spawns, so its id is never sent.
 */
export const CHILD_WORKTREE: AgentVariant = {
  id: 'claude',
  displayName: 'Child Worktree',
  icon: 'arrow.triangle.branch',
  subtitle: 'Child of the selected worktree',
  promptPlaceholder: 'Enter prompt...',
  kind: 'childWorktree',
};

/** Swift `AgentVariant.createsWorktree`: the item creates a worktree instead of launching into the selected one. */
export const createsWorktree = (variant: AgentVariant): boolean =>
  variant.kind === 'worktree' || variant.kind === 'childWorktree';

/** A known agent, or one the user added: its type is its name, and it runs `command`. */
export function addedAgentVariant(name: string, command: string): AgentVariant {
  return {
    id: name,
    displayName: knownAgentName(name) ?? name,
    icon: 'chevron.left.forwardslash.chevron.right',
    subtitle: command,
    promptPlaceholder: 'Enter prompt...',
    kind: 'agent',
  };
}

/** Built-in agents, then the user's added agents, then Terminal. */
export function allVariants(addedAgents: readonly AgentVariant[] = []): AgentVariant[] {
  return [CLAUDE, CODEX, OPENCODE, ...addedAgents, TERMINAL];
}

/**
 * Both worktree actions. `Worktree` always creates at the project level; `Child Worktree` needs a
 * selected worktree, so `buildItems` offers it only with one.
 */
export function variantsWithWorktree(addedAgents: readonly AgentVariant[] = []): AgentVariant[] {
  return [...allVariants(addedAgents), WORKTREE, CHILD_WORKTREE];
}
