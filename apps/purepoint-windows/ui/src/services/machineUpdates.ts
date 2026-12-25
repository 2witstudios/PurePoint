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
import type { Request, Response } from '../protocol';

/** How often a running update is read. */
export const UPDATE_POLL_MS = 2_000;
/** The same, of a machine that has been silent for longer than a restart takes. */
export const SILENT_POLL_MS = 15_000;

/** One request to this PC's daemon: its reply, or why there is none. */
export type SendRequest = (
  request: Request,
) => Promise<{ response: Response; refusal: null } | { response: null; refusal: DaemonRefusal }>;

export class MachineUpdates {
  /** The last update known of each machine, by member ID. */
  readonly store: StoreApi<{ readonly known: ReadonlyMap<string, KnownUpdate> }> = createStore<{
    readonly known: ReadonlyMap<string, KnownUpdate>;
  }>()(() => ({ known: new Map() }));
  private readonly send: SendRequest;
  private readonly following = new Set<string>();

  constructor(send: SendRequest) {
    this.send = send;
  }

  private get(member: string): KnownUpdate | undefined {
    return this.store.getState().known.get(member);
  }

  private set(member: string, update: KnownUpdate): void {
    this.store.setState(({ known }) => ({ known: new Map(known).set(member, update) }));
  }

  /** Ask `member`, which runs version `from`, to install the latest release, and follow it. */
  async update(member: string, from: string | null): Promise<void> {
    if (this.get(member)?.kind === 'asking') return;
    this.set(member, { kind: 'asking' });
    const { response, refusal } = await this.send({ type: 'mesh_update', member, version: null });
    if (response?.type === 'update_status') {
      if (response.update === null) {
        this.set(member, { kind: 'started', from });
        return;
      }
      this.set(member, { kind: 'record', update: response.update, silentSeconds: 0 });
      await this.follow(member);
      return;
    }
    this.set(member, {
      kind: 'refused',
      refusal: refusal ?? { code: '', message: "The daemon's answer could not be read." },
      from,
    });
    // It may have started all the same, when only the answer was lost.
    await this.refresh(member);
  }

  /** Read `member`'s last update, and follow it if it still runs. */
  async refresh(member: string): Promise<void> {
    if (this.following.has(member) || this.get(member)?.kind === 'asking') return;
    const { response } = await this.send({ type: 'mesh_update_status', member });
    if (response?.type !== 'update_status' || response.update === null) return;
    const { update } = response;
    const known = this.get(member);
    if (known?.kind === 'asking') return;
    // What was just refused or started here is newer than a finished record.
    const newer = known?.kind === 'refused' || known?.kind === 'started';
    if (newer && !isUpdateRunning(update)) return;
    this.set(member, { kind: 'record', update, silentSeconds: 0 });
    await this.follow(member);
  }

  private async follow(member: string): Promise<void> {
    if (this.following.has(member)) return;
    this.following.add(member);
    let answeredAt = Date.now();
    try {
      for (;;) {
        const known = this.get(member);
        if (known?.kind !== 'record' || !isUpdateRunning(known.update)) return;
        const silent = known.silentSeconds >= UPDATE_SILENT_SECONDS;
        await new Promise((resolve) =>
          setTimeout(resolve, silent ? SILENT_POLL_MS : UPDATE_POLL_MS),
        );
        const { response } = await this.send({ type: 'mesh_update_status', member });
        // Another update was asked for meanwhile: this answer is about the one before.
        if (this.get(member) !== known) continue;
        if (response?.type === 'update_status' && response.update !== null) {
          answeredAt = Date.now();
          this.set(member, { kind: 'record', update: response.update, silentSeconds: 0 });
        } else {
          const silentSeconds = Math.floor((Date.now() - answeredAt) / 1000);
          this.set(member, { ...known, silentSeconds });
        }
      }
    } finally {
      this.following.delete(member);
    }
  }
}
