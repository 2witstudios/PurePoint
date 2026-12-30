// Port of apps/purepoint-macos/purepoint-macos/Services/DaemonConnection.swift (WIN-6.0), with the
// front-end half of Services/DaemonClient.swift and Services/DaemonTransport.swift.
//
// In the app every daemon request goes through the Tauri backend (`src-tauri/src/daemon/`), which
// owns the named-pipe connection, the newline framing and the strict serde decoding; the front end
// is handed decoded `Response`s. What this module keeps is the seam the app's state talks to
// (`DaemonRequester`, one per daemon endpoint), and the Swift client's transport-independent parts
// for any in-process byte stream: the line reader, hex coding, `DaemonClient.parse` and a
// line-framed client over an injectable transport (Swift's `DaemonTransport`), which the tests
// drive with an in-memory daemon exactly as DaemonTransportTests does.

import type {
  AgentDefInfo,
  AgentEntry,
  AgentStatusReport,
  Request,
  Response,
  SignalSnapshot,
  SpawnPlacement,
  TriggerSummary,
  SwarmDefInfo,
  TemplateInfo,
  WorktreeEntry,
  WorktreeStatus,
} from '../protocol';
import { normalizeAgentStatus } from '../model/agentStatus';
import { daemonRequest } from './daemon';
import type {
  ClonePhase,
  CloneProgress,
  CloneProjectResult,
  ProjectGitIdentity,
  ProjectIdentityEntry,
  PublishProjectResult,
  SuggestedCloneDir,
  WorktreeFetchFailed,
} from './subscriptions';

// MARK: - Requesters

/** One daemon the app talks to (Swift `DaemonClient.send`). Error replies resolve as `error`. */
export interface DaemonRequester {
  send(request: Request): Promise<Response>;
}

/** The local daemon, through the backend (`daemon_request`), which starts it if needed. */
export const localDaemonClient: DaemonRequester = { send: daemonRequest };

// A machine's daemon is `machineDaemonClient` (services/machines.ts, WIN-8.14): this
// machine's daemon carries every request to it.

/**
 * A request whose reply is a stream of frames (a C5 `clone_project`): `onFrame` gets each reply,
 * parsed, until it returns true. Rejects when the stream ends first.
 */
export interface DaemonStreamRequester {
  stream(request: unknown, onFrame: (frame: unknown) => boolean): Promise<void>;
}

/** A {@link DaemonStreamRequester} over a line-framed transport: one stream for the request. */
export function transportStreamRequester(transport: DaemonTransport): DaemonStreamRequester {
  return {
    async stream(request, onFrame) {
      const stream = await transport.openStream();
      try {
        await stream.send(new TextEncoder().encode(JSON.stringify(request) + '\n'));
        const reader = new DaemonLineReader(stream);
        const decoder = new TextDecoder();
        for (;;) {
          const line = decoder.decode(await reader.readLine());
          let frame: unknown;
          try {
            frame = JSON.parse(line);
          } catch {
            frame = undefined;
          }
          if (onFrame(frame)) return;
        }
      } finally {
        stream.close();
      }
    },
  };
}

// MARK: - Errors

export type DaemonClientErrorCode =
  'eof' | 'cancelled' | 'notRunning' | 'connectTimeout' | 'busy' | 'requestTimeout';

const ERROR_DESCRIPTIONS: Readonly<Record<DaemonClientErrorCode, string>> = {
  eof: 'Connection to daemon closed',
  cancelled: 'Connection cancelled',
  notRunning: 'Daemon is not running',
  connectTimeout: 'Timed out connecting to daemon',
  busy: 'Daemon is at its connection limit',
  requestTimeout: 'Timed out waiting for the daemon',
};

/** Swift `DaemonClientError`, with its `errorDescription`s. */
export class DaemonClientError extends Error {
  readonly code: DaemonClientErrorCode;

  constructor(code: DaemonClientErrorCode, message: string = ERROR_DESCRIPTIONS[code]) {
    super(message);
    this.name = 'DaemonClientError';
    this.code = code;
  }
}

export function isDaemonClientError(
  error: unknown,
  code?: DaemonClientErrorCode,
): error is DaemonClientError {
  return error instanceof DaemonClientError && (code === undefined || error.code === code);
}

/** What to show for a failed request: the backend rejects with a plain object, not an `Error`. */
export function describeRequestError(error: unknown): string {
  if (error instanceof Error) return error.message;
  if (typeof error === 'object' && error !== null && 'message' in error) {
    return String(error.message);
  }
  return String(error);
}

// MARK: - Hex

const HEX_DIGITS = '0123456789abcdef';

