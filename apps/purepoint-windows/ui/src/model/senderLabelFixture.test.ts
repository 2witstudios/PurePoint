// The shared sender-label table (docs/reference/fixtures/sender-labels), which the macOS/iPad
// Swift tests (SenderLabelFixtureTests) load too.

import { describe, expect, it } from 'vitest';
import fixtureText from '../../../../../docs/reference/fixtures/sender-labels/sender-labels.json?raw';
import type { Sender } from '../protocol';
import { meshPeerMachines, queuedSenderLabel, senderLabel } from './conversation.ts';

interface SenderLabelCase {
  readonly name: string;
  readonly sender: Sender | null;
  readonly label: string | null;
  readonly queuedLabel: string;
}

const fixture = JSON.parse(fixtureText) as {
  roster: Record<string, string>;
  cases: SenderLabelCase[];
};
const roster = new Map(Object.entries(fixture.roster));

describe('sender labels (docs/reference/fixtures/sender-labels)', () => {
  it('has cases', () => {
    expect(fixture.cases.length).toBeGreaterThan(0);
  });

  for (const fixtureCase of fixture.cases) {
    it(fixtureCase.name, () => {
      expect({
        label: senderLabel(fixtureCase.sender, roster) ?? null,
        queuedLabel: queuedSenderLabel(fixtureCase.sender, roster),
      }).toEqual({ label: fixtureCase.label, queuedLabel: fixtureCase.queuedLabel });
    });
  }

  it('given no roster, should label a mesh peer by its member ID', () => {
    expect(senderLabel({ source: 'mesh_peer', machine: 'm-studio-0001' })).toBe(
      'from m-studio-0001',
    );
  });

  it('given messages from mesh peers, should list each computer once, sorted', () => {
    expect(
      meshPeerMachines([
        { source: 'mesh_peer', machine: 'm-b' },
        { source: 'ui' },
        undefined,
        { source: 'mesh_peer', machine: 'm-a' },
        { source: 'mesh_peer', machine: 'm-b' },
        { source: 'mesh_peer' },
      ]),
    ).toEqual(['m-a', 'm-b']);
  });
});
