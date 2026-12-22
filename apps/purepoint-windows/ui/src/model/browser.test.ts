// Tests for the browser pane's pure parts (BrowserAddress, BrowserLinks and BrowserCanvas's input
// mapping in the Swift app; see BrowserPaneTests.swift).
import { describe, expect, it, vi } from 'vitest';
import type { BrowserTabInfo } from '../protocol';
import {
  BROWSER_MODIFIERS,
  addressFieldText,
  browserModifiers,
  browserTabTitle,
  evalText,
  hoverInput,
  isLoopbackUrl,
  keyInput,
  mouseButton,
  mouseInput,
  pagePoint,
  signInDismissalKey,
  signInNotice,
  signingIn,
  terminalLinkHandler,
  viewportOf,
  wheelInput,
} from './browser';

const NONE = { altKey: false, ctrlKey: false, metaKey: false, shiftKey: false };

describe('browser addresses', () => {
  it('givenUrlShouldTitleTheTabWithItsHostAndPort', () => {
    expect(browserTabTitle('http://localhost:3000/app')).toBe('localhost:3000');
    expect(browserTabTitle('https://example.com/a?b')).toBe('example.com');
    expect(browserTabTitle(null)).toBe('Browser');
    expect(browserTabTitle('')).toBe('Browser');
    expect(browserTabTitle('about:blank')).toBe('Browser');
    expect(browserTabTitle('not a url')).toBe('not a url');
  });

  it('givenBlankPageShouldLeaveTheAddressFieldEmpty', () => {
    expect(addressFieldText('about:blank')).toBe('');
    expect(addressFieldText(null)).toBe('');
    expect(addressFieldText('http://localhost/')).toBe('http://localhost/');
  });

  it('givenLoopbackLinksShouldRecognizeEveryLoopbackHost', () => {
    for (const url of [
      'http://localhost:3000',
      'https://LOCALHOST/x',
      'http://app.localhost:8080/',
      'http://127.0.0.1:5173/',
      'http://127.0.1.1:5173/',
      'http://0.0.0.0:8000',
      'http://[::1]:3000/',
    ]) {
      expect(isLoopbackUrl(url), url).toBe(true);
    }
    for (const url of [
      'http://example.com',
      'http://localhost.example.com',
      'ftp://localhost/',
      'file:///C:/x',
      'nonsense',
      'http://127.example.com/',
      'http://128.0.0.1/',
    ]) {
      expect(isLoopbackUrl(url), url).toBe(false);
    }
  });

  it('givenEvalResultShouldCopyOnlyNonEmptyText', () => {
    expect(evalText('hi')).toBe('hi');
    expect(evalText('')).toBeNull();
    expect(evalText(3)).toBeNull();
    expect(evalText(null)).toBeNull();
  });
});

describe('terminal links', () => {
  it('givenRemoteAgentLoopbackLinkShouldOpenItInABrowserPane', () => {
    const pane = vi.fn(() => true);
    const system = vi.fn();
    terminalLinkHandler(() => true, pane, system)('http://localhost:3000/');
    expect(pane).toHaveBeenCalledWith('http://localhost:3000/');
    expect(system).not.toHaveBeenCalled();
  });

  it('givenLocalAgentOrOtherLinkShouldOpenTheSystemBrowser', () => {
    const pane = vi.fn(() => true);
    const system = vi.fn();
    terminalLinkHandler(() => false, pane, system)('http://localhost:3000/');
    terminalLinkHandler(() => true, pane, system)('https://example.com/');
    expect(pane).not.toHaveBeenCalled();
    expect(system.mock.calls).toEqual([['http://localhost:3000/'], ['https://example.com/']]);
  });

  it('givenNoPaneCouldOpenShouldFallBackToTheSystemBrowser', () => {
    const system = vi.fn();
    terminalLinkHandler(
      () => true,
      () => false,
      system,
    )('http://127.0.0.1/');
    expect(system).toHaveBeenCalledWith('http://127.0.0.1/');
  });
});

