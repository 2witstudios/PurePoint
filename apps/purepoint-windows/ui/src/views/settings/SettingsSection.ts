// Port of apps/purepoint-macos/purepoint-macos/Views/Settings/SettingsSection.swift (WIN-8.11).
// About is the Mac build's (it holds the update check), so it is always present on Windows.
// Machines & devices lists, adds and gives access to every machine, phone and tablet (V5); Agents
// includes the hub's skills, prompts, swarms and trigger presets; Commit checks is per project.
import type { SfSymbolName } from '../../theme/icons.ts';

export const SETTINGS_SECTIONS = [
  'general',
  'machines',
  'agents',
  'commitChecks',
  'hotkeys',
  'display',
  'about',
] as const;
export type SettingsSection = (typeof SETTINGS_SECTIONS)[number];

export const SECTION_TITLES: Record<SettingsSection, string> = {
  general: 'General',
  machines: 'Machines & devices',
  agents: 'Agents',
  commitChecks: 'Commit checks',
  hotkeys: 'Hotkeys',
  display: 'Display',
  about: 'About',
};

export const SECTION_ICONS: Record<SettingsSection, SfSymbolName> = {
  general: 'gear',
  machines: 'laptopcomputer.and.iphone',
  agents: 'cpu',
  commitChecks: 'checkmark.shield',
  hotkeys: 'keyboard',
  display: 'paintbrush',
  about: 'info.circle',
};