/** Swift `Data.hexString`: lowercase, two digits per byte. */
export function hexString(bytes: Uint8Array): string {
  let out = '';
  for (const byte of bytes) out += HEX_DIGITS.charAt(byte >> 4) + HEX_DIGITS.charAt(byte & 0x0f);
  return out;
}

/**
 * Swift `Data(hexString:)`: two digits at a time; a pair that is not hex is skipped, and a lone
 * last digit is a byte of its own.
 */
export function bytesFromHex(hex: string): Uint8Array {
  const out: number[] = [];
  for (let index = 0; index < hex.length; index += 2) {
    const pair = hex.slice(index, index + 2);
    if (/^[0-9a-fA-F]{1,2}$/.test(pair)) out.push(parseInt(pair, 16));
  }
  return Uint8Array.from(out);
}

// MARK: - Byte streams and the line reader

/** Swift `DaemonByteStream`: one connection. `receive` rejects with `eof` once it has closed. */
export interface DaemonByteStream {
  send(data: Uint8Array): Promise<void>;
  receive(): Promise<Uint8Array>;
  close(): void;
}

/** Swift `DaemonTransport`: opens one stream per request or subscription. */
export interface DaemonTransport {
  openStream(): Promise<DaemonByteStream>;
}

const NEWLINE = 0x0a;

/** Swift `DaemonLineReader`: newline-delimited frames out of arbitrary chunks. */
export class DaemonLineReader {
  private buffer = new Uint8Array(0);
  private scanOffset = 0;

  constructor(private readonly stream: DaemonByteStream) {}

  /** The next line without its newline; rejects with `eof` when the stream ends first. */
  async readLine(): Promise<Uint8Array> {
    for (;;) {
      const newline = this.buffer.indexOf(NEWLINE, this.scanOffset);
      if (newline !== -1) {
        const line = this.buffer.slice(this.scanOffset, newline);
        this.scanOffset = newline + 1;
        // Compact when the consumed portion exceeds half the buffer.
        if (this.scanOffset > this.buffer.length / 2) {
          this.buffer = this.buffer.slice(this.scanOffset);
          this.scanOffset = 0;
        }
        return line;
      }
      const chunk = await this.stream.receive();
      const next = new Uint8Array(this.buffer.length + chunk.length);
      next.set(this.buffer);
      next.set(chunk, this.buffer.length);
      this.buffer = next;
    }
  }
}

// MARK: - Parsing (Swift `DaemonClient.parse`)

/** What `parse` returns for a line it cannot decode (`parse_error`) or a type it does not know. */
export interface UnknownResponse {
  readonly type: 'unknown';
  readonly responseType: string;
}

export type ParsedResponse = Response | UnknownResponse;

class DecodeError extends Error {}

type Decoder<T> = (value: unknown, path: string) => T;

function fail(path: string): never {
  throw new DecodeError(path);
}

const string: Decoder<string> = (v, p) => (typeof v === 'string' ? v : fail(p));
const number: Decoder<number> = (v, p) =>
  typeof v === 'number' && Number.isFinite(v) ? v : fail(p);
const boolean: Decoder<boolean> = (v, p) => (typeof v === 'boolean' ? v : fail(p));

function object(v: unknown, p: string): Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v)
    ? (v as Record<string, unknown>)
    : fail(p);
}

/** `decodeIfPresent ?? fallback`: absent or null is the fallback, anything else must decode. */
function optional<T, F>(decode: Decoder<T>, fallback: F): Decoder<T | F> {
  return (v, p) => (v === undefined || v === null ? fallback : decode(v, p));
}

/** Swift `try? decodeIfPresent`: anything that does not decode is null. */
function lenient<T>(decode: Decoder<T>): Decoder<T | null> {
  return (v, p) => {
    if (v === undefined || v === null) return null;
    try {
      return decode(v, p);
    } catch {
      return null;
    }
  };
}

function array<T>(decode: Decoder<T>): Decoder<T[]> {
  return (v, p) =>
    Array.isArray(v) ? v.map((item, i) => decode(item, `${p}[${String(i)}]`)) : fail(p);
}

function record<T>(decode: Decoder<T>): Decoder<Record<string, T>> {
  return (v, p) => {
    const source = object(v, p);
    const out: Record<string, T> = {};
    for (const [key, item] of Object.entries(source)) out[key] = decode(item, `${p}.${key}`);
    return out;
  };
}

function oneOf<T extends string>(values: readonly T[]): Decoder<T> {
  return (v, p) => (values.includes(v as T) ? (v as T) : fail(p));
}

