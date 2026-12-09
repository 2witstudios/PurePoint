// Port of apps/purepoint-macos/purepoint-macos/Views/Settings/SettingsView.swift (WIN-8.11): the
// section sidebar (with the version under it) and the selected pane. ContentView shows it in the
// Settings overlay (Swift `appState.showSettings`).
import { useEffect, useState } from 'react';
import { useStore } from 'zustand';
import type { AppState } from '../../state/appState.ts';
import { agentConfigStateFor } from '../../state/agentConfigState.ts';
import { Icon } from '../../theme/Icon.tsx';
import {
  SECTION_ICONS,
  SECTION_TITLES,
  SETTINGS_SECTIONS,
  type SettingsSection,
} from './SettingsSection.ts';
import { SettingsAboutView, useAppVersion } from './SettingsAboutView.tsx';
import { SettingsAgentsView } from './SettingsAgentsView.tsx';
import { SettingsDevicesView } from './SettingsDevicesView.tsx';
import { SettingsDisplayView } from './SettingsDisplayView.tsx';
import { SettingsGeneralView } from './SettingsGeneralView.tsx';
import { SettingsHotkeysView } from './SettingsHotkeysView.tsx';
import { SettingsPointGuardView } from './SettingsPointGuardView.tsx';
import { pointGuardSessionFor } from '../../state/pointGuardSession.ts';
import { QuietScrollLayer } from '../scrollbar/QuietScroll.tsx';
import './settings.css';

export function SettingsView({
  app,
  initialSection = 'general',
  loadVersion,
}: {
  app: AppState;
  initialSection?: SettingsSection;
  loadVersion?: () => Promise<string>;
}) {
  // Links such as Point Guard's Open Devices ask for a section, open or not: shown as it
  // arrives (adjusted during render), then cleared.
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
  const openDevices = () => {
    setSection('devices');
  };

  return (
    <div className="settings-view" data-testid="settings-view">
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
          </button>
        ))}
        <span className="settings-spacer" />
        <div className="settings-sidebar-version">{`v${version}`}</div>
      </nav>
      <div className="settings-content">
        <QuietScrollLayer axis="y" />
        {section === 'general' && <SettingsGeneralView app={app} />}
        {section === 'devices' && (
          <SettingsDevicesView
            app={app}
            service={pointGuardSessionFor(app).service}
            chat={pointGuardSessionFor(app).chat}
          />
        )}
        {section === 'pointGuard' && (
          <SettingsPointGuardView
            config={config}
            service={pointGuardSessionFor(app).service}
            chat={pointGuardSessionFor(app).chat}
            onOpenDevices={openDevices}
          />
        )}
        {section === 'agents' && <SettingsAgentsView app={app} config={config} />}
        {section === 'hotkeys' && <SettingsHotkeysView />}
        {section === 'display' && <SettingsDisplayView />}
        {section === 'about' && <SettingsAboutView version={version} />}
      </div>
    </div>
  );
}
