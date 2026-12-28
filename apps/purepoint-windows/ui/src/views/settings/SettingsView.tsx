// Port of apps/purepoint-macos/purepoint-macos/Views/Settings/SettingsView.swift (WIN-8.11): the
// section sidebar (with the version under it) and the selected pane. It is a dialog over the dimmed
// workspace. Escape, its close button and a click outside close it, through `app.closeSettings`.
import { useCallback, useEffect, useRef, useState } from 'react';
import { useStore } from 'zustand';
import type { AppState } from '../../state/appState.ts';
import { agentConfigStateFor } from '../../state/agentConfigState.ts';
import { type MeshFollower, sharedMeshFollower } from '../../services/meshStream.ts';
import { Icon } from '../../theme/Icon.tsx';
import {
  SECTION_ICONS,
  SECTION_TITLES,
  SETTINGS_SECTIONS,
  type SettingsSection,
} from './SettingsSection.ts';
import { SettingsAboutView, useAppVersion } from './SettingsAboutView.tsx';
import { SettingsAgentsView } from './SettingsAgentsView.tsx';
import { MachinesView } from './MachinesView.tsx';
import { SettingsComputerUseView } from './SettingsComputerUseView.tsx';
import { SettingsCommitChecksView } from './SettingsCommitChecksView.tsx';
import { SettingsDisplayView } from './SettingsDisplayView.tsx';
import { SettingsGeneralView } from './SettingsGeneralView.tsx';
import { SettingsHotkeysView } from './SettingsHotkeysView.tsx';
import { QuietScrollLayer } from '../scrollbar/QuietScroll.tsx';
import './settings.css';

export function SettingsView({
  app,
  initialSection = 'general',
  loadVersion,
  mesh = sharedMeshFollower(),
  inert = false,
}: {
  app: AppState;
  initialSection?: SettingsSection;
  loadVersion?: () => Promise<string>;
  mesh?: MeshFollower;
  /** A dialog of the shell's is above this one. */
  inert?: boolean;
}) {
  const dialog = useRef<HTMLDivElement>(null);
  const close = useCallback(() => {
    app.closeSettings();
  }, [app]);
  useEffect(() => {
    dialog.current?.focus();
  }, []);
  // Esc closes Settings wherever focus is (a saving field can drop it to the body). The hotkey
  // recorder takes its keys in the capture phase first, so Esc there only cancels the recording. A
  // dialog above this one keeps Esc to itself, even when focus has left it.
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented) return;
      if (hasDialogAbove(dialog.current)) return;
      event.stopPropagation();
      close();
    };
    window.addEventListener('keydown', onKeyDown);
    return () => {
      window.removeEventListener('keydown', onKeyDown);
    };
  }, [close]);
  // Someone is waiting to be let in, or a conflict to be settled: a dot beside Machines & devices.
  const attention = useStore(
    mesh.store,
    (state) => (state.pending ?? []).length > 0 || state.roster?.conflict != null,
  );
  // A link or a shortcut (Agents) asks for a section, open or not: shown as it arrives (adjusted
  // during render), then cleared.
  const requested = useStore(app.store, (state) => state.requestedSettingsSection);
  const [section, setSection] = useState<SettingsSection>(() => requested ?? initialSection);
  const [lastRequested, setLastRequested] = useState(requested);
  if (requested !== lastRequested) {
    setLastRequested(requested);
    if (requested !== null) setSection(requested);
  }
  useEffect(() => {
    if (requested !== null) app.clearRequestedSettingsSection();
  }, [app, requested]);
  const version = useAppVersion(loadVersion);
  const config = agentConfigStateFor(app);
  const projects = useStore(app.store, (state) => state.projects);

  return (
    <div
      className="settings-backdrop"
      onPointerDown={(event) => {
        if (event.target === event.currentTarget) close();
      }}
    >
      <div
        className="settings-view"
        data-testid="settings-view"
        inert={inert}
        role="dialog"
        aria-modal="true"
        aria-label="Settings"
        tabIndex={-1}
        ref={dialog}
      >
        <nav className="settings-sidebar" aria-label="Settings sections">
          <div className="settings-sidebar-title">Settings</div>
          {SETTINGS_SECTIONS.map((item) => (
            <button
              key={item}
              type="button"
              className="settings-sidebar-row"
              data-testid={`settings-section-${item}`}
              aria-current={section === item ? 'page' : undefined}
              onClick={() => {
                setSection(item);
              }}
            >
              <Icon name={SECTION_ICONS[item]} size={14} />
              <span>{SECTION_TITLES[item]}</span>
              {item === 'machines' && attention && (
                <span
                  className="settings-sidebar-dot"
                  role="img"
                  aria-label="Needs attention"
                  data-testid="settings-machines-attention"
                />
              )}
            </button>
          ))}
          <span className="settings-spacer" />
          <div className="settings-sidebar-version">{`PurePoint ${version}`}</div>
        </nav>
        {section === 'machines' ? (
          <MachinesView app={app} version={version} mesh={mesh} />
        ) : (
          <div className="settings-section">
            <div className="settings-header">
              <h1>{SECTION_TITLES[section]}</h1>
            </div>
            <div className="settings-content">
              <QuietScrollLayer axis="y" />
              {section === 'general' && <SettingsGeneralView app={app} />}
              {section === 'agents' && <SettingsAgentsView app={app} config={config} />}
              {section === 'computerUse' && (
                <SettingsComputerUseView projects={projects} mesh={mesh} />
              )}
              {section === 'commitChecks' && <SettingsCommitChecksView app={app} />}
              {section === 'hotkeys' && <SettingsHotkeysView />}
              {section === 'display' && <SettingsDisplayView />}
              {section === 'about' && <SettingsAboutView version={version} />}
            </div>
          </div>
        )}
        <button
          type="button"
          className="settings-close"
          data-testid="settings-close"
          aria-label="Close Settings"
          title="Close"
          onClick={close}
        >
          <Icon name="xmark" size={16} />
        </button>
      </div>
    </div>
  );
}

/** Whether another dialog the person can reach is open over `settings`. */
function hasDialogAbove(settings: HTMLElement | null): boolean {
  return [...document.querySelectorAll('[aria-modal="true"]')].some(
    (dialog) => dialog !== settings && dialog.closest('[inert]') === null,
  );
}
