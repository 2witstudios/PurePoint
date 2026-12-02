// The React port of apps/shared/AgentChat (CHATUI-001, REQ-CHATUI-057): a chat agent's pane as the
// approved design draws it (docs/design/mockups/agent-chat, docs/product/chat-ui.md). The daemon
// delivers Claude Code, Codex and every ACP agent in one shape (`Snapshot`), so this one view serves
// them all: the header, the welcome screen or the transcript with its cards and banners, anything
// the agent waits on, the plan panel and the composer.
//
// Parts: AgentChatHeader (title, status, context ring, usage popover, more options),
// AgentChatTranscript (sections, activity groups), AgentChatCards (code, diffs, subagents),
// AgentChatApprovals, AgentChatBanners, AgentChatPlan, AgentChatComposer. The logic behind them is
// pure in model/agentChat*.ts.
//
// Difference from Swift: the conversation is caught up by polling for changes
// (state/agentConversation.ts, CONV-016), not streamed.
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import {
  accountPlan,
  agentDisplayName,
  agentLoginCommand,
  chatBanners,
  chatCost,
  chatStatus,
  currentModeLabel,
  currentModelLabel,
  headerText,
  mcpSummary,
  usageSummary,
} from '../../model/agentChatSession.ts';
import { isWelcome, latestPlan, transcriptSections } from '../../model/agentChatTranscript.ts';
import type { PaletteFileEntry } from '../../model/commandPalette.ts';
import { isConversationRunning } from '../../model/conversation.ts';
import type { PiComposerAttachment } from '../../model/piChatDomain.ts';
import { fileContent } from '../../model/workspace.ts';
import type { AgentHealth, TemplateInfo } from '../../protocol';
import { importImage } from '../../services/attachmentImport.ts';
import { uploadAttachment } from '../../services/attachmentUpload.ts';
import { type ChatReminders, chatReminders } from '../../services/chatReminders.ts';
import type { DaemonRequester } from '../../services/daemonConnection.ts';
import { entriesFromListing, fileIndex, remoteListingLimit } from '../../services/fileIndex.ts';
import { useAgentConversation } from '../../state/agentConversation.ts';
import { availableControls } from '../../state/conversationControls.ts';
import type { WorkspaceRegistry } from '../../state/workspaceRegistry.ts';
import { useAppState } from '../shell/appContext.ts';
import { AgentChatRequestCard } from './AgentChatApprovals.tsx';
import { AgentChatBanners, type BannerActions } from './AgentChatBanners.tsx';
import {
  AgentChatComposer,
  type ComposerAttachments,
  type ComposerChip,
} from './AgentChatComposer.tsx';
import { AgentChatHeader, type UsagePopoverData } from './AgentChatHeader.tsx';
import { PLAN_PANEL_MIN_WIDTH, PlanPanel } from './AgentChatPlan.tsx';
import { AgentChatTranscript, type TranscriptContext } from './AgentChatTranscript.tsx';
import { type ChatMenuItem, ChatLogo, useNow } from './agentChatParts.tsx';
import './agentChat.css';

/** What the app around the pane provides: where the agent works and what the pane can open. */
export interface AgentChatHost {
  readonly projectName?: string | null;
  /** The worktree's branch; absent outside a worktree. */
  readonly branch?: string | null;
  /** The directory the agent works in, for relative paths and opening files. */
  readonly root?: string | null;
  /** The project's root, for saved prompts and the agent's sign-in state. */
  readonly projectRoot?: string | null;
  /** Project files for the `@` menu. */
  readonly listFiles?: () => Promise<PaletteFileEntry[]>;
  /** Open a terminal running the agent's login command. */
  readonly signIn?: (command: string) => void;
  /** Open a file in the app's editor. */
  readonly openFile?: (path: string) => void;
  readonly reminders?: ChatReminders;
  /** Prepare an attached image (tests replace the canvas pipeline). */
  readonly prepareImage?: (file: File) => Promise<PiComposerAttachment>;
}

export interface AgentChatViewProps {
  agentId: string;
  agentName: string;
  agentType: string;
  client: DaemonRequester | null;
  autoFocus?: boolean | undefined;
  onFocus?: (() => void) | undefined;
  host?: AgentChatHost | undefined;
}