/** A field of `o`, decoded. */
function at<T>(o: Record<string, unknown>, key: string, decode: Decoder<T>, path: string): T {
  return decode(o[key], `${path}.${key}`);
}

const placement: Decoder<SpawnPlacement> = (v, p) => {
  const o = object(v, p);
  return { workspace: at(o, 'workspace', string, p), surface: at(o, 'surface', number, p) };
};

/** Signals are opaque to parsing; a malformed one is dropped as Swift's `try?` drops it. */
const signal: Decoder<SignalSnapshot> = (v, p) => object(v, p) as unknown as SignalSnapshot;

/** Swift accepts every raw status and normalizes legacy ones (`AgentStatus.normalized`). */
const agentStatus: Decoder<AgentEntry['status']> = (v, p) => normalizeAgentStatus(string(v, p));

const triggerSummary: Decoder<TriggerSummary> = (v, p) => {
  const o = object(v, p);
  return {
    on: at(o, 'on', number, p),
    paused: at(o, 'paused', number, p),
    revision: at(o, 'revision', number, p),
    offer_pr_events: at(o, 'offer_pr_events', optional(boolean, false), p),
  };
};

const WORKTREE_STATUSES: readonly WorktreeStatus[] = [
  'active',
  'merging',
  'merged',
  'failed',
  'cleaned',
];

/** Swift `AgentStatusReport.init(from:)`, with its defaults. */
export const decodeAgentStatusReport: Decoder<AgentStatusReport> = (v, p) => {
  const o = object(v, p);
  const report: AgentStatusReport = {
    id: at(o, 'id', string, p),
    name: at(o, 'name', string, p),
    agent_type: at(o, 'agent_type', optional(string, 'unknown'), p),
    status: at(o, 'status', agentStatus, p),
    pid: at(o, 'pid', optional(number, null), p),
    exit_code: at(o, 'exit_code', optional(number, null), p),
    idle_seconds: at(o, 'idle_seconds', optional(number, null), p),
    worktree_id: at(o, 'worktree_id', optional(string, null), p),
    started_at: at(o, 'started_at', optional(string, ''), p),
    suspended: at(o, 'suspended', optional(boolean, false), p),
    signal: at(o, 'signal', lenient(signal), p),
    placement: at(o, 'placement', lenient(placement), p),
  };
  const sessionId = at(o, 'session_id', optional(string, undefined), p);
  const prompt = at(o, 'prompt', optional(string, undefined), p);
  if (sessionId !== undefined) report.session_id = sessionId;
  if (prompt !== undefined) report.prompt = prompt;
  if (o.mode === 'chat') report.mode = 'chat';
  const triggers = at(o, 'triggers', lenient(triggerSummary), p);
  if (triggers !== null) report.triggers = triggers;
  const role = at(o, 'role', optional(string, undefined), p);
  if (role !== undefined) report.role = role;
  return report;
};

/** Swift `AgentEntry.init(from:)` (ManifestModel.swift). */
export const decodeAgentEntry: Decoder<AgentEntry> = (v, p) => {
  const o = object(v, p);
  const suspendedAt = at(o, 'suspendedAt', optional(string, undefined), p);
  const entry: AgentEntry = {
    id: at(o, 'id', string, p),
    name: at(o, 'name', string, p),
    agentType: at(o, 'agentType', string, p),
    status: at(o, 'status', agentStatus, p),
    prompt: at(o, 'prompt', optional(string, null), p),
    startedAt: at(o, 'startedAt', string, p),
    // pu-core infers `suspended` from `suspendedAt` for old manifests.
    suspended: at(o, 'suspended', optional(boolean, suspendedAt !== undefined), p),
    signal: at(o, 'signal', lenient(signal), p),
    placement: at(o, 'placement', lenient(placement), p),
  };
  const optionalFields = {
    completedAt: at(o, 'completedAt', optional(string, undefined), p),
    exitCode: at(o, 'exitCode', optional(number, undefined), p),
    error: at(o, 'error', optional(string, undefined), p),
    pid: at(o, 'pid', optional(number, undefined), p),
    sessionId: at(o, 'sessionId', optional(string, undefined), p),
    suspendedAt,
    command: at(o, 'command', optional(string, undefined), p),
    role: at(o, 'role', optional(string, undefined), p),
  };
  for (const [key, value] of Object.entries(optionalFields)) {
    if (value !== undefined) Object.assign(entry, { [key]: value });
  }
  if (o.mode === 'chat') entry.mode = 'chat';
  const summary = at(o, 'triggerSummary', lenient(triggerSummary), p);
  if (summary !== null) entry.triggerSummary = summary;
  return entry;
};

