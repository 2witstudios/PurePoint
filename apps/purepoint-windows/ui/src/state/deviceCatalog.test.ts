// DevicesTests.swift: the computers Settings › Devices lists. Phones and
// tablets are mesh devices only (C47).
import { describe, expect, it } from 'vitest';
import { SECTION_TITLES, SETTINGS_SECTIONS } from '../views/settings/SettingsSection.ts';
import { buildDeviceCatalog } from './deviceCatalog.ts';

describe('DevicesTests', () => {
  it('testGivenThisPCAndSSHComputersShouldListThemAsComputers', () => {
    const catalog = buildDeviceCatalog({
      thisComputer: { name: 'Studio' },
      sshComputers: [{ id: 'ssh-1', name: 'linux-box', sshHost: 'jono@box' }],
    });
    expect(catalog.computers.map((entry) => entry.kind)).toEqual(['thisComputer', 'sshComputer']);
    expect(catalog.computers[0]?.routes).toEqual([]);
    expect(catalog.computers[1]?.routes).toEqual(['ssh']);
    expect(catalog.computers[1]?.detail).toBe('jono@box');
  });

  it('testDevicesIsASettingsSection', () => {
    expect(SECTION_TITLES.devices).toBe('Devices');
    expect(SETTINGS_SECTIONS.find((section) => section !== 'general')).toBe('devices');
  });
});