function joinPath(root: string, path: string): string {
  if (/^([a-z]:[\\/]|[\\/])/i.test(path)) return path;
  const separator = root.includes('\\') && !root.includes('/') ? '\\' : '/';
  return `${root.replace(/[\\/]+$/, '')}${separator}${path}`;
}

function base64ToBytes(data: string): Uint8Array {
  const binary = atob(data);
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index += 1) bytes[index] = binary.charCodeAt(index);
  return bytes;
}

/** The pane as the grid mounts it: the agent, its daemon and its place come from the app state. */
export function AgentChatPane({
  agentId,
  autoFocus,
  onFocus,
  workspaceId,
  leafId,
  registry,
}: {
  agentId: string;
  autoFocus?: boolean | undefined;
  onFocus?: (() => void) | undefined;
  workspaceId?: string;
  leafId?: number;
  registry?: WorkspaceRegistry;
}) {
  const app = useAppState();
  const agent = app.agent(agentId);
  const project = app.projectStateForAgent(agentId);
  const worktree =
    project?.worktrees.find((candidate) => candidate.agents.some((a) => a.id === agentId)) ?? null;
  const projectRoot = project?.projectRoot ?? null;
  const root = worktree?.path ?? projectRoot;
  const host = useMemo((): AgentChatHost => {
    const listFiles = async (): Promise<PaletteFileEntry[]> => {
      if (root === null || project === null) return [];
      if (project.isRemote) {
        const response = await project.client.send({
          type: 'fs_list',
          path: root,
          recursive: true,
          max_entries: remoteListingLimit(),
        });
        return response.type === 'fs_list_result' ? entriesFromListing(root, response.entries) : [];
      }
      return fileIndex(root);
    };
    return {
      projectName: project?.projectName ?? null,
      branch: worktree?.branch ?? null,
      root,
      projectRoot,
      listFiles,
      signIn: (command) => {
        project?.createAgent({ agent: 'terminal', prompt: '', command, selection: null });
      },
      ...(registry === undefined ||
      workspaceId === undefined ||
      leafId === undefined ||
      root === null
        ? {}
        : {
            openFile: (path: string) => {
              registry.newTab(workspaceId, leafId, fileContent(joinPath(root, path)));
            },
          }),
    };
  }, [project, worktree?.branch, root, projectRoot, registry, workspaceId, leafId]);
  return (
    <AgentChatView
      agentId={agentId}
      agentName={agent === null ? agentId : agent.name === '' ? agent.id : agent.name}
      agentType={agent?.agentType ?? ''}
      client={app.client(agentId)}
      autoFocus={autoFocus}
      onFocus={onFocus}
      host={host}
    />
  );
}

/** Follow new output while the reader is at the bottom; stop the moment they scroll up. */
function usePinnedScroll(revision: number | undefined) {
  const scroller = useRef<HTMLDivElement>(null);
  const pinned = useRef(true);
  useLayoutEffect(() => {
    const element = scroller.current;
    if (element !== null && pinned.current) element.scrollTop = element.scrollHeight;
  }, [revision]);
  return {
    scroller,
    onScroll: (element: HTMLDivElement) => {
      pinned.current = element.scrollHeight - element.scrollTop - element.clientHeight < 80;
    },
    follow: () => {
      pinned.current = true;
    },
  };
}