describe('browser input mapping', () => {
  const view = { width: 640, height: 400 };
  const page = { width: 1280, height: 800 };

  it('givenPaneSmallerThanTheViewportShouldScalePointsToCssPixels', () => {
    expect(pagePoint(10, 20, view, page)).toEqual({ x: 20, y: 40 });
    expect(pagePoint(10, 20, { width: 0, height: 0 }, page)).toEqual({ x: 10, y: 20 });
  });

  it('givenModifierKeysShouldUseChromiumsBits', () => {
    expect(browserModifiers(NONE)).toBe(0);
    expect(browserModifiers({ altKey: true, ctrlKey: true, metaKey: true, shiftKey: true })).toBe(
      BROWSER_MODIFIERS.alt |
        BROWSER_MODIFIERS.control |
        BROWSER_MODIFIERS.meta |
        BROWSER_MODIFIERS.shift,
    );
    expect(browserModifiers({ ...NONE, shiftKey: true })).toBe(8);
  });

  it('givenMouseButtonsShouldNameThem', () => {
    expect([0, 1, 2, 3].map(mouseButton)).toEqual(['left', 'middle', 'right', 'none']);
  });

  it('givenAClickShouldSendItInPagePixelsWithItsCount', () => {
    const input = { ...NONE, x: 100, y: 50, button: 0, detail: 2, ctrlKey: true };
    expect(mouseInput('down', input, view, page)).toEqual({
      kind: 'mouse',
      action: 'down',
      x: 200,
      y: 100,
      button: 'left',
      click_count: 2,
      modifiers: 2,
    });
    expect(mouseInput('up', { ...input, detail: 0 }, view, page)).toMatchObject({
      click_count: 1,
    });
    expect(hoverInput(input, view, page)).toEqual({
      kind: 'mouse',
      action: 'move',
      x: 200,
      y: 100,
      button: 'none',
      click_count: 0,
      modifiers: 2,
    });
  });

  it('givenWheelShouldScrollByPixelsAndLines', () => {
    const base = { ...NONE, x: 10, y: 10, deltaX: 0, deltaY: 120, deltaMode: 0 };
    expect(wheelInput(base, view, page)).toEqual({
      kind: 'wheel',
      x: 20,
      y: 20,
      dx: 0,
      dy: 120,
      modifiers: 0,
    });
    expect(wheelInput({ ...base, deltaY: -3, deltaMode: 1 }, view, page)).toMatchObject({
      dy: -120,
    });
  });

  it('givenPlainKeysShouldTypeTheirText', () => {
    expect(keyInput({ ...NONE, key: 'a', code: 'KeyA' }, true)).toEqual({
      kind: 'send',
      event: { kind: 'key', action: 'down', key: 'a', code: 'KeyA', text: 'a', modifiers: 0 },
    });
    expect(keyInput({ ...NONE, key: 'A', code: 'KeyA', shiftKey: true }, true)).toMatchObject({
      event: { text: 'A', modifiers: 8 },
    });
    expect(keyInput({ ...NONE, key: 'a', code: 'KeyA' }, false)).toMatchObject({
      event: { action: 'up', text: null },
    });
  });

  it('givenNamedKeysShouldSendThemWithoutTextExceptEnter', () => {
    expect(keyInput({ ...NONE, key: 'ArrowLeft', code: 'ArrowLeft' }, true)).toMatchObject({
      event: { key: 'ArrowLeft', text: null },
    });
    expect(keyInput({ ...NONE, key: 'Enter', code: 'Enter' }, true)).toMatchObject({
      event: { key: 'Enter', text: '\r' },
    });
    expect(keyInput({ ...NONE, key: 'Backspace', code: 'Backspace' }, true)).toMatchObject({
      event: { key: 'Backspace', text: null },
    });
  });

  it('givenChordsShouldSendKeysWithoutTextAndPasteAndCopyShouldBeTheApps', () => {
    expect(keyInput({ ...NONE, key: 'a', code: 'KeyA', ctrlKey: true }, true)).toMatchObject({
      event: { key: 'a', text: null, modifiers: 2 },
    });
    expect(keyInput({ ...NONE, key: 'v', code: 'KeyV', ctrlKey: true }, true)).toEqual({
      kind: 'paste',
    });
    expect(keyInput({ ...NONE, key: 'c', code: 'KeyC', ctrlKey: true }, true)).toEqual({
      kind: 'copy',
    });
    // AltGr (Ctrl+Alt) types its character.
    expect(
      keyInput({ ...NONE, key: '@', code: 'KeyQ', ctrlKey: true, altKey: true }, true),
    ).toMatchObject({ event: { text: '@' } });
    expect(keyInput({ ...NONE, key: 'Shift', code: 'ShiftLeft', shiftKey: true }, true)).toEqual({
      kind: 'ignore',
    });
  });

  it('givenPaneSizeShouldAskForWholeCssPixelsAndItsDensity', () => {
    expect(viewportOf(640.4, 399.6, 1.5)).toEqual({ width: 640, height: 400, scale: 1.5 });
    expect(viewportOf(0, 400, 1)).toBeNull();
    expect(viewportOf(10, 10, 0)).toEqual({ width: 10, height: 10, scale: 1 });
  });
});

