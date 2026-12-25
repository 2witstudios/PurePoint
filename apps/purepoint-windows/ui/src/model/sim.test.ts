import { describe, expect, it } from 'vitest';
import type { SimInfo } from '../protocol';
import {
  asRotation,
  canDriveSims,
  controlLabel,
  drawPlan,
  driverText,
  fitScreen,
  screenFraction,
  scrollInput,
  simControls,
  simCover,
  simKeyInput,
  simTabTitle,
  sortSims,
  streamSize,
  supportNotes,
  touchInput,
  uprightSize,
} from './sim';

function sim(overrides: Partial<SimInfo> = {}): SimInfo {
  return {
    sim_id: 'S1',
    name: 'iPhone 17',
    platform: 'ios',
    os_version: '26.3',
    power: 'on',
    driver: 'agent',
    buttons: ['home', 'app_switcher'],
    appearance: 'light',
    ...overrides,
  };
}

const keys = { altKey: false, ctrlKey: false, metaKey: false, shiftKey: false };

describe('simTabTitle', () => {
  it('names the simulator, or says Simulator while choosing', () => {
    expect(simTabTitle('Pixel 9')).toBe('Pixel 9');
    expect(simTabTitle(null)).toBe('Simulator');
  });
});

describe('geometry', () => {
  it('turns a sideways picture upright', () => {
    expect(uprightSize({ width: 1170, height: 2532 }, 90)).toEqual({ width: 2532, height: 1170 });
    expect(uprightSize({ width: 1170, height: 2532 }, 180)).toEqual({ width: 1170, height: 2532 });
    expect(asRotation(-90)).toBe(270);
    expect(asRotation(450)).toBe(90);
  });

  it('letterboxes a tall screen in a wide pane, centred', () => {
    expect(fitScreen({ width: 800, height: 400 }, { width: 100, height: 200 })).toEqual({
      x: 300,
      y: 0,
      width: 200,
      height: 400,
    });
  });

  it('maps a click to a fraction of the upright screen, through the letterbox', () => {
    const rect = fitScreen({ width: 800, height: 400 }, { width: 100, height: 200 });
    expect(screenFraction(400, 100, rect, false)).toEqual({ x: 0.5, y: 0.25 });
    // The bars beside the screen are not the screen.
    expect(screenFraction(100, 100, rect, false)).toBeNull();
    // A drag that leaves it slides along the edge.
    expect(screenFraction(100, 500, rect, true)).toEqual({ x: 0, y: 1 });
  });

  it('maps a landscape simulator the same way once its picture is upright', () => {
    // Portrait pixels turned 90° clockwise: a wide screen, letterboxed above and below.
    const screen = uprightSize({ width: 100, height: 200 }, 90);
    const rect = fitScreen({ width: 400, height: 400 }, screen);
    expect(rect).toEqual({ x: 0, y: 100, width: 400, height: 200 });
    expect(screenFraction(300, 150, rect, false)).toEqual({ x: 0.75, y: 0.25 });
  });

  it('draws a turned picture with its sides swapped about the screen centre', () => {
    const plan = drawPlan({ x: 0, y: 100, width: 400, height: 200 }, 90);
    expect(plan).toEqual({ cx: 200, cy: 200, radians: Math.PI / 2, width: 200, height: 400 });
  });

  it('asks for the drawn screen in physical pixels, or the whole pane before its shape is known', () => {
    expect(streamSize({ width: 800, height: 400 }, { width: 100, height: 200 }, 2)).toEqual({
      width: 400,
      height: 800,
    });
    expect(streamSize({ width: 300, height: 500 }, null, 1.5)).toEqual({ width: 450, height: 750 });
    expect(streamSize({ width: 0, height: 500 }, null, 1)).toBeNull();
  });
});

describe('input', () => {
  const rect = { x: 0, y: 0, width: 200, height: 400 };

  it('pinches with a second finger mirrored through the centre', () => {
    expect(touchInput('begin', { x: 0.25, y: 0.5 }, true)).toEqual({
      kind: 'touch',
      phase: 'begin',
      x: 0.25,
      y: 0.5,
      x2: 0.75,
      y2: 0.5,
    });
    expect(touchInput('end', { x: 0.25, y: 0.5 }, false)).toEqual({
      kind: 'touch',
      phase: 'end',
      x: 0.25,
      y: 0.5,
    });
  });

  it('scrolls in fractions of the screen, lines as 40 px', () => {
    expect(scrollInput({ x: 0.5, y: 0.5 }, { deltaX: 0, deltaY: 100, deltaMode: 0 }, rect)).toEqual(
      { kind: 'scroll', x: 0.5, y: 0.5, dx: 0, dy: 0.25 },
    );
    expect(scrollInput({ x: 0.5, y: 0.5 }, { deltaX: 1, deltaY: 0, deltaMode: 1 }, rect)).toEqual({
      kind: 'scroll',
      x: 0.5,
      y: 0.5,
      dx: 0.2,
      dy: 0,
    });
    expect(scrollInput({ x: 0, y: 0 }, { deltaX: 0, deltaY: 0, deltaMode: 0 }, rect)).toBeNull();
  });

  it('sends keys by their place, modifiers included, and pastes on Ctrl+V', () => {
    expect(simKeyInput({ ...keys, key: 'a', code: 'KeyA' }, true)).toEqual({
      kind: 'send',
      event: { kind: 'key', action: 'down', code: 'KeyA' },
    });
    expect(
      simKeyInput({ ...keys, shiftKey: true, key: 'Shift', code: 'ShiftLeft' }, false),
    ).toEqual({ kind: 'send', event: { kind: 'key', action: 'up', code: 'ShiftLeft' } });
    expect(simKeyInput({ ...keys, ctrlKey: true, key: 'v', code: 'KeyV' }, true)).toEqual({
      kind: 'paste',
    });
    expect(
      simKeyInput({ ...keys, ctrlKey: true, shiftKey: true, key: 'V', code: 'KeyV' }, true),
    ).toEqual({ kind: 'paste' });
    expect(simKeyInput({ ...keys, key: 'Unidentified', code: '' }, true)).toEqual({
      kind: 'ignore',
    });
  });
});