/** The pane's width, to choose between the plan panel and the plan chip. */
function useWidth() {
  const element = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  useEffect(() => {
    const target = element.current;
    if (target === null || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver((entries) => {
      setWidth(entries[0]?.contentRect.width ?? 0);
    });
    observer.observe(target);
    return () => {
      observer.disconnect();
    };
  }, []);
  return { element, width };
}

export function AgentChatView({
  agentId,
  agentName,
  agentType,
  client,
  autoFocus = false,
  onFocus,
  host = {},
}: AgentChatViewProps) {
  const conversation = useAgentConversation(agentId, client);
  const controls = availableControls(conversation);
  const { snapshot } = conversation;
  const items = useMemo(() => snapshot?.items ?? [], [snapshot?.items]);
  const requests = snapshot?.requests ?? [];
  const capabilities = snapshot?.capabilities;
  const session = snapshot?.session;
  const running = isConversationRunning(snapshot);
  const now = useNow(running);
  const agent = agentDisplayName(agentType, agentName);
  // While the first answer is on its way the pane is not a new chat yet.
  const welcome = snapshot !== null && isWelcome(items, requests.length);
  const sections = useMemo(() => transcriptSections(items), [items]);
  const plan = useMemo(() => latestPlan(items), [items]);
  const { scroller, onScroll, follow } = usePinnedScroll(snapshot?.revision);
  const { element: frame, width } = useWidth();
  const wide = width >= PLAN_PANEL_MIN_WIDTH;
  const projectRoot = host.projectRoot ?? null;
  const root = host.root ?? projectRoot;
  const reminders = host.reminders ?? chatReminders;

  // Whether the agent is signed in, checked again when a turn ends.
  const [health, setHealth] = useState<AgentHealth | null>(null);
  const turnStatus = snapshot?.turn?.status;
  useEffect(() => {
    if (client === null || projectRoot === null || agentType === '') return;
    if (turnStatus === 'running') return;
    let current = true;
    client
      .send({ type: 'agent_health', project_root: projectRoot })
      .then((response) => {
        if (!current || response.type !== 'agent_health_report') return;
        setHealth(response.agents.find((entry) => entry.agent === agentType) ?? null);
      })
      .catch(() => undefined);
    return () => {
      current = false;
    };
  }, [client, projectRoot, agentType, turnStatus]);

  const status = chatStatus(snapshot, now);
  const header = headerText({
    agent,
    title: session?.title,
    project: host.projectName ?? null,
    branch: host.branch ?? null,
    welcome,
  });
  const usage = usageSummary(snapshot);
  const compact = capabilities?.compact === true ? controls.compact : undefined;
  const usageData: UsagePopoverData | null =
    usage === null
      ? null
      : {
          usage,
          model: currentModelLabel(snapshot),
          mcp: mcpSummary(snapshot),
          account: accountPlan(snapshot),
          onCompact: compact,
        };
  const turnFailed = snapshot?.turn?.status === 'failed';
  const retry = controls.retry;
  const moreItems: ChatMenuItem[] = [
    ...(compact === undefined ? [] : [{ id: 'compact', label: 'Compact now', onSelect: compact }]),
    ...(retry === undefined || !turnFailed
      ? []
      : [{ id: 'retry', label: 'Retry', onSelect: retry }]),
  ];

  const banners = chatBanners(snapshot, health, now);
  const loginCommand = agentLoginCommand(agentType);
  const { signIn } = host;
  const bannerActions: BannerActions = {
    notify: (atMs) => {
      reminders.scheduleUsageReset(agentId, agent, atMs);
    },
    notified: (atMs) => reminders.has(agentId, atMs),
    retry,
    signIn:
      signIn === undefined || loginCommand === null
        ? undefined
        : () => {
            signIn(loginCommand);
          },
  };

  const modes = session?.modes ?? [];
  const modeLabel = currentModeLabel(snapshot);
  const { setMode, setModel } = controls;
  const modeChip: ComposerChip | null =
    capabilities?.set_mode === true &&
    modes.length > 0 &&
    modeLabel !== null &&
    setMode !== undefined
      ? {
          label: modeLabel,
          items: modes.map((mode) => ({
            id: mode.id,
            label: mode.label,
            ...(mode.description === undefined ? {} : { detail: mode.description }),
            selected: mode.id === session?.current_mode,
            onSelect: () => {
              setMode(mode.id);
            },
          })),
        }
      : null;
  const models = session?.models ?? [];
  const modelLabel = currentModelLabel(snapshot);
  const currentModel = session?.current_model ?? snapshot?.thread.model;
  const modelChip: ComposerChip | null =
    capabilities?.set_model === true &&
    models.length > 0 &&
    modelLabel !== null &&
    setModel !== undefined
      ? {
          label: modelLabel,
          items: models.map((model) => ({
            id: model.id,
            label: model.label,
            ...(model.description === undefined ? {} : { detail: model.description }),
            selected: model.id === currentModel,
            onSelect: () => {
              setModel(model.id);
            },
          })),
        }
      : null;

  const { prepareImage } = host;
  const attachments = useMemo((): ComposerAttachments | null => {
    if (capabilities?.attachments !== true || !controls.sendsAttachments || client === null) {
      return null;
    }
    return {
      prepare: prepareImage ?? ((file: File) => importImage(file, file.name)),
      upload: (file) =>
        uploadAttachment(base64ToBytes(file.data), file.name, (request) => client.send(request)),
    };
  }, [capabilities?.attachments, controls.sendsAttachments, client, prepareImage]);

  const loadTemplates = useMemo(
    () => async (): Promise<TemplateInfo[]> => {
      if (client === null || projectRoot === null) return [];
      const response = await client.send({ type: 'list_templates', project_root: projectRoot });
      return response.type === 'template_list' ? response.templates : [];
    },
    [client, projectRoot],
  );
  const templateBody = useMemo(
    () =>
      async (name: string): Promise<string | null> => {
        if (client === null || projectRoot === null) return null;
        const response = await client.send({
          type: 'get_template',
          project_root: projectRoot,
          name,
        });
        return response.type === 'template_detail' ? response.body : null;
      },
    [client, projectRoot],
  );
  const { listFiles } = host;
  const loadFiles = useMemo(() => listFiles ?? (() => Promise.resolve([])), [listFiles]);

  const context: TranscriptContext = { turn: snapshot?.turn, now, root, openFile: host.openFile };
  const steer = capabilities?.steer === true ? controls.sendNow : undefined;

  const composer = (
    <AgentChatComposer
      agent={agent}
      welcome={welcome}
      autoFocus={autoFocus}
      canStop={running && capabilities?.interrupt === true}
      onStop={conversation.interrupt}
      onSend={controls.send}
      onSent={follow}
      attachments={attachments}
      modeChip={modeChip}
      modelChip={modelChip}
      queued={snapshot?.queued ?? []}
      onSendNow={steer}
      onUnqueue={controls.unqueue}
      plan={plan !== null && !wide ? plan : null}
      commands={session?.commands ?? []}
      loadTemplates={loadTemplates}
      templateBody={templateBody}
      loadFiles={loadFiles}
    />
  );

  const bannerViews = (
    <AgentChatBanners banners={banners} agent={agent} now={now} actions={bannerActions} />
  );
  const error =
    conversation.error === null ? null : (
      <div className="agent-chat-error" role="alert">
        {conversation.error}
      </div>
    );

  return (
    <div
      className="agent-chat"
      data-testid="agent-chat"
      data-welcome={welcome}
      ref={frame}
      onMouseDown={onFocus}
    >
      <AgentChatHeader
        title={header.title}
        subtitle={header.subtitle}
        status={status}
        usage={usageData}
        cost={chatCost(snapshot)}
        moreItems={moreItems}
      />
      <div className="agent-chat-stage">
        {welcome ? (
          <div className="agent-chat-welcome">
            <div className="agent-chat-welcome-ring">
              <ChatLogo size={76} label="PurePoint" />
            </div>
            <h1 className="agent-chat-welcome-heading">What are we working on?</h1>
          </div>
        ) : (
          <div
            className="agent-chat-scroll"
            ref={scroller}
            onScroll={(event) => {
              onScroll(event.currentTarget);
            }}
          >
            <div className="agent-chat-columns">
              <main className="agent-chat-column">
                <AgentChatTranscript sections={sections} context={context} />
                {requests.map((request) => (
                  <AgentChatRequestCard
                    key={request.id}
                    request={request}
                    items={items}
                    root={root}
                    isAnswering={conversation.answering.has(request.id)}
                    onDecide={(decision) => {
                      conversation.respond(request.id, decision);
                    }}
                  />
                ))}
                {bannerViews}
              </main>
              {wide && plan !== null && (
                <aside className="agent-chat-plan-aside">
                  <PlanPanel plan={plan} />
                </aside>
              )}
            </div>
          </div>
        )}
        {/* One place in the tree for both layouts, so the draft survives the first message. */}
        <footer className="agent-chat-footer">
          <div className="agent-chat-footer-column">
            {welcome && bannerViews}
            {error}
            {composer}
          </div>
        </footer>
      </div>
    </div>
  );
}
