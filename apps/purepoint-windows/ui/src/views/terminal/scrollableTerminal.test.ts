// ScrollableTerminal (WIN-7.3): the local/reported grid split, the terminal's key rules and
// clipboard gestures (REQ-WINAPP-068, against a real xterm.js in jsdom) and which links Ctrl+click
// may open.
import { afterEach, beforeEach, describe, expect, it, type Mock, vi } from 'vitest';
import { actionForEvent, type KeyChordEvent } from '../../model/keyBinding.ts';
import {
  DEFAULT_GRID,
  isOpenableUrl,
  ScrollableTerminal,
  TerminalGeometry,
  terminalKeyAction,
} from './scrollableTerminal.ts';

function key(code: string, mods: Partial<Omit<KeyChordEvent, 'code'>> = {}): KeyChordEvent {
  return { code, ctrlKey: false, altKey: false, shiftKey: false, metaKey: false, ...mods };
}

const defaults = (event: KeyChordEvent) => actionForEvent(event, true) !== null;

describe('TerminalGeometry', () => {
  // DaemonClientParseTests.testReportedSizeDoesNotReplaceLocalWindowDimensions
  it('testReportedSizeDoesNotReplaceLocalWindowDimensions', () => {
    const geometry = new TerminalGeometry();
    expect(geometry.render).toEqual(DEFAULT_GRID);
    expect(geometry.measure({ cols: 100, rows: 30 })).toBe(true);
    const local = geometry.local;
    geometry.report({ cols: 70, rows: 20 });
    expect(geometry.local).toEqual(local);
    expect(geometry.render).toEqual({ cols: 70, rows: 20 });
    // A wider pane changes the local size only; the daemon's grid still renders.
    expect(geometry.measure({ cols: 130, rows: 30 })).toBe(true);
    expect(geometry.local.cols).toBeGreaterThan(local.cols);
    expect(geometry.render).toEqual({ cols: 70, rows: 20 });
    // A bigger font fits fewer columns.
    expect(geometry.measure({ cols: 90, rows: 25 })).toBe(true);
    expect(geometry.local.cols).toBeLessThan(130);
    expect(geometry.render).toEqual({ cols: 70, rows: 20 });
  });

  it('ignores unchanged and empty measurements', () => {
    const geometry = new TerminalGeometry();
    expect(geometry.measure({ cols: 80, rows: 24 })).toBe(true);
    expect(geometry.measure({ cols: 80, rows: 24 })).toBe(false);
    expect(geometry.measure({ cols: 0, rows: 24 })).toBe(false);
    expect(geometry.local).toEqual({ cols: 80, rows: 24 });
  });
});

describe('terminalKeyAction', () => {
  const ctrlShift = { ctrlKey: true, shiftKey: true };

  it('copies on Ctrl+Shift+C, and on Ctrl+C only with a selection', () => {
    expect(terminalKeyAction(key('KeyC', ctrlShift), false, defaults)).toBe('copy');
    expect(terminalKeyAction(key('KeyC', { ctrlKey: true }), true, defaults)).toBe('copy');
    expect(terminalKeyAction(key('KeyC', { ctrlKey: true }), false, defaults)).toBe('terminal');
  });

  it('pastes on Ctrl+V and Ctrl+Shift+V, like Windows Terminal', () => {
    expect(terminalKeyAction(key('KeyV', { ctrlKey: true }), false, defaults)).toBe('paste');
    expect(terminalKeyAction(key('KeyV', ctrlShift), false, defaults)).toBe('paste');
    expect(terminalKeyAction(key('KeyV', { ctrlKey: true }), true, defaults)).toBe('paste');
  });

  it('leaves Ctrl+V with Alt, and plain V, to the terminal', () => {
    expect(terminalKeyAction(key('KeyV', { ctrlKey: true, altKey: true }), false, defaults)).toBe(
      'terminal',
    );
    expect(terminalKeyAction(key('KeyV'), false, defaults)).toBe('terminal');
  });

  it('leaves plain Ctrl+letter to the terminal', () => {
    for (const code of ['KeyD', 'KeyR', 'KeyL', 'KeyZ', 'KeyW', 'KeyN']) {
      expect(terminalKeyAction(key(code, { ctrlKey: true }), false, defaults)).toBe('terminal');
    }
    expect(terminalKeyAction(key('KeyA'), false, defaults)).toBe('terminal');
    expect(terminalKeyAction(key('ArrowUp'), false, defaults)).toBe('terminal');
  });

  it('hands app chords to the app', () => {
    expect(terminalKeyAction(key('Backslash', ctrlShift), false, defaults)).toBe('app');
    expect(terminalKeyAction(key('ArrowUp', { altKey: true }), false, defaults)).toBe('app');
    expect(terminalKeyAction(key('KeyN', ctrlShift), false, defaults)).toBe('app');
  });
});

