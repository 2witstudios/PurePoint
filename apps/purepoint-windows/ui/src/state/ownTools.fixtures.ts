// An in-memory daemon for the tests of the Tools section: one computer's own tools.
import type { FoundTool, OwnTool, OwnToolInfo, Request, Response } from '../protocol';

export const webTool = (name: string, extra: Partial<OwnTool> = {}): OwnTool => ({
  name,
  runs: { kind: 'web', url: `https://mcp.${name}.app/mcp`, headers: [] },
  ...extra,
});

export const toolInfo = (tool: OwnTool, extra: Partial<OwnToolInfo> = {}): OwnToolInfo => ({
  tool,
  added_at: 1_766_700_000,
  state: 'ready',
  offers: [{ name: 'find', about: 'Finds things' }],
  ...extra,
});

export interface OwnToolsDaemon {
  tools: OwnToolInfo[];
  found: FoundTool[];
  readonly sent: Request[];
  intercept: ((request: Request) => Response | Promise<Response> | undefined) | null;
  /** Change the tools as somebody else would, and answer whoever waits for that. */
  change(tools: OwnToolInfo[]): void;
  send(request: Request): Promise<Response>;
  of<T extends Request['type']>(type: T): Extract<Request, { type: T }>[];
}

export function ownToolsDaemon(tools: OwnToolInfo[] = []): OwnToolsDaemon {
  let waiting: (() => void)[] = [];
  const list = (): Response => ({
    type: 'own_tools',
    revision: JSON.stringify(daemon.tools),
    tools: daemon.tools,
  });
  const put = (info: OwnToolInfo, before = info.tool.name): Response => {
    daemon.change([...daemon.tools.filter(({ tool }) => tool.name !== before), info]);
    return { type: 'own_tool', tool: info };
  };
  const named = (name: string, change: (info: OwnToolInfo) => OwnToolInfo): Response => {
    const info = daemon.tools.find(({ tool }) => tool.name === name);
    return info === undefined
      ? { type: 'error', code: 'TOOL_NOT_FOUND', message: `there is no tool called ${name}` }
      : put(change(info));
  };
  const answer = (request: Request): Response | Promise<Response> => {
    switch (request.type) {
      case 'own_tool_list':
        if (request.after !== JSON.stringify(daemon.tools)) return list();
        return new Promise((resolve) => {
          waiting.push(() => {
            resolve(list());
          });
        });
      case 'own_tool_save':
        return put(toolInfo(request.tool), request.change);
      case 'own_tool_fetch':
        return named(request.name, ({ fetched, ...info }) => {
          const { from, secret } = request;
          const others = Object.entries(fetched ?? {}).filter(([name]) => name !== secret);
          const now = from === undefined ? others : [...others, [secret, from] as const];
          return { ...info, fetched: Object.fromEntries(now) };
        });
      case 'own_tool_switch':
        return named(request.name, (info) => {
          const tool = { ...info.tool, off: true };
          if (!request.on) return { ...info, tool, state: 'off' };
          const { off, ...on } = tool;
          return { ...info, tool: on, state: off ? 'ready' : 'off' };
        });
      case 'own_tool_try':
        return named(request.name, (info) => info);
      case 'own_tool_remove':
        daemon.change(daemon.tools.filter(({ tool }) => tool.name !== request.name));
        return { type: 'ok' };
      case 'own_tools_find':
        return { type: 'own_tools_found', found: daemon.found };
      case 'own_tools_bring_in':
        daemon.change([
          ...daemon.tools,
          ...daemon.found
            .filter(({ tool }) => request.names.includes(tool.name))
            .map(({ tool }) => toolInfo(tool)),
        ]);
        return list();
      case 'own_tool_sign_in':
        return { type: 'own_tool_sign_in_at', url: `https://sign.in/${request.name}` };
      case 'own_tool_signed_in':
        return named(request.name, (info) => ({
          ...info,
          state: 'running',
          sign_in: { state: 'signed_in' },
        }));
      default:
        return { type: 'ok' };
    }
  };
  const daemon: OwnToolsDaemon = {
    tools,
    found: [],
    sent: [],
    intercept: null,
    change(next) {
      daemon.tools = next;
      const told = waiting;
      waiting = [];
      for (const tell of told) tell();
    },
    async send(request) {
      daemon.sent.push(request);
      return daemon.intercept?.(request) ?? (await answer(request));
    },
    of: (type) =>
      daemon.sent.filter(
        (request): request is Extract<Request, { type: typeof type }> => request.type === type,
      ),
  };
  return daemon;
}
