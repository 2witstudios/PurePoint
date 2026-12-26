// The selection → prompt flow of `CommandPaletteViewController` in
// apps/purepoint-macos/purepoint-macos/Views/CommandPalette/CommandPalettePanel.swift, without the
// AppKit views (WIN-6.6), so CommandPaletteNamingTests run headless. The palette view (WIN-7.5)
// renders `phase`, binds `name` / `prompt` to its fields and forwards Enter and Escape here.
import { createsWorktree } from './agentVariant';
import {
  type CommandPaletteItem,
  type CommandPaletteResult,
  itemId,
  showsNameField,
  showsPromptField,
  skipsPromptPhase,
} from './commandPalette';
import { FULL_ROLE, startsInRole } from './roles';

export type CommandPalettePhase =
  { readonly kind: 'selection' } | { readonly kind: 'prompt'; readonly item: CommandPaletteItem };

export class CommandPaletteFlow {
  onSelect: ((result: CommandPaletteResult) => void) | undefined;
  onDismiss: (() => void) | undefined;

  /** Name field text (a worktree's). */
  name = '';
  /** Prompt field text. */
  prompt = '';
  /** The role the agent starts in, for an item that takes one. */
  role = FULL_ROLE;

  private currentPhase: CommandPalettePhase = { kind: 'selection' };
  private draftItemId: string | null = null;

  get phase(): CommandPalettePhase {
    return this.currentPhase;
  }

  /** Whether the name field is shown. */
  get isNameFieldVisible(): boolean {
    const phase = this.currentPhase;
    return phase.kind === 'prompt' && showsNameField(phase.item);
  }

  /** Whether the prompt field is shown. */
  get isPromptFieldVisible(): boolean {
    const phase = this.currentPhase;
    return phase.kind === 'prompt' && showsPromptField(phase.item);
  }

  selectItem(item: CommandPaletteItem): void {
    if (skipsPromptPhase(item)) {
      const result = immediateResult(item);
      if (result) this.onSelect?.(result);
    } else {
      this.showPrompt(item);
    }
  }

  /** Enter in the name field. */
  enterName(): void {
    const phase = this.currentPhase;
    if (phase.kind === 'prompt' && !showsPromptField(phase.item)) {
      this.submitPrompt();
    }
    // Otherwise Enter moves focus to the prompt field, which is the view's business.
  }

  /** Enter (without Shift or Alt) in the prompt field. */
  submitPrompt(): void {
    const phase = this.currentPhase;
    if (phase.kind !== 'prompt') return;
    const item = phase.item;
    const prompt = this.prompt.trim();
    const name = this.name.trim();
    const promptOrNull = prompt === '' ? null : prompt;
    let result: CommandPaletteResult | null;
    switch (item.kind) {
      case 'builtIn':
        result = createsWorktree(item.variant)
          ? {
              kind: 'createWorktree',
              name: name === '' ? null : name,
              nested: item.variant.kind === 'childWorktree',
            }
          : {
              kind: 'spawnBuiltIn',
              variant: item.variant,
              prompt: promptOrNull,
              ...withRole(this.role),
            };
        break;
      case 'agentDef':
        result = {
          kind: 'spawnAgentDef',
          def: item.def,
          prompt: promptOrNull,
          ...withRole(this.role),
        };
        break;
      default:
        result = immediateResult(item);
    }
    if (result) this.onSelect?.(result);
  }

  handleEscape(): void {
    const phase = this.currentPhase;
    switch (phase.kind) {
      case 'selection':
        this.onDismiss?.();
        break;
      case 'prompt':
        this.currentPhase = { kind: 'selection' };
        break;
    }
  }

  private showPrompt(item: CommandPaletteItem): void {
    this.currentPhase = { kind: 'prompt', item };
    this.prepareItem(item);
  }

  /** Drafts survive going back and forth on one item and reset when switching items. */
  private prepareItem(item: CommandPaletteItem): void {
    const id = itemId(item);
    if (this.draftItemId !== id) {
      this.prompt = '';
      this.name = '';
      this.role = startsInRole(item)?.role ?? FULL_ROLE;
      this.draftItemId = id;
    }
  }
}

const withRole = (role: string) => (role === FULL_ROLE ? {} : { role });

/** The result of an item that runs without a prompt; null for built-ins, which always prompt. */
function immediateResult(item: CommandPaletteItem): CommandPaletteResult | null {
  switch (item.kind) {
    case 'agentDef':
      return {
        kind: 'spawnAgentDef',
        def: item.def,
        prompt: null,
        ...withRole(startsInRole(item)?.role ?? FULL_ROLE),
      };
    case 'swarm':
      return { kind: 'runSwarm', def: item.swarm };
    case 'files':
      return { kind: 'openFilePane', path: null };
    case 'addProject':
      return { kind: 'addProject' };
    case 'browser':
      return { kind: 'openBrowserPane' };
    case 'simulator':
      return { kind: 'openSimulatorPane' };
    case 'file':
      return { kind: 'openFilePane', path: item.file.absolutePath };
    case 'builtIn':
      return null;
  }
}
