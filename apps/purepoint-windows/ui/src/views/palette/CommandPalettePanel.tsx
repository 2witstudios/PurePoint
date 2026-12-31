// Port of apps/purepoint-macos/purepoint-macos/Views/CommandPalette/CommandPalettePanel.swift
// (WIN-7.5): the floating command palette. A 500px rounded panel over the window, centred and
// 60px above the middle at its full height (keeping its top edge as it resizes), that lists the
// built-in variants, agent definitions, swarms and files, filters them as you type, and walks
// the selection → prompt flow (model/commandPaletteFlow.ts) before handing back a
// `CommandPaletteResult`. A mouse-down outside it dismisses it.
//
// Differences from Swift:
// - The panel is an overlay in the window (`CommandPaletteHost`, rendered by ContentView) rather
//   than a child `NSPanel`; the vibrancy material is the theme's menu background.
// - The panel sizes to its content in CSS (header 57px, 44px rows, 8px bottom inset, at most
//   380px) instead of `resizePanelHeight`; the prompt field grows from 60px to 120px.
// - With an empty query the list never shows file rows, including right after the items load
//   (Swift's `setItems` shows them all until the first keystroke).
import {
  type KeyboardEvent,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import {
  type CommandPaletteItem,
  type CommandPaletteResult,
  displayName,
  itemId,
  itemStartsAtLocation,
  promptPlaceholder,
  skipsPromptPhase,
} from '../../model/commandPalette.ts';
import {
  type SpawnLocationChoice,
  blockedReason,
  isSpawnLocationEnabled,
  locationNote,
  spawnLocationTitle,
} from '../../model/locationPicker.ts';
import { CommandPaletteFlow, type CommandPalettePhase } from '../../model/commandPaletteFlow.ts';
import { type RoleSource, roleNote, rolesAreOffered, startsInRole } from '../../model/roles.ts';
import { normalizeWorktreeName } from '../../model/worktreeName.ts';
import { Icon } from '../../theme/Icon.tsx';
import { CommandPaletteRowView, paletteRowId } from './CommandPaletteRowView.tsx';
import { PaletteRole, useRoles } from './PaletteRole.tsx';
import { filterPaletteItems, paletteIcon } from './paletteFilter.ts';
import { chooseLocation, cycleLocation, dismissPalette, usePaletteStore } from './paletteStore.ts';
import './palette.css';

export const PROMPT_HINT = 'Enter to submit · Shift+Enter for newline';
const PROMPT_MIN_HEIGHT = 60;
const PROMPT_MAX_HEIGHT = 120;

export interface CommandPalettePanelProps {
  items: readonly CommandPaletteItem[];
  scopeLabel?: string;
  initialItem?: CommandPaletteItem | null;
  /** Which computer a new agent or worktree starts on (MESH-FOUNDATION); null for no choice. */
  location?: SpawnLocationChoice | null;
  /** The roles an agent can start in there; null for no choice. */
  roles?: ((location: SpawnLocationChoice | null) => RoleSource) | null;
  onSelect: (result: CommandPaletteResult) => void;
  onDismiss: () => void;
}

/** Renders the presented palette, if any (Swift `CommandPalettePanel.current`). */
export function CommandPaletteHost() {
  const presentation = usePaletteStore((state) => state.presentation);
  if (presentation === null) return null;
  return (
    <CommandPalettePanel
      key={presentation.id}
      items={presentation.items}
      initialItem={presentation.initialItem}
      location={presentation.location}
      roles={presentation.roles}
      {...(presentation.scopeLabel === undefined ? {} : { scopeLabel: presentation.scopeLabel })}
      onSelect={presentation.onSelect}
      onDismiss={dismissPalette}
    />
  );
}

export function CommandPalettePanel({
  items,
  initialItem = null,
  scopeLabel,
  location = null,
  roles: rolesAt = null,
  onSelect,
  onDismiss,
}: CommandPalettePanelProps) {
  // A presentation's handlers are fixed, so the first render's are kept.
  const [flow] = useState(() => createFlow(onSelect, onDismiss));
  const [view, setView] = useState(() => flowView(flow));

  const [query, setQuery] = useState('');
  const [selectedIndex, setSelectedIndex] = useState(() =>
    filterPaletteItems(items, '').length > 0 ? 0 : -1,
  );
  const filtered = filterPaletteItems(items, query);
  const idPrefix = useId();

  const searchRef = useRef<HTMLInputElement>(null);
  const nameRef = useRef<HTMLInputElement>(null);
  const promptRef = useRef<HTMLTextAreaElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  const phase = view.phase;
  const phaseKey = phase.kind === 'selection' ? 'selection' : `${phase.kind}:${itemId(phase.item)}`;

  /** The picked item, or the highlighted one. */
  const current = phase.kind === 'selection' ? (filtered[selectedIndex] ?? null) : phase.item;
  /** The Location both steps show, unless what was picked doesn't start there (a Child Worktree). */
  const shownLocation =
    phase.kind === 'selection' || itemStartsAtLocation(phase.item) ? location : null;
  const note =
    shownLocation === null
      ? null
      : locationNote(
          shownLocation,
          current === null
            ? null
            : { name: displayName(current), startsAtLocation: itemStartsAtLocation(current) },
        );
  /** Whether `item` can't start now: the Location's computer can't be used. The note says why. */
  const isBlocked = (item: CommandPaletteItem): boolean =>
    location !== null && itemStartsAtLocation(item) && blockedReason(location) !== null;
  // Read again for each computer: a project's own roles are files in its checkout.
  const starts = phase.kind === 'selection' ? null : startsInRole(phase.item);
  const takesRole = starts !== null;
  const placeId = location?.selectedId ?? null;
  const roleSource = useMemo(
    () => (takesRole ? (rolesAt?.(location) ?? null) : null),
    // The Location's reasons and warnings change without its computer.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [takesRole, rolesAt, placeId],
  );
  const { roles: found, reload } = useRoles(roleSource);
  const roles =
    found !== null && starts !== null && rolesAreOffered(found, starts.role, view.role)
      ? found
      : null;
  /** The person just approved a role: once that is read, they go on typing. */
  const approved = useRef(false);
  const roleSays =
    starts === null || roles === null
      ? null
      : roleNote(
          view.role,
          roles.find((role) => role.name === view.role),
          starts.agent,
        );
  const blocked =
    phase.kind !== 'selection' && (isBlocked(phase.item) || roleSays?.blocks === true);

  /** Runs a flow transition, then shows its result; back in selection the list starts over. */
  const run = (step: () => void) => {
    const before = flow.phase.kind;
    step();
    if (flow.phase.kind === 'selection' && before !== 'selection') {
      setQuery('');
      setSelectedIndex(filterPaletteItems(items, '').length > 0 ? 0 : -1);
    }
    setView(flowView(flow));
  };

  // `show(initialItem:)` selects the item right after the palette appears.
  const initialSelected = useRef(false);
  useEffect(() => {
    if (initialSelected.current || initialItem === null) return;
    initialSelected.current = true;
    run(() => {
      flow.selectItem(initialItem);
    });
    // Once, on mount.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Focus follows the phase; on close it goes back where it was.
  const [previousFocus] = useState(() =>
    document.activeElement instanceof HTMLElement ? document.activeElement : null,
  );
  useEffect(
    () => () => {
      if (previousFocus?.isConnected === true) previousFocus.focus();
    },
    [previousFocus],
  );
  const focusField = () => {
    if (phase.kind === 'selection') searchRef.current?.focus();
    else if (view.nameVisible) nameRef.current?.focus();
    else promptRef.current?.focus();
  };
  useLayoutEffect(() => {
    focusField();
    // Only a phase change moves focus.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [phaseKey]);

  const awaitsApproval = roleSays?.awaitsApproval === true;
  useLayoutEffect(() => {
    if (awaitsApproval || !approved.current) return;
    approved.current = false;
    focusField();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [awaitsApproval]);

  // Keep the highlighted row on screen (Swift `scrollRowToVisible`).
  useLayoutEffect(() => {
    if (selectedIndex < 0) return;
    const row = listRef.current?.children[selectedIndex];
    if (row instanceof HTMLElement) row.scrollIntoView({ block: 'nearest' });
  }, [selectedIndex]);

  const chooseRow = (index: number) => {
    const item = filtered[index];
    if (item === undefined || (skipsPromptPhase(item) && isBlocked(item))) return;
    run(() => {
      flow.selectItem(item);
    });
  };

  const onSearchKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.nativeEvent.isComposing) return;
    switch (event.key) {
      case 'ArrowUp':
        event.preventDefault();
        if (selectedIndex > 0) setSelectedIndex(selectedIndex - 1);
        return;
      case 'ArrowDown':
        event.preventDefault();
        if (selectedIndex < filtered.length - 1) setSelectedIndex(selectedIndex + 1);
        return;
      case 'Enter':
        event.preventDefault();
        if (selectedIndex >= 0) chooseRow(selectedIndex);
        return;
      case 'Escape':
        event.preventDefault();
        event.stopPropagation();
        run(() => {
          flow.handleEscape();
        });
        return;
    }
  };

  const onNameKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.nativeEvent.isComposing) return;
    switch (event.key) {
      case 'Enter':
        event.preventDefault();
        if (flow.phase.kind === 'prompt' && flow.isPromptFieldVisible) {
          promptRef.current?.focus();
        } else if (!blocked) {
          run(() => {
            flow.enterName();
          });
        }
        return;
      case 'Tab':
        event.preventDefault();
        if (flow.isPromptFieldVisible) promptRef.current?.focus();
        return;
      case 'Escape':
        event.preventDefault();
        event.stopPropagation();
        run(() => {
          flow.handleEscape();
        });
        return;
    }
  };

  const onPromptKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (event.nativeEvent.isComposing) return;
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      run(() => {
        flow.handleEscape();
      });
      return;
    }
    if (event.key !== 'Enter') return;
    if (event.shiftKey) return; // The textarea inserts the newline.
    event.preventDefault();
    if (event.altKey) {
      // Swift inserts a newline for Option+Enter too; a textarea does not on its own.
      const field = event.currentTarget;
      const { selectionStart, selectionEnd, value } = field;
      field.value = `${value.slice(0, selectionStart)}\n${value.slice(selectionEnd)}`;
      field.selectionStart = field.selectionEnd = selectionStart + 1;
      setFlowText(flow, 'prompt', field.value);
      fitPrompt(field);
      setView(flowView(flow));
      return;
    }
    if (blocked) return;
    run(() => {
      flow.submitPrompt();
    });
  };

  const header =
    phase.kind === 'selection' ? null : (
      <div className="palette-item-header" data-testid="palette-item-header">
        <Icon name={paletteIcon(phase.item)} size={18} />
        <span className="palette-item-title">{displayName(phase.item)}</span>
      </div>
    );

  const slug = normalizeWorktreeName(view.name);
  const nameNote = slug === '' ? ' ' : `pu/${slug}`;

  return (
    <div
      className="palette-backdrop"
      data-testid="palette-backdrop"
      onPointerDown={(event) => {
        if (event.target !== event.currentTarget) return;
        // Swift's mouse-down monitor swallows the click that dismisses the panel.
        event.preventDefault();
        onDismiss();
      }}
    >
      <div
        className="palette-panel"
        role="dialog"
        aria-modal="true"
        aria-label="Command Palette"
        data-testid="command-palette"
        data-phase={phase.kind}
        onKeyDownCapture={(event) => {
          // Ctrl+Tab and Ctrl+Shift+Tab step through the Location's computers from any field.
          if (event.key !== 'Tab' || !event.ctrlKey || shownLocation === null) return;
          event.preventDefault();
          event.stopPropagation();
          cycleLocation(event.shiftKey ? -1 : 1);
        }}
      >
        {scopeLabel !== undefined && <div className="palette-scope">{scopeLabel}</div>}
        {shownLocation !== null && (
          <LocationRow location={shownLocation} note={note} onChosen={focusField} />
        )}
        {phase.kind === 'selection' ? (
          <>
            <input
              ref={searchRef}
              className="palette-search"
              type="text"
              role="combobox"
              aria-label="Filter"
              aria-expanded="true"
              aria-controls={`${idPrefix}-list`}
              aria-activedescendant={
                selectedIndex >= 0 ? paletteRowId(idPrefix, selectedIndex) : undefined
              }
              placeholder="Type to filter..."
              autoComplete="off"
              spellCheck={false}
              value={query}
              onChange={(event) => {
                const next = event.target.value;
                setQuery(next);
                setSelectedIndex(filterPaletteItems(items, next).length > 0 ? 0 : -1);
              }}
              onKeyDown={onSearchKeyDown}
            />
            <div className="palette-separator" />
            <div
              ref={listRef}
              id={`${idPrefix}-list`}
              className="palette-list"
              role="listbox"
              aria-label="Items"
            >
              {filtered.map((item, index) => (
                <CommandPaletteRowView
                  key={itemId(item)}
                  item={item}
                  index={index}
                  idPrefix={idPrefix}
                  isHighlighted={index === selectedIndex}
                  onHighlight={() => {
                    setSelectedIndex(index);
                  }}
                  onChoose={() => {
                    setSelectedIndex(index);
                    chooseRow(index);
                  }}
                />
              ))}
            </div>
          </>
        ) : (
          <div className="palette-item-phase">
            {header}
            {view.nameVisible && (
              <div className="palette-name">
                <label className="palette-name-label" htmlFor={`${idPrefix}-name`}>
                  Name
                </label>
                <input
                  ref={nameRef}
                  id={`${idPrefix}-name`}
                  className="palette-name-field"
                  type="text"
                  autoComplete="off"
                  spellCheck={false}
                  placeholder="e.g., fix-auth-bug"
                  value={view.name}
                  onChange={(event) => {
                    setFlowText(flow, 'name', event.target.value);
                    setView(flowView(flow));
                  }}
                  onKeyDown={onNameKeyDown}
                />
                <span className="palette-name-note" data-testid="palette-name-note">
                  {nameNote}
                </span>
              </div>
            )}
            {roleSource !== null && roles !== null && starts !== null && (
              <PaletteRole
                source={roleSource}
                roles={roles}
                agent={starts.agent}
                value={view.role}
                onChange={(role) => {
                  setFlowText(flow, 'role', role);
                  setView(flowView(flow));
                }}
                onApproved={() => {
                  approved.current = true;
                  reload();
                }}
              />
            )}
            {/* Hidden, not cleared: what there is to approve comes first, and needs the room. */}
            {view.promptVisible && roleSays?.awaitsApproval !== true && (
              <>
                <textarea
                  ref={promptRef}
                  className="palette-prompt"
                  aria-label="Prompt"
                  placeholder={promptPlaceholder(phase.item)}
                  spellCheck={false}
                  value={view.prompt}
                  onChange={(event) => {
                    setFlowText(flow, 'prompt', event.target.value);
                    fitPrompt(event.target);
                    setView(flowView(flow));
                  }}
                  onKeyDown={onPromptKeyDown}
                />
                <span className="palette-prompt-hint">{PROMPT_HINT}</span>
              </>
            )}
          </div>
        )}
      </div>
    </div>
  );
}

