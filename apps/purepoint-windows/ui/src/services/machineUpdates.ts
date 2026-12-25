// The updates this PC asked other machines for (MESH-ADMIN), and the ones their pages show.
//
// The machine keeps the record (`UpdateState`), so a page that opens reads it (`refresh`), whoever
// asked and whatever closed since. While one runs it is read again every two seconds, whether or not
// the page is open. A machine that restarts doesn't answer for a while: the last phase stays, and
// after three silent minutes its page says so (`model/machineUpdate.ts`). It is still asked then,
// less often, so the page says how it went once the machine is back.
import { createStore, type StoreApi } from 'zustand/vanilla';
import {
  type KnownUpdate,
  UPDATE_SILENT_SECONDS,
  isUpdateRunning,
} from '../model/machineUpdate.ts';
import type { DaemonRefusal } from '../model/meshMachines.ts';
import type { Request, Response, UpdateState } from '../protocol';

/** How often a running update is read. */
export const UPDATE_POLL_MS = 2_000;
/** The same, of a machine that has been silent for longer than a restart takes. */
export const SILENT_POLL_MS = 15_000;

/** One request to this PC's daemon: its reply, or why there is none. */
export type SendRequest = (request: Request) => Promise<
  | { response: Response; refusal: null }
  /** `lost`: this PC's own daemon was asked, and gave no answer that could be read. */
  | { response: null; refusal: DaemonRefusal; lost?: boolean }
>;

/** This PC's daemon asked the machine, and doesn't know what became of it. Other codes are a no. */
const LOST_ANSWER: ReadonlySet<string> = new Set(['ANSWER_LOST', 'TIMEOUT']);
/** How far apart the clocks of two machines may be. */
const CLOCK_SECONDS = 60;

/** An update asked for whose answer was lost: it may have started, and be over by now. */
interface Attempt {
  /** The last record known of the machine before. */
  readonly previous: string | null;
  /** Unix seconds here. */
  readonly asked: number;
}

/** Whether `update` is the one `attempt` started; the same rule as in MachineUpdates.swift. */
const isFrom = (attempt: Attempt, update: UpdateState): boolean =>
  update.id !== attempt.previous && update.started_at >= attempt.asked - CLOCK_SECONDS;

/** What only this class needs to know of one machine. */
interface Tracked {
  /** The newest request whose outcome is on its page. An answer to an earlier one is dropped. */
  request: number;
  /** The ID of the update it last told of. */
  seen: string | null;
  /** Set while the page shows that the answer to this was lost. */
  lost: Attempt | null;
  /** The loop that follows its running update; a newer one takes over. */
  follower: object | null;
}

export class MachineUpdates {
  /** The last update known of each machine, by member ID. */
  readonly store: StoreApi<{ readonly known: ReadonlyMap<string, KnownUpdate> }> = createStore<{
    readonly known: ReadonlyMap<string, KnownUpdate>;
  }>()(() => ({ known: new Map() }));
  private readonly send: SendRequest;
  private readonly tracked = new Map<string, Tracked>();
  private requests = 0;

  constructor(send: SendRequest) {
    this.send = send;
  }

  private get(member: string): KnownUpdate | undefined {
    return this.store.getState().known.get(member);
  }

  private set(member: string, update: KnownUpdate): void {
    this.store.setState(({ known }) => ({ known: new Map(known).set(member, update) }));
  }

  private track(member: string): Tracked {
    let tracked = this.tracked.get(member);
    if (tracked === undefined) {
      tracked = { request: 0, seen: null, lost: null, follower: null };
      this.tracked.set(member, tracked);
    }
    return tracked;
  }

  /** Ask `member`, which runs version `from`, to install the latest release, and follow it. */
  async update(member: string, from: string | null): Promise<void> {
    if (this.get(member)?.kind === 'asking') return;
    const tracked = this.track(member);
    tracked.request = ++this.requests;
    tracked.lost = null;
    tracked.follower = null;
    const attempt = { previous: tracked.seen, asked: Math.floor(Date.now() / 1000) };
    this.set(member, { kind: 'asking' });
    const reply = await this.send({ type: 'mesh_update', member, version: null });
    const { response, refusal } = reply;
    if (response?.type === 'update_status') {
      if (response.update === null) {
        this.set(member, { kind: 'started', from });
        return;
      }
      await this.show(member, response.update);
      return;
    }
    this.set(member, {
      kind: 'refused',
      refusal: refusal ?? { code: '', message: "The daemon's answer could not be read." },
      from,
    });
    if (reply.refusal !== null && reply.lost !== true && !LOST_ANSWER.has(reply.refusal.code)) {
      return;
    }
    tracked.lost = attempt;
    await this.refresh(member);
  }

  /** Read `member`'s last update, and follow it if it still runs. */
  async refresh(member: string): Promise<void> {
    const tracked = this.track(member);
    if (tracked.follower !== null || this.get(member)?.kind === 'asking') return;
    const request = ++this.requests;
    const { response } = await this.send({ type: 'mesh_update_status', member });
    if (response?.type !== 'update_status' || request < tracked.request) return;
    tracked.request = request;
    const { update } = response;
    if (update === null) return;
    // A refusal is newer than a finished record, unless that is how the update went whose answer
    // was lost.
    if (this.get(member)?.kind === 'refused' && !isUpdateRunning(update)) {
      if (tracked.lost === null || !isFrom(tracked.lost, update)) {
        tracked.seen = update.id;
        return;
      }
    }
    await this.show(member, update);
  }

  /** `member` told of `update`: show it, and follow it from now if it runs. */
  private async show(member: string, update: UpdateState): Promise<void> {
    this.track(member).seen = update.id;
    this.set(member, { kind: 'record', update, silentSeconds: 0 });
    if (isUpdateRunning(update)) await this.follow(member, update);
  }

  private async follow(member: string, running: UpdateState): Promise<void> {
    const tracked = this.track(member);
    const follower = {};
    tracked.follower = follower;
    let update = running;
    let answeredAt = Date.now();
    let silentSeconds = 0;
    while (isUpdateRunning(update)) {
      const wait = silentSeconds >= UPDATE_SILENT_SECONDS ? SILENT_POLL_MS : UPDATE_POLL_MS;
      await new Promise((resolve) => setTimeout(resolve, wait));
      if (tracked.follower !== follower) return;
      const request = ++this.requests;
      const { response } = await this.send({ type: 'mesh_update_status', member });
      if (tracked.follower !== follower) return;
      tracked.request = request;
      if (response?.type === 'update_status' && response.update !== null) {
        update = response.update;
        tracked.seen = update.id;
        answeredAt = Date.now();
      }
      silentSeconds = Math.floor((Date.now() - answeredAt) / 1000);
      this.set(member, { kind: 'record', update, silentSeconds });
    }
    tracked.follower = null;
  }
}
