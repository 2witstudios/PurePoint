// DevicesTests.swift (LANP-12/13, LANP-15): route labels, grouping and the pairing text form. The
// listener environment is tested in Rust (src-tauri/src/pointguard/service.rs); the restart and
// reachability rules in pointGuardService.test.ts.
import { describe, expect, it } from 'vitest';
import vectorsJson from '../../../../purepoint-mobile/address-rule/vectors.json?raw';
import { endpointHostClass, hostClass } from '../model/piChatDomain.ts';
import { SECTION_TITLES, SETTINGS_SECTIONS } from '../views/settings/SettingsSection.ts';
import {
  buildDeviceCatalog,
  isComputer,
  pairingJson,
  pairingText,
  routeOf,
  routeSummary,
  routesFor,
  type DeviceRoute,
} from './deviceCatalog.ts';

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
  it('testGivenEndpointsShouldLabelRoutesLikeTheBridgeAddressRule', () => {
    const cases: [string, DeviceRoute | null][] = [
      ['wss://studio.local:8787/v1', 'wifi'],
      ['wss://192.168.1.20:8787/v1', 'wifi'],
      ['wss://10.0.0.5:8787/v1', 'wifi'],
      ['wss://172.16.0.1:8787/v1', 'wifi'],
      ['wss://172.31.255.255:8787/v1', 'wifi'],
      ['wss://[fd12:3456::1]:8787/v1', 'wifi'],
      ['wss://100.64.1.2:8787/v1', 'tailscale'],
      ['wss://100.127.255.1:8787/v1', 'tailscale'],
      ['wss://[fd7a:115c:a1e0::1]:8787/v1', 'tailscale'],
      ['wss://studio.tail1234.ts.net:8787/v1', 'tailscale'],
      ['wss://172.32.0.1:8787/v1', null],
      ['wss://100.128.0.1:8787/v1', null],
      ['wss://8.8.8.8:8787/v1', null],
      ['wss://127.0.0.1:8787/v1', null],
      ['wss://169.254.1.1:8787/v1', null],
      ['wss://[fe80::1]:8787/v1', null],
      ['wss://example.com:8787/v1', null],
      ['wss://a.b.local:8787/v1', null],
      ['wss://192.168.001.1:8787/v1', null],
      ['not a url', null],
    ];
    for (const [endpoint, route] of cases) expect(routeOf(endpoint), endpoint).toBe(route);
    // A bare host is labelled too.
    expect(routeOf('192.168.1.20')).toBe('wifi');
  });

  it('testGivenSeveralEndpointsShouldListEachRouteOnceInOrder', () => {
    const endpoints = [
      'wss://studio.local:8787/v1',
      'wss://192.168.1.20:8787/v1',
      'wss://100.64.1.2:8787/v1',
    ];
    expect(routesFor(endpoints)).toEqual(['wifi', 'tailscale']);
    expect(routeSummary(endpoints)).toBe('Wi-Fi · Tailscale');
    expect(routesFor(['wss://100.64.1.2:8787/v1'])).toEqual(['tailscale']);
    expect(routeSummary([])).toBeNull();
  });

  it('testGivenMacDevicesShouldGroupComputersAndPhonesAndTablets (this PC)', () => {
    const catalog = buildDeviceCatalog({
      thisComputer: { name: 'Studio', endpoints: ['wss://studio.local:8787/v1'] },
      sshComputers: [{ id: 'ssh-1', name: 'linux-box', sshHost: 'jono@box' }],
      controllers: [
        { id: 'p1', name: 'Jono’s iPhone' },
        { id: 't1', name: 'Jono’s iPad Pro' },
      ],
    });
    expect(catalog.computers.map((entry) => entry.kind)).toEqual(['thisComputer', 'sshComputer']);
    expect(catalog.computers[0]?.routes).toEqual(['wifi']);
    expect(catalog.computers[1]?.routes).toEqual(['ssh']);
    expect(catalog.computers[1]?.detail).toBe('jono@box');
    expect(catalog.phonesAndTablets.map((entry) => entry.kind)).toEqual(['phone', 'tablet']);
    expect(catalog.computers.every((entry) => isComputer(entry.kind))).toBe(true);
    expect(catalog.phonesAndTablets.some((entry) => isComputer(entry.kind))).toBe(false);
  });

  it('testGivenPairingPayloadShouldRoundTripItsPasteForm', () => {
    const json = '{"type":"pi-mobile-pairing"}';
    expect(pairingText(json)).toBe('purepoint-pair:' + json);
    expect(pairingJson('  purepoint-pair:' + json + '\n')).toBe(json);
    // A bare QR payload is accepted as is.
    expect(pairingJson(json)).toBe(json);
  });

  it('testDevicesIsASettingsSection', () => {
    expect(SECTION_TITLES.devices).toBe('Devices');
    expect(SETTINGS_SECTIONS.find((section) => section !== 'general')).toBe('devices');
  });
});
