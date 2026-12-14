// Numbers and times as the agent chat shows them (docs/product/chat-ui.md, CHAT-4.1/4.2): the
// "Thought · 12s" and subagent "2m 14s" durations, the "Working · 0:48" and "· 0:14" clocks, token
// counts ("48.2k"), cost ("$0.42") and middle truncation for long paths and commands. Pure, so the
// Windows port and the shared Swift views (apps/shared/AgentChat) can share their test cases.
//
// Durations always come from the daemon's item and turn times (CHATUI-006): `now` only advances a
// span that is still running.
import { EDITOR_LANGUAGES, type EditorLanguage } from './editorLanguage.ts';

/** Whole seconds between two daemon times, never negative. */
export function elapsedSeconds(startMs: number, endMs: number): number {
  return Math.max(0, Math.floor((endMs - startMs) / 1000));
}

/** A finished span: "12s", "2m 14s", "1h 3m". */
export function formatDuration(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds));
  if (s < 60) return `${String(s)}s`;
  if (s < 3600) return `${String(Math.floor(s / 60))}m ${String(s % 60)}s`;
  return `${String(Math.floor(s / 3600))}h ${String(Math.floor((s % 3600) / 60))}m`;
}

/** A running span as a clock: "0:14", "12:03", "1:02:09". */
export function formatClock(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds));
  const two = (n: number) => String(n).padStart(2, '0');
  if (s < 3600) return `${String(Math.floor(s / 60))}:${two(s % 60)}`;
  return `${String(Math.floor(s / 3600))}:${two(Math.floor((s % 3600) / 60))}:${two(s % 60)}`;
}

/** The span of something with daemon times: to its end, or to `now` while it runs. */
export function spanSeconds(
  startMs: number | undefined,
  endMs: number | undefined,
  now: number,
): number | null {
  if (startMs === undefined) return null;
  return elapsedSeconds(startMs, endMs ?? now);
}

function trimmed(value: number): string {
  const fixed = value.toFixed(1);
  return fixed.endsWith('.0') ? fixed.slice(0, -2) : fixed;
}

/**
 * Token counts: exact below 1000, one decimal below 100k ("48.2k"), whole thousands below a
 * million ("165k", "200k"), then "1.2M" (Swift `AgentChatFormat.tokens`).
 */
export function formatTokens(count: number): string {
  const n = Math.max(0, Math.round(count));
  if (n < 1000) return String(n);
  if (n < 100_000) return `${trimmed(n / 1000)}k`;
  const thousands = Math.round(n / 1000);
  if (thousands < 1000) return `${String(thousands)}k`;
  return `${trimmed(n / 1_000_000)}M`;
}

/** Cost to two decimals: "$0.42", "<$0.01" below a cent; other currencies by their code. */
export function formatCost(amount: number, currency = 'USD'): string {
  const usd = currency.toUpperCase() === 'USD';
  if (amount > 0 && amount < 0.01) return usd ? '<$0.01' : `<0.01 ${currency}`;
  const value = Math.max(0, amount).toFixed(2);
  return usd ? `$${value}` : `${value} ${currency}`;
}

/** The share of the context used, as a whole percentage from 0 to 100. */
export function contextPercent(used: number, window: number): number {
  if (window <= 0) return 0;
  return Math.min(100, Math.max(0, Math.round((used / window) * 100)));
}

/** Shorten `text` to `max` characters by cutting its middle: "apps/…/AgentChatView.tsx". */
export function truncateMiddle(text: string, max: number): string {
  const chars = Array.from(new Intl.Segmenter().segment(text), (part) => part.segment);
  if (chars.length <= max) return text;
  if (max <= 1) return '…';
  const keep = max - 1;
  const head = Math.ceil(keep / 2);
  const tail = keep - head;
  return `${chars.slice(0, head).join('')}…${tail > 0 ? chars.slice(-tail).join('') : ''}`;
}

/** "1 file" / "3 files". */
export function plural(count: number, one: string, many: string): string {
  return `${String(count)} ${count === 1 ? one : many}`;
}

/** A reset time in the viewer's locale: "4:00 PM", or with the day when it is not today. */
export function formatResetTime(atMs: number, now: number, locale?: string): string {
  const at = new Date(atMs);
  const today = new Date(now);
  const sameDay =
    at.getFullYear() === today.getFullYear() &&
    at.getMonth() === today.getMonth() &&
    at.getDate() === today.getDate();
  return sameDay
    ? at.toLocaleTimeString(locale, { hour: 'numeric', minute: '2-digit' })
    : at.toLocaleString(locale, { weekday: 'short', hour: 'numeric', minute: '2-digit' });
}

const FENCE_ALIASES: Readonly<Record<string, EditorLanguage>> = {
  js: 'javascript',
  jsx: 'javascript',
  mjs: 'javascript',
  ts: 'typescript',
  py: 'python',
  rb: 'ruby',
  rs: 'rust',
  sh: 'shell',
  bash: 'shell',
  zsh: 'shell',
  console: 'shell',
  shellscript: 'shell',
  yml: 'yaml',
  md: 'markdown',
  'c++': 'cpp',
  cxx: 'cpp',
  h: 'c',
  cs: 'csharp',
  'c#': 'csharp',
  hs: 'haskell',
  htm: 'html',
  svg: 'xml',
  text: 'plaintext',
  txt: 'plaintext',
};

/** The highlighter language for a code fence's label; plain text for one it does not know. */
export function fenceLanguage(label: string): EditorLanguage {
  const key = label.trim().toLowerCase().split(/\s+/)[0] ?? '';
  const alias = FENCE_ALIASES[key];
  if (alias !== undefined) return alias;
  return (EDITOR_LANGUAGES as readonly string[]).includes(key)
    ? (key as EditorLanguage)
    : 'plaintext';
}

/** "now", "40 min ago", "2 h ago", "Yesterday", "3 days ago", "Dec 4" (as Sessions). */
export function ageText(at: number, now: number): string {
  const minutes = Math.floor((now - at) / 60_000);
  if (minutes < 1) return 'now';
  if (minutes < 60) return `${String(minutes)} min ago`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${String(hours)} h ago`;
  const days = Math.floor(hours / 24);
  if (days === 1) return 'Yesterday';
  if (days < 7) return `${String(days)} days ago`;
  return new Date(at).toLocaleDateString(undefined, { month: 'short', day: 'numeric' });
}