describe('header', () => {
  it('shows the buttons the simulator has, Back first on Android', () => {
    const android = sim({ platform: 'android', buttons: ['home', 'back', 'app_switcher'] });
    expect(simControls(android).map(controlLabel)).toEqual([
      'Back',
      'Home',
      'App Switcher',
      'Rotate',
      'Dark Appearance',
      'Screenshot',
      'Record',
    ]);
  });

  it('offers Stop Recording while recording, and nothing while off', () => {
    expect(simControls(sim({ recording: true })).map(controlLabel)).toContain('Stop Recording');
    expect(simControls(sim({ power: 'off' }))).toEqual([]);
    expect(simControls(null)).toEqual([]);
  });

  it('says who is driving', () => {
    const names = (id: string) => (id === 'ag-1' ? 'builder' : null);
    expect(driverText(sim({ driver: 'human' }), names)).toBe('You are driving');
    expect(driverText(sim({ claim: { agent_id: 'ag-1' } }), names)).toBe('builder is driving');
    expect(driverText(sim({ claim: { agent_id: 'ag-9' } }), names)).toBe('ag-9 is driving');
    expect(driverText(sim({ claim: {} }), names)).toBe('An agent of another project is driving');
    expect(driverText(sim(), names)).toBe('No agent is using it');
  });
});

describe('simCover', () => {
  it('shows progress while starting, with the first-use download text', () => {
    const booting = sim({
      power: 'booting',
      progress: { message: 'Downloading simulator support (first use only)', percent: 40 },
    });
    expect(simCover({ kind: 'live' }, booting, false)).toEqual({
      kind: 'progress',
      message: 'Downloading simulator support (first use only)',
      percent: 40,
    });
  });

  it('offers Start when off, with its problem when there is one', () => {
    expect(simCover({ kind: 'live' }, sim({ power: 'off' }), false)).toEqual({
      kind: 'off',
      message: 'iPhone 17 is off.',
    });
    const stopped = sim({
      power: 'off',
      problem: { code: 'SIM_STOPPED', message: 'The simulator quit.' },
    });
    expect(simCover({ kind: 'live' }, stopped, true)).toEqual({
      kind: 'off',
      message: 'The simulator quit.',
    });
  });

  it('shows the picture once on with a frame, and keeps it while reconnecting', () => {
    expect(simCover({ kind: 'live' }, sim(), true)).toEqual({ kind: 'none' });
    expect(simCover({ kind: 'connecting' }, sim(), true)).toEqual({ kind: 'none' });
    expect(simCover({ kind: 'connecting' }, null, false)).toEqual({ kind: 'connecting' });
  });

  it('offers Choose Another for a simulator that is gone, not for one the machine cannot run', () => {
    expect(
      simCover({ kind: 'failed', code: 'SIM_NOT_FOUND', message: 'Gone' }, null, false),
    ).toEqual({ kind: 'ended', message: 'Gone', retry: true, choose: true });
    expect(
      simCover({ kind: 'failed', code: 'SIM_UNAVAILABLE', message: 'No Xcode' }, null, false),
    ).toEqual({ kind: 'ended', message: 'No Xcode', retry: true, choose: false });
  });
});

describe('picking', () => {
  it('says iOS runs on a Mac for a Windows project, and passes on other reasons', () => {
    expect(
      supportNotes(
        [
          { platform: 'ios', available: false, reason: 'iOS simulators need macOS' },
          {
            platform: 'android',
            available: false,
            reason: 'No Android SDK. Install Android Studio.',
          },
        ],
        true,
      ),
    ).toEqual([
      'iOS simulators run only on a Mac. Open this project on a Mac in your mesh to use one.',
      'No Android SDK. Install Android Studio.',
    ]);
    expect(
      supportNotes([{ platform: 'ios', available: false, reason: 'Install Xcode.' }], false),
    ).toEqual(['Install Xcode.']);
  });

  it('lists running simulators first, then PurePoint’s own, then by name', () => {
    const sims = [
      sim({ sim_id: 'a', name: 'B phone', power: 'off' }),
      sim({ sim_id: 'b', name: 'A phone', power: 'off' }),
      sim({ sim_id: 'c', name: 'Mine', power: 'off', made_by_purepoint: true }),
      sim({ sim_id: 'd', name: 'Z on', power: 'on' }),
    ];
    expect(sortSims(sims).map((s) => s.sim_id)).toEqual(['d', 'c', 'b', 'a']);
  });
});

describe('canDriveSims', () => {
  it('lets a View grant watch but not drive, and a Control grant drive in its projects', () => {
    expect(canDriveSims(null, 'p-1')).toBe(true);
    expect(canDriveSims({ all: true, ops: [] }, 'p-1')).toBe(true);
    expect(canDriveSims({ all: false, ops: [{ op: 'sim_attach' }] }, 'p-1')).toBe(false);
    expect(canDriveSims({ all: false, ops: [{ op: 'sim', projects: ['p-1'] }] }, 'p-1')).toBe(true);
    expect(canDriveSims({ all: false, ops: [{ op: 'sim', projects: ['p-2'] }] }, 'p-1')).toBe(
      false,
    );
  });
});