/** Swift `WorktreeEntry.init(from:)`: `branch`, `path` and the rest are required. */
export const decodeWorktreeEntry: Decoder<WorktreeEntry> = (v, p) => {
  const o = object(v, p);
  const entry: WorktreeEntry = {
    id: at(o, 'id', string, p),
    name: at(o, 'name', string, p),
    path: at(o, 'path', string, p),
    branch: at(o, 'branch', string, p),
    baseBranch: at(o, 'baseBranch', optional(string, null), p),
    parentWorktreeId: at(o, 'parentWorktreeId', optional(string, null), p),
    status: at(o, 'status', oneOf(WORKTREE_STATUSES), p),
    agents: at(o, 'agents', optional(record(decodeAgentEntry), {}), p),
    createdAt: at(o, 'createdAt', string, p),
  };
  const mergedAt = at(o, 'mergedAt', optional(string, undefined), p);
  if (mergedAt !== undefined) entry.mergedAt = mergedAt;
  return entry;
};

const strings = array(string);

const templateInfo: Decoder<TemplateInfo> = (v, p) => {
  const o = object(v, p);
  return {
    name: at(o, 'name', string, p),
    description: at(o, 'description', string, p),
    agent: at(o, 'agent', string, p),
    source: at(o, 'source', string, p),
    variables: at(o, 'variables', optional(strings, []), p),
    command: at(o, 'command', optional(string, null), p),
  };
};

const agentDefInfo: Decoder<AgentDefInfo> = (v, p) => {
  const o = object(v, p);
  const role = at(o, 'role', optional(string, undefined), p);
  return {
    name: at(o, 'name', string, p),
    agent_type: at(o, 'agent_type', string, p),
    template: at(o, 'template', optional(string, null), p),
    inline_prompt: at(o, 'inline_prompt', optional(string, null), p),
    tags: at(o, 'tags', optional(strings, []), p),
    scope: at(o, 'scope', string, p),
    available_in_command_dialog: at(o, 'available_in_command_dialog', optional(boolean, false), p),
    icon: at(o, 'icon', optional(string, null), p),
    command: at(o, 'command', optional(string, null), p),
    ...(role === undefined ? {} : { role }),
  };
};

const swarmDefInfo: Decoder<SwarmDefInfo> = (v, p) => {
  const o = object(v, p);
  return {
    name: at(o, 'name', string, p),
    worktree_count: at(o, 'worktree_count', number, p),
    worktree_template: at(o, 'worktree_template', optional(string, ''), p),
    roster: at(
      o,
      'roster',
      array((entry, q) => {
        const r = object(entry, q);
        return {
          agent_def: at(r, 'agent_def', string, q),
          role: at(r, 'role', string, q),
          quantity: at(r, 'quantity', optional(number, 1), q),
        };
      }),
      p,
    ),
    include_terminal: at(o, 'include_terminal', optional(boolean, false), p),
    scope: at(o, 'scope', string, p),
  };
};

type Variant<K extends Response['type']> = Extract<Response, { type: K }>;
type VariantDecoder<K extends Response['type']> = (o: Record<string, unknown>) => Variant<K>;

/** The message passed through unchanged once its `type` is known (no field the app reads). */
function passthrough<K extends Response['type']>(): VariantDecoder<K> {
  return (o) => o as Variant<K>;
}

const IDENTITY_FIELDS = [
  'project_id',
  'remote_key',
  'remote_url',
  'default_branch',
  'current_branch',
  'head',
  'git_identity_error',
] as const;

/**
 * One root's git identity (MESH-PROJ.1): its root plus whichever identity fields the daemon
 * sent. A field that is absent stays absent; one that is not a string is dropped.
 */
const projectIdentityEntry: Decoder<ProjectIdentityEntry> = (v, p) => {
  const o = object(v, p);
  const entry: Record<string, string | null> = { project_root: at(o, 'project_root', string, p) };
  for (const field of IDENTITY_FIELDS) {
    if (field in o) entry[field] = lenient(string)(o[field], `${p}.${field}`);
  }
  return entry as unknown as ProjectIdentityEntry;
};

/** A C1 identity: whichever identity fields the daemon sent, each dropped if not a string. */
const projectGitIdentity: Decoder<ProjectGitIdentity> = (v, p) => {
  const o = object(v, p);
  const identity: Record<string, string | null> = {};
  for (const field of IDENTITY_FIELDS) {
    if (field in o) identity[field] = lenient(string)(o[field], `${p}.${field}`);
  }
  return identity;
};

// MARK: Protocol 24 (C4 to C6), each read leniently in DECODERS.