/**
 * "Location <computer> Ctrl+Tab" across the top of both steps (MESH-FOUNDATION), over a line that
 * says why nothing can start there or where the item goes instead.
 */
function LocationRow({
  location,
  note,
  onChosen,
}: {
  location: SpawnLocationChoice;
  note: string | null;
  /** Chosen with the mouse: typing goes back to the palette's field. */
  onChosen: () => void;
}) {
  const id = useId();
  const byMouse = useRef(false);
  const chosen = location.options.find((option) => option.id === location.selectedId);
  return (
    <div className="palette-location">
      <div className="palette-location-row">
        <label htmlFor={id}>Location</label>
        <select
          id={id}
          data-testid="palette-location"
          title={chosen?.warning ?? 'Where this starts. Ctrl+Tab to change'}
          value={location.selectedId ?? ''}
          onPointerDown={() => {
            byMouse.current = true;
          }}
          onKeyDown={() => {
            byMouse.current = false;
          }}
          onChange={(event) => {
            chooseLocation(event.target.value);
            if (byMouse.current) onChosen();
          }}
        >
          {location.options.map((option) => (
            <option
              key={option.id}
              value={option.id}
              disabled={!isSpawnLocationEnabled(option)}
              title={option.warning ?? undefined}
            >
              {/* The chosen one by name alone: the note under it says why it can't be used. */}
              {option.id === location.selectedId ? option.name : spawnLocationTitle(option)}
            </option>
          ))}
        </select>
        <span className="palette-location-key">Ctrl+Tab</span>
      </div>
      {note !== null && (
        <div className="palette-location-note" role="status">
          {note}
        </div>
      )}
    </div>
  );
}

