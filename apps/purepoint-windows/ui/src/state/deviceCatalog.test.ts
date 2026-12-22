// DevicesTests.swift: the shared address rule and the computers Settings › Devices lists. Phones and
// tablets are mesh devices only (C47).
import { describe, expect, it } from 'vitest';
import vectorsJson from '../../../../purepoint-mobile/address-rule/vectors.json?raw';
import { endpointHostClass, hostClass } from '../model/meshAddressRule.ts';
import { SECTION_TITLES, SETTINGS_SECTIONS } from '../views/settings/SettingsSection.ts';
import { buildDeviceCatalog } from './deviceCatalog.ts';

interface Vectors {
  accept: { host: string; class: string }[];
  reject: { host: string; why: string }[];
}

const vectors = JSON.parse(vectorsJson) as Vectors;

describe('the shared address rule', () => {
  it('accepts exactly the accepted vectors, with their class', () => {
    for (const { host, class: expected } of vectors.accept)
      expect(hostClass(host), host).toBe(expected);
  });

  it('rejects exactly the rejected vectors', () => {
    for (const { host, why } of vectors.reject)
      expect(hostClass(host), `${host} (${why})`).toBe(null);
  });

  it('judges an endpoint host as written', () => {
    expect(endpointHostClass('wss://[fd7a:115c:a1e0::1]:8787/v1')).toBe('tailnet');
    // The URL parser would rewrite `10.0.1` to 10.0.0.1.
    expect(endpointHostClass('wss://10.0.1:8787/v1')).toBe(null);
    expect(endpointHostClass('wss://:8787/v1')).toBe(null);
  });
});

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
