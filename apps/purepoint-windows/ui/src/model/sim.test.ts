// The simulator pane's pure half; cases mirror purepoint-macosTests/SimulatorInputTests.swift and
// SimulatorPaneTests.swift where the rules are shared.
import { describe, expect, it } from 'vitest';
import type { SimElement, SimInfo, SimInputEvent, SimOp } from '../protocol';
import pickCases from '../../../../../docs/reference/fixtures/sim-pick-text.json';
import {
  SimTouchTracker,
  asRotation,
  canDriveSims,
  canDoShortcut,
  droppedApp,
  TEXT_SIZES,
  chooseChat,
  draftAdding,
  locationFrom,
  moreButtons,
  pickedCard,
  pickChatText,
  pickedText,
  controlShortcut,
  linkToOpen,
  simShortcut,
  controlIcon,
  controlLabel,
  drawPlan,
  driverText,
  fitScreen,
  joinSimOps,
  screenFraction,
  scrollInput,
  simControls,
  simCover,
  simDetail,
  simKeyPress,
  simTabTitle,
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
const down = (code: string): SimInputEvent => ({ kind: 'key', action: 'down', code });
const up = (code: string): SimInputEvent => ({ kind: 'key', action: 'up', code });
const at = (x: number, y = 0.5) => ({ x, y });

describe('names', () => {
  it('names the simulator, or says Simulator while choosing', () => {
    expect(simTabTitle('Pixel 9')).toBe('Pixel 9');
    expect(simTabTitle(null)).toBe('Simulator');
  });

  it('describes a picker row: system, state, and who uses it or that PurePoint made it', () => {
    const names = (id: string) => (id === 'ag-1' ? 'builder' : null);
    expect(simDetail(sim({ claim: { agent_id: 'ag-1' } }), names)).toBe(
      'iOS 26.3 · On · Used by builder',
    );
    expect(simDetail(sim({ power: 'off', made_by_purepoint: true }), names)).toBe(
      'iOS 26.3 · Made by PurePoint',
    );
    expect(simDetail(sim({ power: 'booting', claim: {} }), names)).toBe(
      'iOS 26.3 · Starting · Used by an agent',
    );
  });
});

describe('geometry', () => {
  it('turns a sideways picture upright', () => {
    expect(uprightSize({ width: 1170, height: 2532 }, 90)).toEqual({ width: 2532, height: 1170 });
    expect(uprightSize({ width: 1170, height: 2532 }, 180)).toEqual({ width: 1170, height: 2532 });
    expect(asRotation(-90)).toBe(270);
    expect(asRotation(450)).toBe(90);
  });

  it('maps points on a letterboxed picture only, and clamps a finger already down', () => {
    const picture = fitScreen({ width: 1000, height: 400 }, { width: 200, height: 400 });
    expect(picture).toEqual({ x: 400, y: 0, width: 200, height: 400 });
    expect(screenFraction(500, 100, picture, false)).toEqual({ x: 0.5, y: 0.25 });
    expect(screenFraction(399, 100, picture, false)).toBeNull();
    expect(screenFraction(0, 900, picture, true)).toEqual({ x: 0, y: 1 });
    expect(screenFraction(1, 1, { x: 0, y: 0, width: 0, height: 0 }, true)).toBeNull();
  });

  it('maps a landscape simulator the same way once its picture is upright', () => {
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
    expect(streamSize({ width: 1000, height: 400 }, { width: 400, height: 800 }, 2)).toEqual({
      width: 400,
      height: 800,
    });
    expect(streamSize({ width: 300, height: 500 }, null, 1.5)).toEqual({ width: 450, height: 750 });
    expect(streamSize({ width: 0, height: 500 }, null, 1)).toBeNull();
  });
});

describe('pointer input', () => {
  const rect = { x: 0, y: 0, width: 200, height: 400 };

  it('pinches with Alt by mirroring the finger through the centre', () => {
    expect(touchInput('begin', at(0.25), true)).toEqual({
      kind: 'touch',
      phase: 'begin',
      x: 0.25,
      y: 0.5,
      x2: 0.75,
      y2: 0.5,
    });
    expect(touchInput('end', at(0.25), false)).toEqual({
      kind: 'touch',
      phase: 'end',
      x: 0.25,
      y: 0.5,
    });
  });

  it('scrolls in fractions of the screen, lines as 40 px', () => {
    expect(scrollInput(at(0.5), { deltaX: 0, deltaY: 100, deltaMode: 0 }, rect)).toEqual({
      kind: 'scroll',
      x: 0.5,
      y: 0.5,
      dx: 0,
      dy: 0.25,
    });
    expect(scrollInput(at(0.5), { deltaX: 1, deltaY: 0, deltaMode: 1 }, rect)).toEqual({
      kind: 'scroll',
      x: 0.5,
      y: 0.5,
      dx: 0.2,
      dy: 0,
    });
    expect(scrollInput(at(0), { deltaX: 0, deltaY: 0, deltaMode: 0 }, rect)).toBeNull();
  });
});

describe('SimTouchTracker', () => {
  const a = at(0.25, 0.25);
  const b = at(0.75, 0.75);
  const c = at(0.5, 0.5);

  it('makes a quick tap whole, and begins a held finger after the wait', () => {
    const tap = new SimTouchTracker();
    expect(tap.began(1, a)).toEqual([]);
    expect(tap.waiting).toBe(true);
    expect(tap.ended(1, a)).toEqual([touchInput('begin', a, false), touchInput('end', a, false)]);
    expect(tap.waiting).toBe(false);

    const held = new SimTouchTracker();
    held.began(1, a);
    expect(held.flush()).toEqual([touchInput('begin', a, false)]);
    expect(held.flush()).toEqual([]);
    expect(held.moved(new Map([[1, b]]))).toEqual([touchInput('move', b, false)]);
    expect(held.ended(1, b)).toEqual([touchInput('end', b, false)]);
  });

  it('begins a drag where the finger landed, and a tremor is not a drag', () => {
    const tracker = new SimTouchTracker();
    tracker.began(1, a);
    expect(tracker.moved(new Map([[1, at(0.255, 0.25)]]))).toEqual([]);
    expect(tracker.moved(new Map([[1, c]]))).toEqual([
      touchInput('begin', a, false),
      touchInput('move', c, false),
    ]);
  });

  it('pinches with two fingers, and the last one lifting adds no tap', () => {
    const tracker = new SimTouchTracker();
    tracker.began(1, a);
    expect(tracker.began(2, b)).toEqual([
      { kind: 'touch', phase: 'begin', x: a.x, y: a.y, x2: b.x, y2: b.y },
    ]);
    expect(tracker.moved(new Map([[2, c]]))).toEqual([
      { kind: 'touch', phase: 'move', x: a.x, y: a.y, x2: c.x, y2: c.y },
    ]);
    expect(tracker.ended(1, a)).toEqual([
      { kind: 'touch', phase: 'end', x: a.x, y: a.y, x2: c.x, y2: c.y },
    ]);
    expect(tracker.moved(new Map([[2, b]]))).toEqual([]);
    expect(tracker.ended(2, b)).toEqual([]);
    expect(tracker.flush()).toEqual([]);
    tracker.began(3, c);
    expect(tracker.ended(3, c)).toEqual([
      touchInput('begin', c, false),
      touchInput('end', c, false),
    ]);
  });

  it('ends the first gesture before a late second finger begins its own', () => {
    const tracker = new SimTouchTracker();
    tracker.began(1, a);
    tracker.flush();
    expect(tracker.began(2, b)).toEqual([
      touchInput('end', a, false),
      { kind: 'touch', phase: 'begin', x: a.x, y: a.y, x2: b.x, y2: b.y },
    ]);
    expect(tracker.cancelled()).toEqual([
      { kind: 'touch', phase: 'end', x: a.x, y: a.y, x2: b.x, y2: b.y },
    ]);
    expect(tracker.cancelled()).toEqual([]);
  });
});

describe('simKeyPress', () => {
  it('sends a key by its place when this layout agrees, as text otherwise', () => {
    expect(simKeyPress({ ...keys, key: 'a', code: 'KeyA' }, true, 'ios')).toEqual({
      kind: 'send',
      events: [down('KeyA'), up('KeyA')],
    });
    expect(simKeyPress({ ...keys, shiftKey: true, key: 'A', code: 'KeyA' }, true, 'ios')).toEqual({
      kind: 'send',
      events: [down('ShiftLeft'), down('KeyA'), up('KeyA'), up('ShiftLeft')],
    });
    // AZERTY's A sits where a US keyboard has Q.
    expect(simKeyPress({ ...keys, key: 'a', code: 'KeyQ' }, true, 'ios')).toEqual({
      kind: 'send',
      events: [{ kind: 'text', text: 'a' }],
    });
    // AltGr types its character.
    expect(
      simKeyPress({ ...keys, ctrlKey: true, altKey: true, key: '€', code: 'KeyE' }, true, 'ios'),
    ).toEqual({ kind: 'send', events: [{ kind: 'text', text: '€' }] });
    expect(simKeyPress({ ...keys, key: 'Enter', code: 'Enter' }, true, 'ios')).toEqual({
      kind: 'send',
      events: [down('Enter'), up('Enter')],
    });
    expect(simKeyPress({ ...keys, key: 'ArrowUp', code: 'ArrowUp' }, true, 'android')).toEqual({
      kind: 'send',
      events: [down('ArrowUp'), up('ArrowUp')],
    });
  });

  it('sends each press whole on key-down, and nothing for a lone modifier or a key-up', () => {
    expect(simKeyPress({ ...keys, key: 'a', code: 'KeyA' }, false, 'ios')).toEqual({
      kind: 'ignore',
    });
    expect(
      simKeyPress({ ...keys, shiftKey: true, key: 'Shift', code: 'ShiftLeft' }, true, 'ios'),
    ).toEqual({ kind: 'ignore' });
    expect(simKeyPress({ ...keys, key: 'Unidentified', code: '' }, true, 'ios')).toEqual({
      kind: 'ignore',
    });
  });

  it('sends nothing for a dead or composing key, and the character it composes as text', () => {
    expect(simKeyPress({ ...keys, key: 'Dead', code: 'BracketLeft' }, true, 'ios')).toEqual({
      kind: 'ignore',
    });
    expect(simKeyPress({ ...keys, key: 'Process', code: 'KeyN' }, true, 'ios')).toEqual({
      kind: 'ignore',
    });
    expect(
      simKeyPress({ ...keys, key: 'n', code: 'KeyN', isComposing: true }, true, 'android'),
    ).toEqual({ kind: 'ignore' });
    // The press after a dead key types the composed character.
    expect(simKeyPress({ ...keys, key: 'é', code: 'KeyE' }, true, 'ios')).toEqual({
      kind: 'send',
      events: [{ kind: 'text', text: 'é' }],
    });
  });

  it('edits text with Ctrl+A/C/X/Z as Command on iOS and Control on Android; Ctrl+V pastes', () => {
    const copy = { ...keys, ctrlKey: true, key: 'c', code: 'KeyC' };
    expect(simKeyPress(copy, true, 'ios')).toEqual({
      kind: 'send',
      events: [down('MetaLeft'), down('KeyC'), up('KeyC'), up('MetaLeft')],
    });
    expect(simKeyPress(copy, true, 'android')).toEqual({
      kind: 'send',
      events: [down('ControlLeft'), down('KeyC'), up('KeyC'), up('ControlLeft')],
    });
    expect(simKeyPress({ ...keys, ctrlKey: true, key: 'v', code: 'KeyV' }, true, 'ios')).toEqual({
      kind: 'paste',
    });
    // Matched by the letter typed, not the key's place: AZERTY's Ctrl+A sits on US Q, and
    // the key on US A types Q there, which is the app's.
    expect(simKeyPress({ ...keys, ctrlKey: true, key: 'a', code: 'KeyQ' }, true, 'ios')).toEqual({
      kind: 'send',
      events: [down('MetaLeft'), down('KeyA'), up('KeyA'), up('MetaLeft')],
    });
    expect(simKeyPress({ ...keys, ctrlKey: true, key: 'q', code: 'KeyA' }, true, 'ios')).toEqual({
      kind: 'ignore',
    });
    expect(
      simKeyPress(
        { ...keys, ctrlKey: true, shiftKey: true, key: 'Z', code: 'KeyW' },
        true,
        'android',
      ),
    ).toEqual({
      kind: 'send',
      events: [
        down('ControlLeft'),
        down('ShiftLeft'),
        down('KeyZ'),
        up('KeyZ'),
        up('ShiftLeft'),
        up('ControlLeft'),
      ],
    });
    // Ctrl+V pastes by the letter too.
    expect(simKeyPress({ ...keys, ctrlKey: true, key: 'v', code: 'KeyB' }, true, 'ios')).toEqual({
      kind: 'paste',
    });
    // Other chords are the app's.
    expect(simKeyPress({ ...keys, ctrlKey: true, key: 't', code: 'KeyT' }, true, 'ios')).toEqual({
      kind: 'ignore',
    });
  });
});

describe('joinSimOps', () => {
  const move = (x: number, second = false): SimOp => ({
    action: 'input',
    event: second
      ? { kind: 'touch', phase: 'move', x, y: 0.5, x2: 0.7, y2: 0.5 }
      : { kind: 'touch', phase: 'move', x, y: 0.5 },
  });

  it('joins waiting ops only where nothing is lost', () => {
    expect(joinSimOps(move(0.1), move(0.3))).toEqual(move(0.3));
    expect(
      joinSimOps(move(0.1), {
        action: 'input',
        event: { kind: 'touch', phase: 'end', x: 0.3, y: 0.5 },
      }),
    ).toBeNull();
    expect(joinSimOps(move(0.1), move(0.3, true))).toBeNull();
    expect(
      joinSimOps(
        { action: 'input', event: { kind: 'scroll', x: 0.2, y: 0.5, dx: 0.25, dy: -0.25 } },
        { action: 'input', event: { kind: 'scroll', x: 0.3, y: 0.5, dx: 0.25, dy: 0.5 } },
      ),
    ).toEqual({ action: 'input', event: { kind: 'scroll', x: 0.3, y: 0.5, dx: 0.5, dy: 0.25 } });
    expect(
      joinSimOps(
        { action: 'resize', width: 1, height: 1 },
        { action: 'resize', width: 2, height: 2 },
      ),
    ).toEqual({ action: 'resize', width: 2, height: 2 });
    expect(
      joinSimOps(
        { action: 'input', event: { kind: 'key', action: 'down', code: 'KeyA' } },
        { action: 'input', event: { kind: 'key', action: 'down', code: 'KeyA' } },
      ),
    ).toBeNull();
    expect(joinSimOps({ action: 'frame_ack', seq: 1 }, { action: 'frame_ack', seq: 2 })).toBeNull();
  });
});

describe('header', () => {
  it('shows the buttons the simulator has, Back first, then the tools, Lock last', () => {
    const android = sim({
      platform: 'android',
      buttons: ['home', 'back', 'app_switcher', 'lock'],
    });
    expect(simControls(android).map(controlLabel)).toEqual([
      'Back',
      'Home',
      'App Switcher',
      'Rotate',
      'Switch to Dark',
      'Take Screenshot',
      'Record',
      'Lock',
    ]);
  });

  it('draws Apple’s Home as a house and Android’s as a circle', () => {
    const home = { kind: 'button', button: 'home' } as const;
    expect(controlIcon(home, 'ios')).toBe('house');
    expect(controlIcon(home, 'android')).toBe('circle');
    expect(controlIcon({ kind: 'record', on: false }, 'ios')).toBe('stop.circle.fill');
  });

  it('offers Stop Recording while recording, and nothing while off', () => {
    expect(simControls(sim({ recording: true })).map(controlLabel)).toContain('Stop Recording');
    expect(simControls(sim({ power: 'off' }))).toEqual([]);
    expect(simControls(null)).toEqual([]);
  });

  it('says who is driving', () => {
    const names = (id: string) => (id === 'ag-1' ? 'builder' : null);
    expect(driverText(sim({ driver: 'human' }), true, names)).toBe('You’re driving');
    expect(driverText(sim({ driver: 'human' }), false, names)).toBe('A person is driving');
    expect(driverText(sim({ claim: { agent_id: 'ag-1' } }), false, names)).toBe(
      'builder is driving',
    );
    expect(driverText(sim({ claim: { agent_id: 'ag-9' } }), false, names)).toBe(
      'An agent is driving',
    );
    expect(driverText(sim(), false, names)).toBe('No agent is using it');
  });
});

describe('simCover', () => {
  it('shows progress while starting, with the first-use download text', () => {
    const booting = sim({
      power: 'booting',
      progress: { message: 'Downloading simulator support (first use only)', percent: 40 },
    });
    expect(simCover({ kind: 'live' }, booting, false, 'iPhone 17')).toMatchObject({
      text: 'Downloading simulator support (first use only)',
      working: true,
      percent: 40,
      action: null,
    });
  });

  it('offers Start when off or stopped with a problem', () => {
    expect(simCover({ kind: 'live' }, sim({ power: 'off' }), false, 'x')).toMatchObject({
      text: 'iPhone 17 is off.',
      action: 'start',
    });
    const stopped = sim({
      problem: { code: 'SIM_TURNED_OFF', message: 'It was turned off elsewhere.' },
    });
    expect(simCover({ kind: 'live' }, stopped, true, 'x')).toMatchObject({
      text: 'It was turned off elsewhere.',
      action: 'start',
    });
  });

  it('shows the picture once on with a frame, and keeps it while reconnecting', () => {
    expect(simCover({ kind: 'live' }, sim(), true, 'x')).toBeNull();
    expect(simCover({ kind: 'connecting' }, sim(), true, 'x')).toBeNull();
    expect(simCover({ kind: 'connecting' }, null, false, 'Pixel 9')).toMatchObject({
      text: 'Connecting to Pixel 9…',
      working: true,
    });
    expect(simCover({ kind: 'live' }, sim(), false, 'x')).toMatchObject({
      text: 'Waiting for the picture…',
    });
    expect(simCover({ kind: 'live' }, sim({ power: 'shutting_down' }), true, 'x')).toMatchObject({
      text: 'Turning off iPhone 17…',
    });
  });

  it('offers Try Again, and another simulator unless the machine cannot run any', () => {
    expect(
      simCover({ kind: 'failed', code: 'SIM_NOT_READY', message: 'Gone' }, null, false, 'x'),
    ).toMatchObject({ text: 'Gone', action: 'retry', offersOthers: true });
    expect(
      simCover({ kind: 'failed', code: 'SIM_UNAVAILABLE', message: 'No Xcode' }, null, false, 'x'),
    ).toMatchObject({ action: 'retry', offersOthers: false });
    expect(simCover({ kind: 'closed', message: 'In use' }, null, false, 'x')).toMatchObject({
      action: 'retry',
      offersOthers: true,
    });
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
});

describe('canDriveSims', () => {
  it('needs the sim grant in the project or on the whole machine; watching is not driving', () => {
    expect(canDriveSims(null, 'p-a')).toBe(true);
    expect(canDriveSims({ all: true, ops: [] }, 'p-b')).toBe(true);
    expect(canDriveSims({ all: false, ops: [{ op: 'sim_attach' }] }, 'p-a')).toBe(false);
    const one = { all: false, ops: [{ op: 'sim', projects: ['p-a'] }] };
    expect(canDriveSims(one, 'p-a')).toBe(true);
    expect(canDriveSims(one, 'p-b')).toBe(false);
    expect(canDriveSims(one, null)).toBe(false);
    expect(canDriveSims({ all: false, ops: [{ op: 'sim' }] }, null)).toBe(true);
  });
});

describe('Simulator-app shortcuts (SIM-36)', () => {
  const ctrl = { ...keys, ctrlKey: true };
  it('takes Apple Simulator’s shortcuts with Ctrl for Command, by the letter typed', () => {
    expect(simShortcut({ ...ctrl, shiftKey: true, key: 'H', code: 'KeyH' })).toEqual({
      kind: 'button',
      button: 'home',
    });
    expect(simShortcut({ ...ctrl, key: 'l', code: 'KeyL' })).toEqual({
      kind: 'button',
      button: 'lock',
    });
    expect(simShortcut({ ...ctrl, key: 'ArrowLeft', code: 'ArrowLeft' })).toEqual({
      kind: 'rotate',
      clockwise: false,
    });
    expect(simShortcut({ ...ctrl, key: 'ArrowRight', code: 'ArrowRight' })).toEqual({
      kind: 'rotate',
      clockwise: true,
    });
    expect(simShortcut({ ...ctrl, key: 's', code: 'KeyS' })).toEqual({ kind: 'screenshot' });
    // Matched by the letter typed, wherever this layout puts it.
    expect(simShortcut({ ...ctrl, key: 'r', code: 'KeyR' })).toEqual({ kind: 'record' });
    expect(simShortcut({ ...ctrl, key: 's', code: 'KeyD' })).toEqual({ kind: 'screenshot' });
  });

  it('leaves everything else alone: no Ctrl, Ctrl+Alt (AltGr), other letters', () => {
    expect(simShortcut({ ...keys, key: 's', code: 'KeyS' })).toBeNull();
    expect(simShortcut({ ...ctrl, altKey: true, key: 's', code: 'KeyS' })).toBeNull();
    expect(simShortcut({ ...ctrl, key: 'h', code: 'KeyH' })).toBeNull();
    expect(simShortcut({ ...ctrl, shiftKey: true, key: 'S', code: 'KeyS' })).toBeNull();
    expect(simShortcut({ ...ctrl, key: 'a', code: 'KeyA' })).toBeNull();
  });

  it('does Home and Lock only on a simulator that has them', () => {
    const lock = { kind: 'button', button: 'lock' } as const;
    expect(canDoShortcut(lock, sim({ buttons: ['home'] }))).toBe(false);
    expect(canDoShortcut(lock, sim({ buttons: ['home', 'lock'] }))).toBe(true);
    expect(canDoShortcut({ kind: 'screenshot' }, sim({ buttons: [] }))).toBe(true);
    expect(controlShortcut({ kind: 'rotate' })).toBe('Ctrl+Right');
    expect(controlShortcut({ kind: 'appearance', next: 'dark' })).toBeNull();
  });
});

describe('linkToOpen (SIM-32), as Swift SimEntry.link', () => {
  it('opens a link with a scheme as typed, and a bare host as a web page', () => {
    expect(linkToOpen(' https://example.com/a?b=1 ')).toBe('https://example.com/a?b=1');
    expect(linkToOpen('myapp://orders/42')).toBe('myapp://orders/42');
    expect(linkToOpen('tel:5551234')).toBe('tel:5551234');
    expect(linkToOpen('sms:5551234')).toBe('sms:5551234');
    expect(linkToOpen('example.com')).toBe('https://example.com');
    // This machine's own names and addresses, unencrypted; a port is no scheme.
    expect(linkToOpen('localhost:3000/x')).toBe('http://localhost:3000/x');
    expect(linkToOpen('192.168.1.5:8080')).toBe('http://192.168.1.5:8080');
    expect(linkToOpen('10.0.2.2/api')).toBe('http://10.0.2.2/api');
    expect(linkToOpen('localhost')).toBe('http://localhost');
    expect(linkToOpen('  ')).toBeNull();
  });
});

describe('the More menu (SIM-33, SIM-34)', () => {
  it('reads a location as latitude, longitude, as maps copy it', () => {
    expect(locationFrom('37.33, -122.03')).toEqual({ latitude: 37.33, longitude: -122.03 });
    expect(locationFrom('51.5074 -0.1278')).toEqual({ latitude: 51.5074, longitude: -0.1278 });
    expect(locationFrom('91, 0')).toBeNull();
    expect(locationFrom('London')).toBeNull();
    expect(locationFrom('1, 2, 3')).toBeNull();
  });

  it('offers volume and shake only where the simulator lists them (C1)', () => {
    expect(moreButtons(sim({ buttons: ['home', 'volume_up', 'shake'] }))).toEqual([
      { button: 'volume_up', title: 'Volume Up', icon: 'speaker.plus' },
      { button: 'shake', title: 'Shake', icon: 'iphone.radiowaves.left.and.right' },
    ]);
    expect(moreButtons(sim({ buttons: ['home'] }))).toEqual([]);
    expect(TEXT_SIZES.map((t) => t.title)).toEqual([
      'Small',
      'Default',
      'Large',
      'Extra Large',
      'Largest (Accessibility)',
    ]);
  });
});

describe('Select Element’s chat and card (SIM-31)', () => {
  it('goes to the chat used last, else the first on screen, else the first', () => {
    const used: Record<string, number> = { b: 5, c: 9 };
    const shown = new Set(['b']);
    expect(
      chooseChat(
        ['a', 'b', 'c'],
        (c) => used[c] ?? null,
        (c) => shown.has(c),
      ),
    ).toBe('c');
    expect(
      chooseChat(
        ['a', 'b'],
        () => null,
        (c) => shown.has(c),
      ),
    ).toBe('b');
    expect(
      chooseChat(
        ['a', 'd'],
        () => null,
        () => false,
      ),
    ).toBe('a');
    expect(
      chooseChat(
        [],
        () => null,
        () => false,
      ),
    ).toBeNull();
  });

  it('adds to a draft on a line of its own, keeping what is typed', () => {
    expect(draftAdding('', 'On X: button.')).toBe('On X: button.\n');
    expect(draftAdding('Look at', 'On X: button.')).toBe('Look at\nOn X: button.\n');
    expect(draftAdding('Look at\n', 'On X: button.')).toBe('Look at\nOn X: button.\n');
  });

  it('titles the card by its first text, else its kind, and says when it is disabled', () => {
    const at = { x: 0, y: 0, width: 1, height: 1 };
    expect(pickedCard({ kind: 'button', label: 'Sign in', enabled: true, ...at })).toEqual({
      title: 'Sign in',
      kind: 'Button',
      identifier: null,
    });
    expect(pickedCard({ kind: 'image', label: ' ', enabled: false, ...at })).toEqual({
      title: 'Image',
      kind: 'Image, disabled',
      identifier: null,
    });
    expect(pickedCard({ kind: 'text-field', label: '', enabled: true, ...at })).toEqual({
      title: 'Text Field',
      kind: 'Text field',
      identifier: null,
    });
    // The identifier goes on its own line, unless it is the title already.
    expect(
      pickedCard({ kind: 'button', label: 'Sign in', identifier: 'login', enabled: true, ...at }),
    ).toEqual({ title: 'Sign in', kind: 'Button', identifier: 'login' });
    expect(pickedCard({ kind: 'button', identifier: 'login', enabled: true, ...at })).toEqual({
      title: 'login',
      kind: 'Button',
      identifier: null,
    });
  });
});

describe('droppedApp (SIM-35, C6)', () => {
  it('takes an app file on a simulator on this computer; the daemon refuses the other platform’s', () => {
    expect(droppedApp('Example.APK', true, null)).toEqual({ ok: true });
    expect(droppedApp('Example.ipa', true, null)).toEqual({ ok: true });
    expect(droppedApp('Example.app', true, null)).toEqual({ ok: true });
  });

  it('says why not, as the Mac does', () => {
    expect(droppedApp('notes.txt', true, null)).toEqual({
      ok: false,
      message: 'Drop an app here: a .app, .ipa or .apk file.',
    });
    expect(droppedApp('Example.apk', false, 'Studio')).toEqual({
      ok: false,
      message: 'This simulator is on Studio. Only one on this computer can take a dropped app.',
    });
  });
});

describe('pickChatText (SIM-31, C5): the shared cases', () => {
  const cases = pickCases.cases as {
    name: string;
    simulator: string;
    element: SimElement;
    path: string | null;
    text: string;
  }[];
  it.each(cases.map((c) => [c.name, c] as const))('%s', (_name, c) => {
    expect(pickChatText(c.simulator, c.element, c.path)).toBe(c.text);
  });
});

describe('pickedText (C5 v4)', () => {
  it('removes exactly v4’s invisible characters, keeping the joiners and emoji selectors', () => {
    // A tag character past the assigned ones, and an unassigned code point of that plane.
    expect(pickedText('a\u{E0200}b\u{E0FFF}c')).toBe('abc');
    // Variation selectors 1 to 14 go; 15 and 16 (text and emoji style) stay.
    expect(pickedText('x\uFE00y\uFE0Dz')).toBe('xyz');
    expect(pickedText('\u2764\uFE0F \u263A\uFE0E')).toBe('\u2764\uFE0F \u263A\uFE0E');
    expect(pickedText('\u{1F468}\u200D\u{1F469}')).toBe('\u{1F468}\u200D\u{1F469}');
    expect(pickedText('   ')).toBeNull();
    expect(pickedText('\u200B\u2028')).toBeNull();
    expect(pickedText(null)).toBeNull();
  });
});