/** `publish_project_result` (C4): the published root, its new identity and the branch pushed. */
const decodePublishProjectResultVariant: VariantDecoder<'publish_project_result'> = (o) => ({
  type: 'publish_project_result',
  project_root: at(o, 'project_root', string, '$'),
  identity: at(o, 'identity', projectGitIdentity, '$'),
  pushed_branch: at(o, 'pushed_branch', lenient(string), '$'),
});

/** `suggested_clone_dir` (C5): where a clone would go by default. */
const decodeSuggestedCloneDirVariant: VariantDecoder<'suggested_clone_dir'> = (o) => ({
  type: 'suggested_clone_dir',
  path: at(o, 'path', string, '$'),
});

const CLONE_PHASES = [
  'connecting',
  'receiving',
  'resolving',
  'checkout',
] as const satisfies readonly ClonePhase[];

/** `clone_progress` (C5); `percent` is null while git reports none, absent or not. */
const decodeCloneProgressVariant: VariantDecoder<'clone_progress'> = (o) => {
  const percent = at(o, 'percent', lenient(number), '$');
  return {
    type: 'clone_progress',
    request_id: at(o, 'request_id', string, '$'),
    phase: at(o, 'phase', oneOf(CLONE_PHASES), '$'),
    percent: percent === null ? null : Math.min(100, Math.max(0, Math.round(percent))),
  };
};

/** `clone_project_result` (C5): the registered checkout and its identity. */
const decodeCloneProjectResultVariant: VariantDecoder<'clone_project_result'> = (o) => ({
  type: 'clone_project_result',
  request_id: at(o, 'request_id', string, '$'),
  project_root: at(o, 'project_root', string, '$'),
  identity: at(o, 'identity', projectGitIdentity, '$'),
});

/** `worktree_fetch_failed` (C6): the base could not be fetched and nothing was created. */
const decodeWorktreeFetchFailedVariant: VariantDecoder<'worktree_fetch_failed'> = (o) => ({
  type: 'worktree_fetch_failed',
  project_root: at(o, 'project_root', string, '$'),
  base: at(o, 'base', string, '$'),
  reason: at(o, 'reason', string, '$'),
  local_tip: at(o, 'local_tip', lenient(string), '$'),
});

/** `value` read with the `DECODERS` entry for `type`, or null when it is not one. */
function decodeOne<K extends Response['type']>(
  type: K,
  decode: VariantDecoder<K>,
  value: unknown,
): Variant<K> | null {
  try {
    const o = object(value, '$');
    return o.type === type ? decode(o) : null;
  } catch (error) {
    if (error instanceof DecodeError) return null;
    throw error;
  }
}

/** `publish_project_result` (C4), or null when `value` is not one. */
export function decodePublishProjectResult(value: unknown): PublishProjectResult | null {
  return decodeOne('publish_project_result', decodePublishProjectResultVariant, value);
}

/** `suggested_clone_dir` (C5), or null when `value` is not one. */
export function decodeSuggestedCloneDir(value: unknown): SuggestedCloneDir | null {
  return decodeOne('suggested_clone_dir', decodeSuggestedCloneDirVariant, value);
}

/** One reply a `clone_project` stream carries: progress, the result, or the daemon's refusal. */
export type CloneFrame =
  | CloneProgress
  | CloneProjectResult
  | { readonly type: 'error'; readonly code: string; readonly message: string };

/**
 * One frame of a `clone_project` stream (C5). Null for anything else, including a phase this
 * client does not know.
 */
export function decodeCloneFrame(value: unknown): CloneFrame | null {
  try {
    const o = object(value, '$');
    switch (o.type) {
      case 'clone_progress':
        return decodeCloneProgressVariant(o);
      case 'clone_project_result':
        return decodeCloneProjectResultVariant(o);
      case 'error':
        return {
          type: 'error',
          code: at(o, 'code', lenient(string), '$') ?? '',
          message: at(o, 'message', lenient(string), '$') ?? '',
        };
      default:
        return null;
    }
  } catch (error) {
    if (error instanceof DecodeError) return null;
    throw error;
  }
}

/** `worktree_fetch_failed` (C6), or null when `value` is not one. */
export function decodeWorktreeFetchFailed(value: unknown): WorktreeFetchFailed | null {
  return decodeOne('worktree_fetch_failed', decodeWorktreeFetchFailedVariant, value);
}

/**
 * `projects_changed` with each root's git identity (`identities`) when the daemon sends it. A
 * daemon without the identity push leaves the field undefined, so the app reads identities from
 * `inventory(kind: projects)` instead.
 */
