import { describe, expect, it } from 'vitest';
import {
  contextPercent,
  fenceLanguage,
  formatClock,
  formatCost,
  formatDuration,
  formatResetTime,
  formatTokens,
  spanSeconds,
  truncateMiddle,
} from './agentChatFormat.ts';

describe('formatDuration', () => {
  it('given a finished span should read like "12s" and "2m 14s"', () => {
    expect(formatDuration(0)).toBe('0s');
    expect(formatDuration(12)).toBe('12s');
    expect(formatDuration(134)).toBe('2m 14s');
    expect(formatDuration(3780)).toBe('1h 3m');
  });
});

describe('formatClock', () => {
  it('given a running span should tick as m:ss', () => {
    expect(formatClock(14)).toBe('0:14');
    expect(formatClock(48)).toBe('0:48');
    expect(formatClock(723)).toBe('12:03');
    expect(formatClock(3729)).toBe('1:02:09');
  });
});

describe('spanSeconds', () => {
  it('given daemon times should measure to the end, or to now while running', () => {
    expect(spanSeconds(1_000, 13_000, 99_000)).toBe(12);
    expect(spanSeconds(1_000, undefined, 15_500)).toBe(14);
    expect(spanSeconds(undefined, 5_000, 9_000)).toBeNull();
  });
});

describe('formatTokens', () => {
  it('given token counts should abbreviate as 48.2k and 1.2M and stay exact below 1000', () => {
    expect(formatTokens(999)).toBe('999');
    expect(formatTokens(48_200)).toBe('48.2k');
    expect(formatTokens(76_000)).toBe('76k');
    expect(formatTokens(200_000)).toBe('200k');
    expect(formatTokens(1_200_000)).toBe('1.2M');
    expect(formatTokens(999_999)).toBe('1M');
    expect(formatTokens(999_700)).toBe('1M');
  });

  it('given 100k or more should round to whole thousands, as Swift does', () => {
    expect(formatTokens(165_200)).toBe('165k');
    expect(formatTokens(258_400)).toBe('258k');
    expect(formatTokens(99_960)).toBe('100k');
    expect(formatTokens(13_557)).toBe('13.6k');
  });
});

describe('formatCost', () => {
  it('given a cost should show two decimals and <$0.01 below a cent', () => {
    expect(formatCost(0.42)).toBe('$0.42');
    expect(formatCost(0.004)).toBe('<$0.01');
    expect(formatCost(0)).toBe('$0.00');
    expect(formatCost(1.5, 'EUR')).toBe('1.50 EUR');
  });
});

describe('contextPercent', () => {
  it('given used and window should round to a whole percent within 0–100', () => {
    expect(contextPercent(76_000, 200_000)).toBe(38);
    expect(contextPercent(300, 0)).toBe(0);
    expect(contextPercent(500, 100)).toBe(100);
  });
});

describe('truncateMiddle', () => {
  it('given long text should keep both ends around an ellipsis', () => {
    expect(truncateMiddle('short', 10)).toBe('short');
    expect(truncateMiddle('apps/purepoint-windows/ui/src/views/chat/AgentChatView.tsx', 21)).toBe(
      'apps/purep…atView.tsx',
    );
    expect(
      truncateMiddle('apps/purepoint-windows/ui/src/views/chat/AgentChatView.tsx', 21),
    ).toHaveLength(21);
  });
});

describe('formatResetTime', () => {
  it('given a reset later today should show the time only', () => {
    const now = new Date(2026, 11, 1, 10, 0).getTime();
    const at = new Date(2026, 11, 1, 16, 0).getTime();
    expect(formatResetTime(at, now, 'en-US')).toBe('4:00 PM');
  });

  it('given a reset on another day should name the day', () => {
    const now = new Date(2026, 11, 1, 10, 0).getTime();
    const at = new Date(2026, 11, 2, 16, 0).getTime();
    expect(formatResetTime(at, now, 'en-US')).toMatch(/^Wed.*4:00\sPM$/);
  });
});

describe('fenceLanguage', () => {
  it('given a fence label should pick the highlighter language, plain text when unknown', () => {
    expect(fenceLanguage('swift')).toBe('swift');
    expect(fenceLanguage('TS')).toBe('typescript');
    expect(fenceLanguage('bash')).toBe('shell');
    expect(fenceLanguage('rust title="x"')).toBe('rust');
    expect(fenceLanguage('brainfart')).toBe('plaintext');
    expect(fenceLanguage('')).toBe('plaintext');
  });
});