// BSI-8
describe('sign-in banners', () => {
  const tab: BrowserTabInfo = {
    tab_id: 't1',
    url: 'https://login.example.com/',
    title: '',
    loading: false,
    driver: 'agent',
    can_go_back: false,
    can_go_forward: false,
    width: 1280,
    height: 800,
  };
  const passkey = (site: string, url = `https://${site}/login`): BrowserTabInfo => ({
    ...tab,
    sign_in_needed: { site, reason: 'passkey', url },
  });
  const google = (url: string): BrowserTabInfo => ({
    ...tab,
    sign_in_needed: { site: 'accounts.google.com', reason: 'google', url },
  });
  const here = { isLocal: true } as const;
  const studio = { isLocal: false, name: 'studio' } as const;

  it('givenAPageThatNeedsTheWindowShouldSayWhyAndWhatHappensAfter', () => {
    expect(signInNotice(tab, here, null)).toBeNull();
    expect(signInNotice(null, here, null)).toBeNull();
    expect(signInNotice(passkey('example.com'), here, null)).toBe(
      "example.com needs a browser window to sign in. You'll stay signed in here afterwards.",
    );
    expect(signInNotice(google('https://app.test/'), here, null)).toBe(
      "Google only allows sign-in in a browser window. You'll stay signed in here afterwards.",
    );
  });

  it('givenAnotherMachineShouldNameWhereToSignIn', () => {
    expect(signInNotice(passkey('example.com'), studio, null)).toBe(
      'example.com needs a browser window to sign in. Sign in on studio, from this page in PurePoint.',
    );
    expect(
      signInNotice(google('https://app.test/'), { isLocal: false, name: null }, null),
    ).toContain('Sign in on the machine this project is on');
  });

  it('givenADismissedBannerShouldReturnForAnotherSite', () => {
    const key = (t: BrowserTabInfo) =>
      t.sign_in_needed == null ? null : signInDismissalKey(t.sign_in_needed);
    const first = passkey('example.com');
    expect(signInNotice(first, here, key(first))).toBeNull();
    expect(
      signInNotice(passkey('example.com', 'https://example.com/again'), here, key(first)),
    ).toBeNull();
    expect(signInNotice(passkey('other.com'), here, key(first))).not.toBeNull();
    // Google's site is always Google: what differs is the site that sent the person there.
    const app = google('https://app.test/login');
    expect(signInNotice(google('https://two.test/login'), here, key(app))).not.toBeNull();
  });

  it('givenASignInShouldOfferDoneOnlyWhereItStarted', () => {
    expect(signingIn(tab, here)).toBeNull();
    const waiting: BrowserTabInfo = { ...tab, sign_in: true };
    const owner: BrowserTabInfo = { ...waiting, sign_in_owner: true };
    expect(signingIn(owner, here)).toEqual({
      text: "Signing in, in a browser window. Click Done here when you're finished. Agents wait until then.",
      canFinish: true,
    });
    expect(signingIn(waiting, here)).toEqual({
      text: 'A sign-in is open in a browser window, from another project. This page comes back when it closes.',
      canFinish: false,
    });
    expect(signingIn(owner, studio)).toEqual({
      text: 'Someone is signing in on studio. This page comes back when they finish.',
      canFinish: false,
    });
  });
});
