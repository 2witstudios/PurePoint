// Port of apps/purepoint-macos/purepoint-macos/Views/Settings/SettingsSection.swift (WIN-8.11).
// About is the Mac build's (it holds the update check), so it is always present on Windows.
// Devices lists, adds and gives access to every computer, phone and tablet (C44-C46; mesh only, C47).
import type { SfSymbolName } from '../../theme/icons.ts';

export const SETTINGS_SECTIONS = [
  'general',
  'devices',
  'pointGuard',
  'agents',
  'hotkeys',
  'display',
  'about',
] as const;
export type SettingsSection = (typeof SETTINGS_SECTIONS)[number];

export const SECTION_TITLES: Record<SettingsSection, string> = {
  general: 'General',
  devices: 'Devices',
  pointGuard: 'Point Guard',
  agents: 'Agents',
  hotkeys: 'Hotkeys',
  display: 'Display',
  about: 'About',
};

export const SECTION_ICONS: Record<SettingsSection, SfSymbolName> = {
  general: 'gear',
  devices: 'laptopcomputer.and.iphone',
  pointGuard: 'terminal',
  agents: 'cpu',
  hotkeys: 'keyboard',
  display: 'paintbrush',
  about: 'info.circle',
};
