// The person's own tools on every computer (TOOL-7), each list read from the daemon that keeps it
// and followed while the page is open. The Mac's counterpart is State/ToolsState.swift.
import { createStore, type StoreApi } from 'zustand/vanilla';
import type { FoundTool, OwnTool, OwnToolInfo, Request, Response } from '../protocol';
import { refusalText } from '../model/meshErrors.ts';
import {
  isSamePlace,
  listedTool,
  splitCommand,
  type ListedTool,
  type ToolPlace,
} from '../model/ownTools.ts';
import {
  type DaemonRequester,
  describeRequestError,
  localDaemonClient,
} from '../services/daemonConnection.ts';
import { machineDaemonClient } from '../services/machines.ts';
import { openExternal } from '../services/opener.ts';
import { tauriSignInReturn, type SignInReturn } from '../services/signIn.ts';

/** One computer's tools. */
export interface PlaceTools {
  readonly place: ToolPlace;
  readonly tools: readonly ListedTool[];
  /** Whether they have been read, or tried, once. */
  readonly loaded: boolean;
  /** Why they could not be read. */
  readonly failure: string | null;
}

export interface ToolsFields {
  readonly places: readonly PlaceTools[];
  /** The sign-ins the person has open in their browser, by tool: where each comes back to. */
  readonly signingIn: ReadonlyMap<string, string>;
}

/** How soon a computer that didn't answer is asked again. */
const AGAIN_MS = 5000;

const byName = (a: ListedTool, b: ListedTool) => a.info.tool.name.localeCompare(b.info.tool.name);

export class ToolsState {
  readonly store: StoreApi<ToolsFields> = createStore<ToolsFields>()(() => ({
    places: [],
    signingIn: new Map(),
  }));
  private readonly clientFor: (machineId: string | null) => DaemonRequester;
  private readonly back: SignInReturn;
  private readonly openUrl: (url: string) => void;
  /** What follows each computer, by its ID. */
  private readonly followed = new Map<string | null, { stopped: boolean }>();
  private isFollowing = false;

  constructor(
    options: {
      clientFor?: (machineId: string | null) => DaemonRequester;
      back?: SignInReturn;
      openUrl?: (url: string) => void;
    } = {},
  ) {
    this.clientFor =
      options.clientFor ?? ((id) => (id === null ? localDaemonClient : machineDaemonClient(id)));
    this.back = options.back ?? tauriSignInReturn;
    this.openUrl = options.openUrl ?? openExternal;
  }

  get places(): readonly PlaceTools[] {
    return this.store.getState().places;
  }

  get tools(): readonly ListedTool[] {
    return this.places.flatMap(({ tools }) => tools);
  }

  // MARK: Lists

  /** These are the computers there are. What was read of one stays while it is away. */
  setPlaces(places: readonly ToolPlace[]): void {
    this.store.setState({
      places: places.map((place) => {
        const known = this.places.find((other) => isSamePlace(other.place, place));
        return {
          place,
          tools: known?.tools.map(({ info }) => listedTool(place, info)) ?? [],
          loaded: known?.loaded ?? false,
          failure: place.isReachable ? (known?.failure ?? null) : null,
        };
      }),
    });
    if (this.isFollowing) this.followPlaces();
  }

  /** Keep the lists as they are on each computer, until the returned function is called. */
  follow(): () => void {
    this.isFollowing = true;
    this.followPlaces();
    return () => {
      this.isFollowing = false;
      for (const following of this.followed.values()) following.stopped = true;
      this.followed.clear();
    };
  }

  private followPlaces(): void {
    const reachable = this.places.filter(({ place }) => place.isReachable);
    const ids = new Set(reachable.map(({ place }) => place.machineId));
    for (const [id, following] of this.followed) {
      if (ids.has(id)) continue;
      following.stopped = true;
      this.followed.delete(id);
    }
    for (const id of ids) {
      if (this.followed.has(id)) continue;
      const following = { stopped: false };
      this.followed.set(id, following);
      void this.followPlace(id, following);
    }
  }

  private async followPlace(
    id: string | null,
    following: { readonly stopped: boolean },
  ): Promise<void> {
    // Read through a call: it changes while a request is under way.
    const isOver = () => following.stopped;
    let after: string | undefined;
    while (!isOver()) {
      try {
        const answer = await this.ask(id, { type: 'own_tool_list', ...(after && { after }) });
        if (isOver()) return;
        if (answer.type !== 'own_tools') throw new Error('Unexpected reply from the daemon');
        if (answer.revision !== after) this.setTools(id, answer.tools);
        after = answer.revision;
      } catch (error) {
        if (isOver()) return;
        this.patch(id, { loaded: true, failure: describeRequestError(error) });
        after = undefined;
        await new Promise((resolve) => setTimeout(resolve, AGAIN_MS));
      }
    }
  }

  private patch(id: string | null, changes: Partial<PlaceTools>): void {
    this.store.setState(({ places }) => ({
      places: places.map((of) => (of.place.machineId === id ? { ...of, ...changes } : of)),
    }));
  }

  private setTools(id: string | null, infos: readonly OwnToolInfo[]): void {
    const place = this.places.find((of) => of.place.machineId === id)?.place;
    if (place === undefined) return;
    const tools = infos.map((info) => listedTool(place, info)).sort(byName);
    this.patch(id, { tools, loaded: true, failure: null });
  }