type ProjectsChangedWire = Variant<'projects_changed'> & {
  readonly identities?: Array<ProjectIdentityEntry> | null;
};

function decodeProjectsChanged(o: Record<string, unknown>): ProjectsChangedWire {
  const identities = at(o, 'identities', optional(array(projectIdentityEntry), undefined), '$');
  return {
    type: 'projects_changed',
    projects: at(o, 'projects', strings, '$'),
    ...(identities === undefined ? {} : { identities }),
  };
}

const statusPayload = (o: Record<string, unknown>) => ({
  worktrees: at(o, 'worktrees', optional(array(decodeWorktreeEntry), []), '$'),
  agents: at(o, 'agents', optional(array(decodeAgentStatusReport), []), '$'),
});

/**
 * Every response type, so `tsc` fails when the protocol gains one. Decoded field by field where
 * the app's state reads the message; passed through where only its type matters here.
 */
const DECODERS: { readonly [K in Response['type']]: VariantDecoder<K> } = {
  // Only `pu` asks for these two.
  caller: passthrough(),
  audit: passthrough(),
  inventory: passthrough(),
  machine_stats: passthrough(),
  agent_resolved: passthrough(),
  push_devices: passthrough(),
  push_test_result: passthrough(),
  // Protocol 24 (C4 to C6).
  publish_project_result: decodePublishProjectResultVariant,
  suggested_clone_dir: decodeSuggestedCloneDirVariant,
  clone_progress: decodeCloneProgressVariant,
  clone_project_result: decodeCloneProjectResultVariant,
  worktree_fetch_failed: decodeWorktreeFetchFailedVariant,
  project_order: (o) => ({
    type: 'project_order',
    project_roots: at(o, 'project_roots', strings, '$'),
  }),
  health_report: (o) => ({
    type: 'health_report',
    pid: at(o, 'pid', number, '$'),
    uptime_seconds: at(o, 'uptime_seconds', number, '$'),
    protocol_version: at(o, 'protocol_version', number, '$'),
    projects: at(o, 'projects', optional(strings, []), '$'),
    agent_count: at(o, 'agent_count', optional(number, 0), '$'),
  }),
  machine_home: (o) => ({
    type: 'machine_home',
    scope: at(o, 'scope', string, '$'),
    cwd: at(o, 'cwd', string, '$'),
    available: at(o, 'available', boolean, '$'),
  }),
  init_result: (o) => ({ type: 'init_result', created: at(o, 'created', boolean, '$') }),
  project_removed: passthrough(),
  worktree_migration: passthrough(),
  projects_subscribed: () => ({ type: 'projects_subscribed' }),
  projects_changed: decodeProjectsChanged,
  spawn_result: (o) => ({
    type: 'spawn_result',
    worktree_id: at(o, 'worktree_id', optional(string, null), '$'),
    agent_id: at(o, 'agent_id', string, '$'),
    status: at(o, 'status', agentStatus, '$'),
  }),
  status_report: (o) => ({ type: 'status_report', ...statusPayload(o) }),
  agent_status: (o) => ({ type: 'agent_status', ...decodeAgentStatusReport(o, '$') }),
  kill_result: passthrough(),
  suspend_result: passthrough(),
  resume_result: passthrough(),
  logs_result: passthrough(),
  read_result: passthrough(),
  conversation: passthrough(),
  conversation_subscribed: passthrough(),
  conversation_update: passthrough(),
  conversation_sent: passthrough(),
  conversation_receipt: passthrough(),
  conversation_updates: passthrough(),
  conversation_action_result: passthrough(),
  conversation_review_sources: passthrough(),
  conversation_attachment_data: (o) => ({
    type: 'conversation_attachment_data',
    data_base64: at(o, 'data_base64', string, '$'),
  }),
  conversation_plan: passthrough(),
  // Only a phone asks for it.
  conversation_signed: passthrough(),
  own_tool_phone: passthrough(),
  own_tool_phones: passthrough(),
  // Batches: the backend puts them together, so none reaches the page.
  conversation_items: passthrough(),
  data_chunk: passthrough(),
  inventory_rows: passthrough(),
  read_records: passthrough(),
  agent_health_report: passthrough(),
  attach_ready: (o) => ({
    type: 'attach_ready',
    buffered_bytes: at(o, 'buffered_bytes', number, '$'),
  }),
  resync: () => ({ type: 'resync' }),
  pty_size: (o) => ({
    type: 'pty_size',
    cols: at(o, 'cols', number, '$'),
    rows: at(o, 'rows', number, '$'),
    owner_client_id: at(o, 'owner_client_id', optional(string, null), '$'),
  }),
  output: (o) => ({
    type: 'output',
    agent_id: at(o, 'agent_id', string, '$'),
    data: at(o, 'data', string, '$'),
  }),
  // Browser panes stream through the backend (`src-tauri/src/browser/`), which decodes them;
  // a one-shot browser reply is read only by its type and tab.
  browser_tab: passthrough(),
  browser_tabs: passthrough(),
  browser_snapshot: passthrough(),
  browser_screenshot: passthrough(),
  pictures: passthrough(),
  browser_console: passthrough(),
  browser_eval_result: passthrough(),
  browser_attached: passthrough(),
  browser_frame: passthrough(),
  browser_tab_state: passthrough(),
  browser_tab_closed: passthrough(),
  // Simulators, read whole by the pane that shows one.
  sim: passthrough(),
  sim_list: passthrough(),
  sim_snapshot: passthrough(),
  sim_screenshot: passthrough(),
  sim_picked: passthrough(),
  sim_recording: passthrough(),
  sim_apps: passthrough(),
  sim_logs: passthrough(),
  sim_attached: passthrough(),
  sim_frame: passthrough(),
  sim_state: passthrough(),
  sim_closed: passthrough(),
  workspace_subscribed: () => ({ type: 'workspace_subscribed' }),
  workspace_event: passthrough(),
  workspace_result: passthrough(),
  status_subscribed: () => ({ type: 'status_subscribed' }),
  status_event: (o) => ({ type: 'status_event', ...statusPayload(o) }),
  rename_result: passthrough(),
  agent_triggers: passthrough(),
  create_worktree_result: (o) => ({
    type: 'create_worktree_result',
    worktree_id: at(o, 'worktree_id', string, '$'),
  }),
  delete_worktree_result: passthrough(),
  template_list: (o) => ({
    type: 'template_list',
    templates: at(o, 'templates', array(templateInfo), '$'),
  }),
  template_detail: (o) => ({
    type: 'template_detail',
    name: at(o, 'name', string, '$'),
    description: at(o, 'description', string, '$'),
    agent: at(o, 'agent', string, '$'),
    body: at(o, 'body', string, '$'),
    source: at(o, 'source', string, '$'),
    variables: at(o, 'variables', optional(strings, []), '$'),
    command: at(o, 'command', optional(string, null), '$'),
  }),
  agent_def_list: (o) => ({
    type: 'agent_def_list',
    agent_defs: at(o, 'agent_defs', array(agentDefInfo), '$'),
  }),
  agent_def_detail: passthrough(),
  role_list: passthrough(),
  computer_trust: passthrough(),
  agents_whose: passthrough(),
  conversation_computer: passthrough(),
  own_tools: passthrough(),
  own_tool: passthrough(),
  own_tools_found: passthrough(),
  own_tool_sign_in_at: passthrough(),
  own_tool_catalog: passthrough(),
  own_tool_progress: passthrough(),
  own_tool_asks: passthrough(),
  own_tool_asked: passthrough(),
  own_tool_uses: passthrough(),
  own_tool_signs: passthrough(),
  own_tool_signed: passthrough(),
  own_tool_window: passthrough(),
  own_tool_result: passthrough(),
  // Agent skills (the Agents & skills page's Skills section).
  skill_list: passthrough(),
  skill_detail: passthrough(),
  skill_import_result: passthrough(),
  swarm_def_list: (o) => ({
    type: 'swarm_def_list',
    swarm_defs: at(o, 'swarm_defs', array(swarmDefInfo), '$'),
  }),
  swarm_def_detail: passthrough(),
  run_swarm_result: (o) => ({
    type: 'run_swarm_result',
    spawned_agents: at(o, 'spawned_agents', strings, '$'),
  }),
  run_swarm_partial: passthrough(),
  global_agent_settings_report: passthrough(),
  config_report: passthrough(),
  trigger_presets: passthrough(),
  trigger_preset: passthrough(),
  commit_checks: passthrough(),
  gate_result: passthrough(),
  diff_result: passthrough(),
  worktree_changes: passthrough(),
  host_branch: passthrough(),
  pulse_report: passthrough(),
  fs_list_result: passthrough(),
  fs_stat_result: (o) => ({
    type: 'fs_stat_result',
    path: at(o, 'path', string, '$'),
    exists: at(o, 'exists', boolean, '$'),
    is_dir: at(o, 'is_dir', boolean, '$'),
    size: at(o, 'size', number, '$'),
    modified_ms: at(o, 'modified_ms', number, '$'),
    supports_exclusive_create: at(o, 'supports_exclusive_create', optional(boolean, false), '$'),
  }),
  fs_read_result: (o) => ({
    type: 'fs_read_result',
    path: at(o, 'path', string, '$'),
    data_base64: at(o, 'data_base64', string, '$'),
    size: at(o, 'size', number, '$'),
    modified_ms: at(o, 'modified_ms', number, '$'),
    truncated: at(o, 'truncated', boolean, '$'),
  }),
  fs_write_result: (o) => ({
    type: 'fs_write_result',
    path: at(o, 'path', string, '$'),
    size: at(o, 'size', number, '$'),
    modified_ms: at(o, 'modified_ms', number, '$'),
  }),
  fs_subscribed: () => ({ type: 'fs_subscribed' }),
  fs_event: passthrough(),
  attach_file_result: passthrough(),
  git_exec_result: passthrough(),
  recover_run_result: passthrough(),
  mesh_result: passthrough(),
  mesh_policy_result: passthrough(),
  mesh_admin_check_result: passthrough(),
  // Answered only to another admin's daemon (plan A7).
  mesh_root_key_result: passthrough(),
  mesh_peers_result: passthrough(),
  mesh_presence_result: passthrough(),
  // A device's own session and grants (C2.1); answered only on a device channel.
  device_hello: passthrough(),
  device_grants: passthrough(),
  mesh_admin_result: passthrough(),
  update_status: passthrough(),
  // Sent only to the backend's own registration (`src-tauri/src/remote_update.rs`).
  app_update_requested: passthrough(),
  mesh_effective_grants_result: passthrough(),
  // Hub mesh P7 (MESH-PLACE): the location picker's data.
  project_locations: passthrough(),
  // Hub mesh P7 (MESH-MIRROR): bundle lines between daemons; no app reads them.
  mirror_push_ready: passthrough(),
  mirror_chunk: passthrough(),
  mirror_done: passthrough(),
  mesh_invite_result: passthrough(),
  mesh_pending_result: passthrough(),
  mesh_join_result: passthrough(),
  project_settings_result: passthrough(),
  mesh_join_claim_result: passthrough(),
  ok: () => ({ type: 'ok' }),
  shutting_down: () => ({ type: 'shutting_down' }),
  error: (o) => ({
    type: 'error',
    code: at(o, 'code', string, '$'),
    message: at(o, 'message', string, '$'),
  }),
};