describe('ScrollableTerminal clipboard', () => {
  let clipboardText: string;
  let clipboard: {
    readText: Mock<() => Promise<string>>;
    writeText: Mock<(text: string) => Promise<void>>;
    read: Mock<() => Promise<ClipboardItem[]>>;
  };
  let sent: string[];
  const pasteImage = vi.fn<(image: Blob) => void>();
  let terminal: ScrollableTerminal;

  /** Settles the clipboard read and the `then` that hands its text to the terminal. */
  const flush = () => new Promise<void>((resolve) => setTimeout(resolve, 0));
  const write = (data: string) =>
    new Promise<void>((resolve) => {
      terminal.term.write(data, resolve);
    });
  const keydown = (code: string, mods: { shiftKey?: boolean } = {}) => {
    const event = new KeyboardEvent('keydown', {
      code,
      key: code.slice(3).toLowerCase(),
      ctrlKey: true,
      bubbles: true,
      cancelable: true,
      ...mods,
    });
    terminal.term.textarea?.dispatchEvent(event);
    return event;
  };
  const rightClick = (mods: { shiftKey?: boolean } = {}) => {
    const target = terminal.element.querySelector('.xterm-screen') ?? terminal.element;
    const event = new MouseEvent('contextmenu', {
      button: 2,
      bubbles: true,
      cancelable: true,
      ...mods,
    });
    target.dispatchEvent(event);
    return event;
  };

  beforeEach(() => {
    // jsdom has neither; xterm.js watches the DPR on open (with the legacy `addListener`) and
    // its DOM renderer probes a canvas.
    vi.stubGlobal('matchMedia', (media: string) => ({
      matches: false,
      media,
      addListener: () => {},
      removeListener: () => {},
    }));
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(null);
    vi.spyOn(console, 'warn').mockImplementation(() => {});
    clipboardText = 'hello';
    pasteImage.mockClear();
    clipboard = {
      readText: vi.fn(() => Promise.resolve(clipboardText)),
      read: vi.fn(() => Promise.resolve([])),
      writeText: vi.fn<(text: string) => Promise<void>>(() => Promise.resolve()),
    };
    sent = [];
    terminal = new ScrollableTerminal({
      fontSize: 13,
      onData: (data) => sent.push(data),
      onBinary: () => {},
      onFocus: () => {},
      onBlur: () => {},
      onPasteImage: pasteImage,
      clipboard,
    });
    document.body.append(terminal.element);
    terminal.open();
  });

  afterEach(() => {
    terminal.dispose();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  it('pastes the clipboard on Ctrl+V instead of sending ^V', async () => {
    const event = keydown('KeyV');
    await flush();
    expect(event.defaultPrevented).toBe(true);
    expect(sent).toEqual(['hello']);
  });

  it('wraps a Ctrl+V paste in bracketed-paste markers when the program asks for them', async () => {
    await write('\x1b[?2004h');
    keydown('KeyV');
    await flush();
    expect(sent).toEqual(['\x1b[200~hello\x1b[201~']);
  });

  it.each(['Ctrl+Shift+V', 'right click'])(
    'pastes an image using %s without sending ^V',
    async (gesture) => {
      const image = new Blob(['image'], { type: 'image/png' });
      clipboardText = '';
      clipboard.read.mockResolvedValue([
        {
          types: ['image/png'],
          presentationStyle: 'unspecified',
          getType: () => Promise.resolve(image),
        },
      ]);
      terminal.term.focus();
      if (gesture === 'Ctrl+Shift+V') keydown('KeyV', { shiftKey: true });
      else rightClick();
      await flush();
      expect(pasteImage).toHaveBeenCalledOnce();
      expect(pasteImage).toHaveBeenCalledWith(image);
      expect(sent).toEqual([]);
    },
  );

  it('sends ^V on Ctrl+V when the clipboard has no text, for TUIs that read images', async () => {
    clipboardText = '';
    keydown('KeyV');
    await flush();
    expect(sent).toEqual(['\x16']);
  });

  it('sends ^V like typed input, clearing the selection, when the clipboard has no text', async () => {
    clipboardText = '';
    await write('selected text');
    terminal.term.select(0, 0, 8);
    keydown('KeyV');
    await flush();
    expect(sent).toEqual(['\x16']);
    expect(terminal.term.hasSelection()).toBe(false);
  });

  it('sends ^V on Ctrl+V when the clipboard cannot be read', async () => {
    clipboard.readText.mockImplementation(() => Promise.reject(new Error('denied')));
    keydown('KeyV');
    await flush();
    expect(sent).toEqual(['\x16']);
    keydown('KeyV', { shiftKey: true });
    await flush();
    expect(sent).toEqual(['\x16']);
  });

  it('pastes on Ctrl+Shift+V, and sends nothing when the clipboard has no text', async () => {
    keydown('KeyV', { shiftKey: true });
    await flush();
    expect(sent).toEqual(['hello']);
    clipboardText = '';
    keydown('KeyV', { shiftKey: true });
    await flush();
    expect(sent).toEqual(['hello']);
  });

  it('sends nothing when the terminal is disposed before the clipboard answers', async () => {
    clipboardText = '';
    terminal.pasteClipboard({ fallbackToControlV: true });
    terminal.dispose();
    await flush();
    expect(sent).toEqual([]);
  });

  it('pastes on right-click when nothing is selected', async () => {
    const event = rightClick();
    await flush();
    expect(event.defaultPrevented).toBe(true);
    expect(sent).toEqual(['hello']);
  });

  it('sends nothing on right-click when the clipboard has no text', async () => {
    clipboardText = '';
    rightClick();
    await flush();
    expect(sent).toEqual([]);
  });

  it('copies the selection on right-click and clears it, without pasting', async () => {
    await write('selected text');
    terminal.term.select(0, 0, 8);
    const event = rightClick();
    await flush();
    expect(event.defaultPrevented).toBe(true);
    expect(clipboard.writeText).toHaveBeenCalledWith('selected');
    expect(terminal.term.hasSelection()).toBe(false);
    expect(clipboard.readText).not.toHaveBeenCalled();
    expect(sent).toEqual([]);
  });

  it('leaves a right-click to a mouse-mode TUI unless Shift is held', async () => {
    await write('\x1b[?1000h');
    const plain = rightClick();
    await flush();
    // No browser menu over the TUI, and no clipboard access.
    expect(plain.defaultPrevented).toBe(true);
    expect(clipboard.readText).not.toHaveBeenCalled();
    expect(sent.join('')).not.toContain('hello');

    const shifted = rightClick({ shiftKey: true });
    await flush();
    expect(shifted.defaultPrevented).toBe(true);
    expect(sent).toContain('hello');
  });

  it('stops handling right-clicks once disposed', async () => {
    const element = terminal.element;
    terminal.dispose();
    element.dispatchEvent(new MouseEvent('contextmenu', { button: 2, cancelable: true }));
    await flush();
    expect(clipboard.readText).not.toHaveBeenCalled();
  });
});

describe('isOpenableUrl', () => {
  it('opens web and mail links only', () => {
    expect(isOpenableUrl('https://example.com/a;b?q=1%202')).toBe(true);
    expect(isOpenableUrl('http://localhost:3000')).toBe(true);
    expect(isOpenableUrl('mailto:someone@example.com')).toBe(true);
    expect(isOpenableUrl('file:///C:/Windows/system32/calc.exe')).toBe(false);
    expect(isOpenableUrl('javascript:alert(1)')).toBe(false);
    expect(isOpenableUrl('not a url')).toBe(false);
  });
});