  /** `info` is what one of them is now, called `before` until then. */
  private setTool(place: ToolPlace, info: OwnToolInfo, before = info.tool.name): ListedTool {
    const others = this.places
      .find((of) => isSamePlace(of.place, place))
      ?.tools.filter((tool) => ![before, info.tool.name].includes(tool.info.tool.name));
    this.setTools(place.machineId, [...(others ?? []).map((tool) => tool.info), info]);
    return listedTool(place, info);
  }

  private async ask(id: string | null, request: Request): Promise<Response> {
    const response = await this.clientFor(id).send(request);
    if (response.type === 'error') throw new Error(refusalText(response));
    return response;
  }

  private async askForTool(place: ToolPlace, request: Request): Promise<ListedTool> {
    const response = await this.ask(place.machineId, request);
    if (response.type !== 'own_tool') throw new Error('Unexpected reply from the daemon');
    return this.setTool(place, response.tool);
  }

  // MARK: Changes

  /** The tool as its computer has it now; null when it is gone. */
  async read({ place, info }: ListedTool): Promise<ListedTool | null> {
    const answer = await this.ask(place.machineId, { type: 'own_tool_list' });
    if (answer.type !== 'own_tools') throw new Error('Unexpected reply from the daemon');
    const now = answer.tools.find(({ tool }) => tool.name === info.tool.name);
    return now === undefined ? null : listedTool(place, now);
  }

  /** Keep `tool` on `place`: a new one, or in the place of `change`. */
  save(
    place: ToolPlace,
    tool: OwnTool,
    secrets: Readonly<Record<string, string>> = {},
    change?: string,
  ): Promise<ListedTool> {
    return this.askForTool(place, {
      type: 'own_tool_save',
      tool,
      secrets,
      ...(change !== undefined && { change }),
    });
  }

  /** Have `secret` fetched with the command `line` each time the tool starts; null: no longer. */
  async fetch({ place, info }: ListedTool, secret: string, line: string | null): Promise<void> {
    const { name, runs } = info.tool;
    const from =
      line === null ? {} : { from: { from: 'command', run: splitCommand(line) } as const };
    await this.askForTool(place, { type: 'own_tool_fetch', name, runs, secret, ...from });
  }

  async switch({ place, info }: ListedTool, on: boolean): Promise<void> {
    await this.askForTool(place, { type: 'own_tool_switch', name: info.tool.name, on });
  }

  async tryAgain({ place, info }: ListedTool): Promise<void> {
    await this.askForTool(place, { type: 'own_tool_try', name: info.tool.name });
  }

  async remove({ id, place, info }: ListedTool): Promise<void> {
    await this.ask(place.machineId, { type: 'own_tool_remove', name: info.tool.name });
    const of = this.places.find((other) => isSamePlace(other.place, place));
    const tools = of?.tools.filter((tool) => tool.id !== id) ?? [];
    this.patch(place.machineId, { tools });
  }

  // MARK: Bringing in

  /** The servers that harnesses on `place` have in their own settings. */
  async find(place: ToolPlace): Promise<readonly FoundTool[]> {
    const answer = await this.ask(place.machineId, { type: 'own_tools_find' });
    if (answer.type !== 'own_tools_found') throw new Error('Unexpected reply from the daemon');
    return answer.found;
  }

  async bringIn(place: ToolPlace, names: readonly string[]): Promise<void> {
    const answer = await this.ask(place.machineId, {
      type: 'own_tools_bring_in',
      names: [...names],
    });
    if (answer.type === 'own_tools') this.setTools(place.machineId, answer.tools);
  }

  // MARK: Signing in

  /** Sign in to `tool` in the person's browser. Resolves once that is done, or given up. */
  async signIn({ id, place, info }: ListedTool): Promise<void> {
    if (this.store.getState().signingIn.has(id)) return;
    const { name } = info.tool;
    const address = await this.back.open();
    this.noteSigningIn(id, address);
    // The person may give this one up and begin another.
    const isStill = () => this.store.getState().signingIn.get(id) === address;
    try {
      const request = { type: 'own_tool_sign_in', name, return_to: address } as const;
      const at = await this.ask(place.machineId, request);
      if (at.type !== 'own_tool_sign_in_at' || !/^https?:\/\//i.test(at.url)) {
        throw new Error('Unexpected reply from the daemon');
      }
      // Given up while the server was asked.
      if (!isStill()) return;
      this.openUrl(at.url);
      const went = await this.back.wait(address);
      if (went === null) return;
      await this.askForTool(place, { type: 'own_tool_signed_in', name, address: went });
    } finally {
      if (isStill()) this.noteSigningIn(id, null);
      void this.back.cancel(address);
    }
  }

  cancelSignIn({ id }: ListedTool): void {
    const address = this.store.getState().signingIn.get(id);
    this.noteSigningIn(id, null);
    if (address !== undefined) void this.back.cancel(address);
  }

  async signOut({ place, info }: ListedTool): Promise<void> {
    await this.askForTool(place, { type: 'own_tool_sign_out', name: info.tool.name });
  }

  private noteSigningIn(id: string, address: string | null): void {
    const signingIn = new Map(this.store.getState().signingIn);
    if (address === null) signingIn.delete(id);
    else signingIn.set(id, address);
    this.store.setState({ signingIn });
  }
}