const PARSE_ERROR: UnknownResponse = { type: 'unknown', responseType: 'parse_error' };

/**
 * Swift `DaemonClient.parse`: one line of daemon JSON. A line that is not JSON, or whose known
 * type does not decode, is `unknown("parse_error")`; a type this build does not know is
 * `unknown(<type>)`.
 */
export function parseDaemonResponse(line: Uint8Array | string): ParsedResponse {
  let value: unknown;
  try {
    value = JSON.parse(typeof line === 'string' ? line : new TextDecoder().decode(line));
  } catch {
    return PARSE_ERROR;
  }
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return PARSE_ERROR;
  const o = value as Record<string, unknown>;
  if (typeof o.type !== 'string') return PARSE_ERROR;
  if (!Object.hasOwn(DECODERS, o.type)) return { type: 'unknown', responseType: o.type };
  const decode = DECODERS[o.type as Response['type']] as (o: Record<string, unknown>) => Response;
  try {
    return decode(o);
  } catch (error) {
    if (error instanceof DecodeError) return PARSE_ERROR;
    throw error;
  }
}

// MARK: - A line-framed client over a transport

/** The default request timeout (Swift `DaemonClient.send`'s per-request budget). */
export const DEFAULT_REQUEST_TIMEOUT_MS = 30_000;

/**
 * Swift `DaemonClient(transport:)`: one stream per request, the request as a JSON line, the first
 * reply line parsed. A stream that ends first rejects with `eof`; one that never answers with
 * `requestTimeout`.
 */
export class DaemonClient {
  constructor(readonly transport: DaemonTransport) {}

  async send(
    request: Request,
    timeoutMs: number = DEFAULT_REQUEST_TIMEOUT_MS,
  ): Promise<ParsedResponse> {
    const stream = await this.transport.openStream();
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      await stream.send(new TextEncoder().encode(JSON.stringify(request) + '\n'));
      const timeout = new Promise<never>((_, reject) => {
        timer = setTimeout(() => {
          reject(new DaemonClientError('requestTimeout'));
        }, timeoutMs);
      });
      const line = await Promise.race([new DaemonLineReader(stream).readLine(), timeout]);
      return parseDaemonResponse(line);
    } finally {
      clearTimeout(timer);
      stream.close();
    }
  }
}