/** Swift `adjustPromptHeight`: the field grows with its text from 60px to 120px. */
function fitPrompt(field: HTMLTextAreaElement): void {
  field.style.height = `${String(PROMPT_MIN_HEIGHT)}px`;
  const height = Math.min(Math.max(field.scrollHeight + 4, PROMPT_MIN_HEIGHT), PROMPT_MAX_HEIGHT);
  field.style.height = `${String(height)}px`;
}

function createFlow(
  onSelect: (result: CommandPaletteResult) => void,
  onDismiss: () => void,
): CommandPaletteFlow {
  const flow = new CommandPaletteFlow();
  flow.onSelect = onSelect;
  flow.onDismiss = onDismiss;
  return flow;
}

/** What the view renders of the flow, copied after each change so render reads only state. */
interface FlowView {
  readonly phase: CommandPalettePhase;
  readonly name: string;
  readonly prompt: string;
  readonly role: string;
  readonly nameVisible: boolean;
  readonly promptVisible: boolean;
}

function flowView(flow: CommandPaletteFlow): FlowView {
  return {
    phase: flow.phase,
    name: flow.name,
    prompt: flow.prompt,
    role: flow.role,
    nameVisible: flow.isNameFieldVisible,
    promptVisible: flow.isPromptFieldVisible,
  };
}

/** The field texts the view binds; the flow owns them, as the Mac's view controller does. */
function setFlowText(
  flow: CommandPaletteFlow,
  field: 'name' | 'prompt' | 'role',
  value: string,
): void {
  flow[field] = value;
}
