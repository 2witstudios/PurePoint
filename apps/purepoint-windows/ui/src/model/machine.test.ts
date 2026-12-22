// The machine status text, and connection states by value (Swift MachinesTests.swift).
import { describe, expect, it } from 'vitest';
import { connectionStatesEqual, machineStatusText } from './machine';

describe('machine status', () => {
  it('should read as the Mac sidebar does', () => {
    const running = { kind: 'connected', daemon: { kind: 'running' } } as const;
    expect(machineStatusText({ kind: 'disconnected' }, 0)).toBe('Disconnected');
    expect(machineStatusText({ kind: 'connecting' }, 0)).toBe('Connecting…');
    expect(machineStatusText({ kind: 'offline', reason: 'x' }, 2)).toBe('Offline');
    // C43: a mesh refusal's title from the shared table.
    expect(machineStatusText({ kind: 'offline', reason: 'x', label: 'studio is busy' }, 0)).toBe(
      'studio is busy',
    );
    expect(machineStatusText({ kind: 'offline', reason: 'x', waitingForNetwork: true }, 0)).toBe(
      'Waiting for network',
    );
    expect(machineStatusText(running, 0)).toBe('Connected');
    expect(machineStatusText(running, 1)).toBe('1 project');
    expect(machineStatusText(running, 3)).toBe('3 projects');
    expect(
      machineStatusText({ kind: 'connected', daemon: { kind: 'incompatible', version: 9 } }, 0),
    ).toBe('Incompatible (protocol 9)');
  });

  it('should compare connection states by value', () => {
    const running = { kind: 'connected', daemon: { kind: 'running' } } as const;
    const outdated = { kind: 'connected', daemon: { kind: 'incompatible', version: 1 } } as const;
    expect(connectionStatesEqual(running, { ...running, daemon: { kind: 'running' } })).toBe(true);
    expect(connectionStatesEqual(running, outdated)).toBe(false);
    expect(
      connectionStatesEqual(
        { kind: 'connected', daemon: { kind: 'incompatible', version: 1 } },
        { kind: 'connected', daemon: { kind: 'incompatible', version: 2 } },
      ),
    ).toBe(false);
    expect(
      connectionStatesEqual({ kind: 'offline', reason: 'a' }, { kind: 'offline', reason: 'b' }),
    ).toBe(false);
    expect(connectionStatesEqual({ kind: 'connecting' }, { kind: 'connecting' })).toBe(true);
  });
});
