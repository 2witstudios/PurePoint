// The React port of apps/shared/AgentChat (CHATUI-001, REQ-CHATUI-057): a chat agent's pane as the
// approved design draws it (docs/design/mockups/agent-chat, docs/product/chat-ui.md). The daemon
// delivers Claude Code, Codex and every ACP agent in one shape (`Snapshot`), so this one view serves
// them all: the header, the welcome screen or the transcript with its cards and banners, anything
// the agent waits on, the plan panel and the composer.
//
// Parts: AgentChatHeader (title, status, context line, usage popover),
// AgentChatTranscript (sections, activity groups), AgentChatCards (code, diffs, subagents),
// AgentChatApprovals, AgentChatBanners, AgentChatPlan, AgentChatComposer. The logic behind them is
// pure in model/agentChat*.ts.
//
// Difference from Swift: the conversation is caught up by polling for changes
// (state/agentConversation.ts, CONV-016), not streamed.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { useStore } from 'zustand';
import {
  accountPlan,
  agentDisplayName,
  agentLoginCommand,
  chatBanners,
  chatCost,
  chatStatus,
  compactingSince,
  contextLine,
  currentModeLabel,
  currentModelLabel,
  headerText,
  mcpSummary,
  usageSummary,
} from '../../model/agentChatSession.ts';
import {
  contextBreakdown,
  effortChip as effortChipModel,
  limitChip,
  limitRows,
  type McpRow,
  mcpRows,
  modeLabel,
  modelChangeAnnouncement,
  moreMenu,
  nextCycleMode,
  optionSettings,
  rewindAnnouncement,
  rewindChoices,
  forksFromMessage,
  rewindRestoresDraft,
  runningShells,
  undoAfter,
  type UndoState,
  undoIsCurrent,
} from '../../model/agentChatControls.ts';
import { isWelcome, latestPlan, transcriptSections } from '../../model/agentChatTranscript.ts';
import type { PaletteFileEntry } from '../../model/commandPalette.ts';
import {
  agentProductName,
  isConversationRunning,
  type MeshMemberNames,
  steeringActionLabel,
} from '../../model/conversation.ts';
import { base64ToBytes, type ComposerAttachment } from '../../model/composerAttachment.ts';
import { fileContent } from '../../model/workspace.ts';
import { CODEX_AFTER_TURN } from '../../model/agentChatComposer.ts';
import { plural } from '../../model/agentChatFormat.ts';
import { planCardState, questionLine } from '../../model/agentChatItems.ts';
import {
  COMMIT_FORMAT,
  parseBranches,
  parseCommits,
  parseNumstat,
  parseReview,
  reviewingText,
  runningReview,
  sourcesFromDaemon,
} from '../../model/agentChatReview.ts';
import type {
  AgentHealth,
  Decision,
  Item,
  ReviewTarget,
  RewindOption,
  RuntimeRequest,
  Snapshot,
  TemplateInfo,
  TriggerSummary,
} from '../../protocol';
import { openExternal } from '../../services/opener.ts';
import { importImage } from '../../services/attachmentImport.ts';
import { uploadAttachment } from '../../services/attachmentUpload.ts';
import { type ChatReminders, chatReminders } from '../../services/chatReminders.ts';
import { readConversationImage } from '../../services/conversationImage.ts';
import { readPlanQuestion } from '../../services/conversationPlan.ts';
import type { DaemonRequester } from '../../services/daemonConnection.ts';
import { entriesFromListing, fileIndex, remoteListingLimit } from '../../services/fileIndex.ts';
import { type AgentConversation, useAgentConversation } from '../../state/agentConversation.ts';
import { type ChatComputer, useChatComputer } from '../../state/chatComputer.ts';
import { useChatTriggers } from '../../state/chatTriggers.ts';
import type { WorkspaceRegistry } from '../../state/workspaceRegistry.ts';
import { PurePointLogo } from '../../theme/PurePointLogo.tsx';
import { useAppState } from '../shell/appContext.ts';
import { AgentChatRequestCard, type Confirming, SettledRequests } from './AgentChatApprovals.tsx';
import { AgentChatBanners, type BannerActions } from './AgentChatBanners.tsx';
import {
  AgentChatComposer,
  type ComposerAttachments,
  type ComposerChip,
} from './AgentChatComposer.tsx';
import { AgentChatHeader, type UsagePopoverData } from './AgentChatHeader.tsx';
import { AgentChatMoreMenu } from './AgentChatMore.tsx';
import { OptionsChip } from './AgentChatOptions.tsx';
import { ReviewDialog, type ReviewSources } from './AgentChatReview.tsx';
import { clearHandedDraft, handDraftTo, handedDraft } from '../../state/chatDraftHandoff.ts';
import { noteChatUsed } from '../../state/chatDrafts.ts';
import { ForkFromHereButton, RewindButton, UndoRow } from './AgentChatRewind.tsx';
import { PLAN_PANEL_MIN_WIDTH, PlanPanel } from './AgentChatPlan.tsx';
import { AgentChatPrOffer } from './AgentChatPrOffer.tsx';
import type { PlanCardActions } from './AgentChatItems.tsx';
import {
  AgentChatCompactionRow,
  AgentChatTranscript,
  type TranscriptContext,
} from './AgentChatTranscript.tsx';
import { useAnnouncer, useNow } from './agentChatParts.tsx';
import { offersToConfirm } from '../../model/machinesPage.ts';
import { type DaemonRefusal, refusalMessage } from '../../model/meshMachines.ts';
import { useProjectAgentNames } from './useProjectAgentNames.ts';
import './agentChat.css';
import { QuietScrollLayer } from '../scrollbar/QuietScroll.tsx';

/** What the app around the pane provides: where the agent works and what the pane can open. */
export interface AgentChatHost {
  readonly machineIdentity?: string | null;
  readonly projectName?: string | null;
  /** The role the agent is held to; null when it may do everything. */
  readonly role?: string | null;
  /** What it may do with the apps on this computer, and which it is using. */
  readonly computer?: ChatComputer;
  /** Show how much agents may do with them, in Settings. */
  readonly openComputerUse?: () => void;
  readonly agentNames?: ReadonlyMap<string, string> | undefined;
  /** Whom the person can confirm beside a question; absent where the chat isn't this PC's. */
  readonly confirming?: Confirming;
  /** Mesh member names, for messages from another machine or device. */
  readonly meshMemberNames?: MeshMemberNames | undefined;
  /** The worktree's branch; absent outside a worktree. */
  readonly branch?: string | null;
  /** The branch the worktree was made from (its recorded base), preselected in Review…. */
  readonly baseBranch?: string | null;
  /** The directory the agent works in, for relative paths and opening files. */
  readonly root?: string | null;
  /** The project's root, for saved prompts and the agent's sign-in state. */
  readonly projectRoot?: string | null;
  /** The chat's triggers as its status counts them; null until a status arrives. */
  readonly triggers?: TriggerSummary | null;
  /** Show the project's commit checks in Settings. */
  readonly openCommitChecks?: () => void;
  /** Show the trigger presets on the Agents & skills page. */
  readonly openPresets?: () => void;
  /** Project files for the `@` menu. */
  readonly listFiles?: () => Promise<PaletteFileEntry[]>;
  /** Open a terminal running the agent's login command. */
  readonly signIn?: (command: string) => void;
  /** Open a file in the app's editor. */
  readonly openFile?: (path: string) => void;
  readonly reminders?: ChatReminders;
  readonly allowRetry?: boolean;
  /** Prepare an attached image (tests replace the canvas pipeline). */
  readonly prepareImage?: (file: File) => Promise<ComposerAttachment>;
  /** Open an agent's chat as a new tab in this worktree (a forked or reopened session). */
  readonly openAgent?: (agentId: string) => void;
  /** Open a URL in the browser (an MCP server's sign-in page). */
  readonly openUrl?: (url: string) => void;
}

export interface AgentChatViewProps {
  agentId: string;
  agentName: string;
  agentType: string;
  client: DaemonRequester | null;
  directSend?: boolean;
  autoFocus?: boolean | undefined;
  onFocus?: (() => void) | undefined;
  host?: AgentChatHost | undefined;
}

function joinPath(root: string, path: string): string {
  if (/^([a-z]:[\\/]|[\\/])/i.test(path)) return path;
  const separator = root.includes('\\') && !root.includes('/') ? '\\' : '/';
  return `${root.replace(/[\\/]+$/, '')}${separator}${path}`;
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
  useStore(app.store, (state) => state.projectRevision);
  const agent = app.agent(agentId);
  const project = app.projectStateForAgent(agentId);
  const worktree =
    project?.worktrees.find((candidate) => candidate.agents.some((a) => a.id === agentId)) ?? null;
  const projectRoot = project?.projectRoot ?? null;
  const triggers = agent?.triggers ?? null;
  const role = agent?.role ?? null;
  const isLocal = project?.isRemote === false;
  // Another computer tells only its own app.
  const client = app.client(agentId);
  const computer = useChatComputer(isLocal ? client : null, agentId);
  const root = worktree?.path ?? projectRoot;
  const owner = workspaceId === undefined ? null : app.projectStateForWorkspace(workspaceId);
  const agentNames = useProjectAgentNames(owner === project ? project : null);
  // This PC's own roster: a daemon refuses `mesh_status` to another member.
  const meshRoster = useStore(app.meshStore, (state) => state.roster);
  const meshMemberNames = useMemo(
    () => new Map(meshRoster?.members.map((member) => [member.id, member.name])),
    [meshRoster],
  );
  const confirming = useMemo((): Confirming => {
    const why = (refusal: DaemonRefusal | null) =>
      refusal && refusalMessage(refusal, null, app.mesh.roster);
    return {
      offers: offersToConfirm(meshRoster),
      confirm: async (id) => why(await app.mesh.confirmMembers([id])),
      notMine: async (id) => why(await app.mesh.notMine(id)),
    };
  }, [app, meshRoster]);
  /** Whether the chat's project is one of those Settings and the Agents & skills page show. */
  const isListed = useStore(app.store, () => project !== null && app.projects.includes(project));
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
      machineIdentity: project?.machineId == null ? 'local' : `machine:${project.machineId}`,
      projectName: project?.projectName ?? null,
      role,
      computer,
      openComputerUse: () => {
        app.openSettings('computerUse');
      },
      agentNames,
      ...(isLocal && { confirming }),
      meshMemberNames,
      branch: worktree?.branch ?? null,
      baseBranch: worktree?.baseBranch ?? null,
      root,
      projectRoot,
      triggers,
      ...(isListed && {
        openCommitChecks: () => {
          app.openSettings('commitChecks');
        },
        openPresets: () => {
          app.openLibrary('preset');
        },
      }),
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
      ...(registry === undefined || workspaceId === undefined || leafId === undefined
        ? {}
        : {
            openAgent: (spawned: string) => {
              const surfaceId = registry.newTab(workspaceId, leafId);
              if (surfaceId !== null) registry.setAgent(spawned, workspaceId, surfaceId);
            },
          }),
    };
  }, [
    app,
    project,
    triggers,
    worktree?.branch,
    worktree?.baseBranch,
    root,
    projectRoot,
    registry,
    workspaceId,
    leafId,
    agentNames,
    isLocal,
    confirming,
    meshMemberNames,
    isListed,
    role,
    computer,
  ]);
  return (
    <AgentChatView
      agentId={agentId}
      agentName={agent === null ? agentId : agent.name === '' ? agent.id : agent.name}
      agentType={agent?.agentType ?? ''}
      client={client}
      autoFocus={autoFocus}
      onFocus={onFocus}
      host={host}
    />
  );
}

/** Follow new output while the reader is at the bottom; stop the moment they scroll up. */
function usePinnedScroll(snapshot: Snapshot | null, loadOlder: AgentConversation['loadOlder']) {
  const scroller = useRef<HTMLDivElement>(null);
  const pinned = useRef(true);
  const beforePrepend = useRef<{ top: number; height: number } | null>(null);
  const revision = snapshot?.revision;
  const items = snapshot?.items;
  const hasOlder = (snapshot?.omitted_items ?? 0) > 0;
  useLayoutEffect(() => {
    const element = scroller.current;
    const anchor = beforePrepend.current;
    beforePrepend.current = null;
    if (element === null) return;
    if (pinned.current) element.scrollTop = element.scrollHeight;
    else if (anchor !== null) {
      element.scrollTop = anchor.top + element.scrollHeight - anchor.height;
    }
  }, [revision, items]);

  const loadAtTop = (element: HTMLDivElement) => {
    if (!hasOlder || element.scrollTop > 0) return;
    pinned.current = false;
    void loadOlder(() => {
      if (scroller.current === element) {
        beforePrepend.current = { top: element.scrollTop, height: element.scrollHeight };
      }
    });
  };
  return {
    scroller,
    onScroll: (element: HTMLDivElement) => {
      pinned.current = element.scrollHeight - element.scrollTop - element.clientHeight < 80;
      loadAtTop(element);
    },
    loadAtTop,
    follow: () => {
      pinned.current = true;
    },
  };
}

/** The pane's dimensions, for the plan panel and the queue's scroll area. */
function usePaneSize() {
  const element = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState({ width: 0, height: 0 });
  useEffect(() => {
    const target = element.current;
    if (target === null || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver((entries) => {
      const rect = entries[0]?.contentRect;
      if (rect !== undefined) setSize({ width: rect.width, height: rect.height });
    });
    observer.observe(target);
    return () => {
      observer.disconnect();
    };
  }, []);
  return { element, ...size };
}

export function AgentChatView({
  agentId,
  agentName,
  agentType,
  client,
  directSend = false,
  autoFocus = false,
  onFocus,
  host = {},
}: AgentChatViewProps) {
  const conversation = useAgentConversation(agentId, client, directSend);
  const { snapshot } = conversation;
  const { announce, region: announcements } = useAnnouncer();
  const items = useMemo(() => snapshot?.items ?? [], [snapshot?.items]);
  const requests = snapshot?.requests ?? [];
  const capabilities = snapshot?.capabilities;
  const session = snapshot?.session;
  const running = isConversationRunning(snapshot);
  const shells = runningShells(snapshot);
  const now = useNow(running || shells.length > 0 || session?.activity !== undefined);
  const agent = agentDisplayName(agentType, agentName);
  // While the first answer is on its way the pane is not a new chat yet.
  const welcome = snapshot !== null && isWelcome(items, requests.length);
  const sections = useMemo(() => transcriptSections(items), [items]);
  const plan = useMemo(() => latestPlan(items), [items]);
  const { scroller, onScroll, follow, loadAtTop } = usePinnedScroll(
    snapshot,
    conversation.loadOlder,
  );
  const { element: frame, width, height } = usePaneSize();
  const wide = width >= PLAN_PANEL_MIN_WIDTH;
  const projectRoot = host.projectRoot ?? null;
  const root = host.root ?? projectRoot;
  const reminders = host.reminders ?? chatReminders;
  const triggers = useChatTriggers(agentId, client, projectRoot, host.triggers ?? null);

  const turn = snapshot?.turn;
  const authFailureId = turn?.status === 'failed' && turn.failure === 'auth' ? turn.id : null;
  const healthScope = useMemo(
    () => ({ client, projectRoot, agentType, agentId, authFailureId }),
    [client, projectRoot, agentType, agentId, authFailureId],
  );
  const [health, setHealth] = useState<{
    scope: typeof healthScope;
    value: AgentHealth | null;
  } | null>(null);
  // A focused chat is the one a simulator's Add to Chat goes to in this workspace (C5).
  useEffect(() => {
    if (autoFocus) noteChatUsed(agentId);
  }, [autoFocus, agentId]);
  const [windowFocus, setWindowFocus] = useState(0);
  useEffect(() => {
    if (!autoFocus) return;
    const refresh = () => {
      setWindowFocus((value) => value + 1);
    };
    window.addEventListener('focus', refresh);
    return () => {
      window.removeEventListener('focus', refresh);
    };
  }, [autoFocus]);

  const turnStatus = turn?.status;
  useEffect(() => {
    const { client, projectRoot, agentType } = healthScope;
    if (client === null || projectRoot === null || agentType === '') return;
    if (turnStatus === 'running') return;
    let current = true;
    client
      .send({ type: 'agent_health', project_root: projectRoot })
      .then((response) => {
        if (!current || response.type !== 'agent_health_report') return;
        const value = response.agents.find((entry) => entry.agent === agentType) ?? null;
        setHealth({ scope: healthScope, value });
      })
      .catch(() => undefined);
    return () => {
      current = false;
    };
  }, [healthScope, turnStatus, autoFocus, windowFocus]);

  // Codex review (CX-D): the picker, the "Reviewing" pill and line, and the finish announcement.
  const [reviewOpen, setReviewOpen] = useState(false);
  // Reviewing comes from the transcript: the running turn's message carries its review target.
  const review = runningReview(snapshot);
  const reviewing = review !== null;
  // Announce a review that ends while the chat is open, with its findings.
  const [reviewTurn, setReviewTurn] = useState<string | null>(null);
  const turnId = snapshot?.turn?.id ?? null;
  if (reviewing && reviewTurn !== turnId) setReviewTurn(turnId);
  if (!reviewing && reviewTurn !== null) {
    setReviewTurn(null);
    const reply = items.findLast(
      (item) =>
        item.type === 'assistant_message' &&
        item.turn_id === reviewTurn &&
        item.parent_item_id === undefined,
    );
    const result = reply?.type === 'assistant_message' ? parseReview(reply.text) : null;
    announce(
      result === null
        ? 'Review finished'
        : `Review finished, ${plural(result.findings.length, 'finding', 'findings')}`,
    );
  }
  const git = useCallback(
    async (args: string[]): Promise<string | null> => {
      if (client === null || root === null) return null;
      const response = await client.send({ type: 'git_exec', cwd: root, program: 'git', args });
      return response.type === 'git_exec_result' && response.exit_code === 0
        ? new TextDecoder().decode(base64ToBytes(response.stdout_base64))
        : null;
    },
    [client, root],
  );
  const recordedBase = host.baseBranch ?? null;
  const loadReviewSources = useCallback(async (): Promise<ReviewSources> => {
    // The daemon reads them where the worktree is (protocol 20), so a remote chat works too.
    if (client !== null) {
      const reply = await client
        .send({ type: 'conversation_review_sources', agent_id: agentId })
        .catch(() => null);
      if (reply?.type === 'conversation_review_sources') return sourcesFromDaemon(reply.sources);
    }
    // An older daemon: ask git directly.
    const [numstat, refs, branchLog] = await Promise.all([
      git(['diff', 'HEAD', '--numstat']),
      git(['for-each-ref', '--format=%(refname:short)', 'refs/heads', 'refs/remotes']),
      recordedBase === null
        ? Promise.resolve(null)
        : git(['log', COMMIT_FORMAT, '-n', '50', `${recordedBase}..HEAD`]),
    ]);
    // This branch's commits; the recent history when the base can't be read (decision 15).
    const log = branchLog ?? (await git(['log', COMMIT_FORMAT, '-n', '30']));
    return {
      uncommitted: numstat === null ? null : parseNumstat(numstat),
      branches: refs === null ? [] : parseBranches(refs),
      commits: log === null ? [] : parseCommits(log),
    };
  }, [client, agentId, git, recordedBase]);
  const startReview = async (target: ReviewTarget) => {
    const result = await conversation.runAction({ type: 'review', target });
    if (result === null) return false;
    announce(reviewingText(target));
    return true;
  };
  const canReview = capabilities?.review_targets === true;
  const send: AgentConversation['send'] = (text, ...rest) => {
    if (canReview && text.trim() === '/review') {
      setReviewOpen(true);
      return Promise.resolve(true);
    }
    return conversation.send(text, ...rest);
  };
  const status = chatStatus(snapshot, now, reviewing);
  const compactionStart = compactingSince(session?.activity);
  const header = headerText({
    agent,
    title: session?.title,
    project: host.projectName ?? null,
    branch: host.branch ?? null,
    welcome,
  });
  const usage = usageSummary(snapshot);
  const compact =
    capabilities?.compact === true
      ? () => {
          void conversation.compact();
        }
      : undefined;
  const { runAction } = conversation;
  const openUrl = host.openUrl ?? openExternal;
  // A question that stops pending leaves a `question` item, whose quiet line is in the
  // transcript (decision 11); announce the ones that arrive while the chat is open.
  const answer = async (request: RuntimeRequest, decision: Decision) => {
    await conversation.respond(request.id, decision);
  };
  const seenQuestions = useRef<ReadonlySet<string> | null>(null);
  const loaded = snapshot !== null;
  useEffect(() => {
    if (!loaded) return;
    const questions = items.filter((item) => item.type === 'question');
    const seen = seenQuestions.current;
    seenQuestions.current = new Set(questions.map((item) => item.id));
    if (seen === null) return;
    for (const item of questions) if (!seen.has(item.id)) announce(questionLine(item));
  }, [items, loaded, announce]);
  const limits = limitRows(session?.rate_limits ?? [], now);
  const limit = limitChip(session);
  const mcpActions = capabilities?.mcp_actions === true;
  const onMcpAction = useCallback(
    async (row: McpRow) => {
      if (row.action === null) return;
      if (row.action.kind === 'reconnect') {
        announce(`Reconnecting ${row.name}`);
        await runAction({ type: 'mcp_reconnect', server: row.name });
        return;
      }
      announce(`Opening sign-in for ${row.name} in your browser`);
      const result = await runAction({ type: 'mcp_authenticate', server: row.name });
      if (result?.type === 'auth_url') openUrl(result.url);
    },
    [runAction, openUrl, announce],
  );
  const canBreakdown = capabilities?.context_breakdown === true;
  const loadBreakdown = useMemo(
    () =>
      canBreakdown
        ? async () => {
            const result = await runAction({ type: 'context_breakdown' }, true);
            return result?.type === 'context_breakdown' ? contextBreakdown(result) : null;
          }
        : undefined,
    [canBreakdown, runAction],
  );
  const usageData: UsagePopoverData | null =
    usage === null && compact === undefined && limits.length === 0
      ? null
      : {
          usage,
          model: currentModelLabel(snapshot),
          mcp: mcpSummary(snapshot),
          account: accountPlan(snapshot),
          onCompact: compact,
          limits,
          limitChip: limit,
          mcpRows: mcpRows(session?.mcp_servers ?? [], mcpActions),
          onMcpAction: mcpActions ? onMcpAction : undefined,
          loadBreakdown,
        };
  const retry = () => {
    void conversation.retry();
  };

  const banners = chatBanners(snapshot, health?.scope === healthScope ? health.value : null, now);
  const loginCommand = agentLoginCommand(agentType);
  const { signIn } = host;
  const bannerActions: BannerActions = {
    notify: (atMs) => {
      reminders.scheduleUsageReset(agentId, agent, atMs);
    },
    notified: (atMs) => reminders.has(agentId, atMs),
    retry: host.allowRetry === false ? undefined : retry,
    signIn:
      signIn === undefined || loginCommand === null
        ? undefined
        : () => {
            signIn(loginCommand);
          },
  };

  const modes = session?.modes ?? [];
  const currentMode = currentModeLabel(snapshot);
  const { setMode, setModel, setEffort, setSetting } = conversation;
  // The agent decides whether a mode change is allowed right now (Codex refuses Plan mid-turn):
  // its refusal shows as the chat's error, and only an accepted change is announced.
  const changeMode = async (id: string) => {
    const accepted = await setMode(id);
    if (accepted) announce(`Mode: ${modeLabel(session, id)}`);
    return accepted;
  };
  const modeChip: ComposerChip | null =
    capabilities?.set_mode === true && modes.length > 0 && currentMode !== null
      ? {
          label: currentMode,
          accessibleLabel: `Mode: ${currentMode}`,
          items: modes.map((mode) => ({
            id: mode.id,
            label: mode.label,
            ...(mode.description === undefined ? {} : { detail: mode.description }),
            selected: mode.id === session?.current_mode,
            onSelect: () => {
              void changeMode(mode.id);
            },
          })),
        }
      : null;
  const nextMode = capabilities?.set_mode === true ? nextCycleMode(session) : null;
  const cycleMode =
    nextMode === null
      ? undefined
      : async () => ((await changeMode(nextMode)) ? ('changed' as const) : ('refused' as const));
  const effort = effortChipModel(snapshot);
  const effortChip: ComposerChip | null =
    effort === null
      ? null
      : {
          label: effort.label,
          accessibleLabel: effort.accessibleLabel,
          title: effort.title,
          items: effort.choices.map((choice) => ({
            ...choice,
            onSelect: () => {
              void setEffort(choice.id);
              announce(`Effort: ${choice.label}`);
            },
          })),
        };
  const settings = optionSettings(snapshot);
  const optionsChip =
    settings.length === 0 ? null : (
      <OptionsChip settings={settings} onChange={setSetting} announce={announce} />
    );
  const models = session?.models ?? [];
  const currentModel = session?.current_model;
  const currentModelName = currentModel
    ? (models.find((model) => model.id === currentModel)?.label ?? currentModel)
    : null;
  // Announce a model change with what it did to the effort (EFF-D).
  const effortName =
    effort === null || effort.choices.every((c) => !c.selected) ? null : effort.label;
  const [announcedModel, setAnnouncedModel] = useState({
    model: currentModelName,
    effort: effortName,
  });
  if (announcedModel.model !== currentModelName || announcedModel.effort !== effortName) {
    setAnnouncedModel({ model: currentModelName, effort: effortName });
    if (
      announcedModel.model !== null &&
      currentModelName !== null &&
      announcedModel.model !== currentModelName
    ) {
      announce(modelChangeAnnouncement(currentModelName, announcedModel.effort, effortName));
    }
  }
  // Implement plan (CX-C): Codex leaves Plan; announce the mode it returns to.
  const [planBusy, setPlanBusy] = useState(false);
  const [modeWatch, setModeWatch] = useState<{ from: string | undefined } | null>(null);
  if (modeWatch !== null && session?.current_mode !== modeWatch.from) {
    setModeWatch(null);
    if (currentMode !== null) announce(`Mode: ${currentMode}`);
  }
  const [composerFocus, setComposerFocus] = useState(0);
  const planActions: PlanCardActions = {
    state: (item) =>
      planCardState(items, item, {
        canImplement: capabilities?.implement_plan === true,
        running,
      }),
    implement: (item) => {
      setPlanBusy(true);
      setModeWatch({ from: session?.current_mode });
      void runAction({ type: 'implement_plan', item_id: item.id }).then((result) => {
        setPlanBusy(false);
        if (result === null) setModeWatch(null);
      });
    },
    keepPlanning: () => {
      setComposerFocus((serial) => serial + 1);
    },
    busy: planBusy,
  };
  const modelChip: ComposerChip | null =
    capabilities?.set_model === true && models.length > 0
      ? {
          label: currentModelName ?? 'Model',
          ...(currentModelName === null ? {} : { accessibleLabel: `Model: ${currentModelName}` }),
          items: models.map((model) => ({
            id: model.id,
            label: model.label,
            ...(model.description === undefined ? {} : { detail: model.description }),
            selected: model.id === currentModel,
            onSelect: () => {
              void setModel(model.id);
            },
          })),
        }
      : null;

  const { prepareImage } = host;
  const attachments = useMemo((): ComposerAttachments | null => {
    if (capabilities?.attachments !== true || client === null) {
      return null;
    }
    return {
      prepare: prepareImage ?? ((file: File) => importImage(file, file.name)),
      upload: (file) =>
        uploadAttachment(base64ToBytes(file.data), file.name, (request) => client.send(request)),
    };
  }, [capabilities?.attachments, client, prepareImage]);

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

  const loadImage = useCallback<TranscriptContext['loadImage']>(
    (itemId, index, mime, signal) =>
      client === null
        ? Promise.resolve(null)
        : readConversationImage(client, agentId, itemId, index, mime, signal),
    [agentId, client],
  );
  const loadPlan = useCallback(
    (requestId: string) =>
      client === null ? Promise.resolve(null) : readPlanQuestion(client, agentId, requestId),
    [agentId, client],
  );
  const [undo, setUndo] = useState<UndoState | null>(null);
  // A chat forked from a message opens with that message in its composer (SES-B).
  const [draftRequest, setDraftRequest] = useState<{ text: string; serial: number } | undefined>(
    () => {
      const handed = handedDraft(agentId);
      return handed === null ? undefined : { text: handed, serial: 1 };
    },
  );
  useEffect(() => {
    clearHandedDraft(agentId);
  }, [agentId]);
  const sessionId = snapshot?.thread.native_session_id;
  const rewind = async (item: Extract<Item, { type: 'user_message' }>, option: RewindOption) => {
    const undone = undoAfter(snapshot, item.id, option);
    const result = await runAction({ type: 'rewind', item_id: item.id, option_id: option.id });
    if (result === null) return;
    setUndo(undone);
    const canRedo = snapshot?.capabilities.redo === true;
    if (rewindRestoresDraft(option, canRedo)) {
      setDraftRequest((previous) => ({ text: item.text, serial: (previous?.serial ?? 0) + 1 }));
    }
    announce(rewindAnnouncement(option, undone, canRedo));
  };
  const redo = async () => {
    const result = await runAction({ type: 'redo' });
    if (result === null) return;
    setUndo(null);
    announce('Redone. Messages and file changes restored');
  };
  const shownUndo = undoIsCurrent(undo, snapshot) ? undo : null;
  // Fork from here: a new chat holding the conversation before the message, with the message
  // waiting in its composer (decision: never on the first message).
  const forkHere =
    host.openAgent !== undefined
      ? async (item: Extract<Item, { type: 'user_message' }>) => {
          const result = await conversation.runAction({ type: 'fork', at_item_id: item.id });
          if (result?.type !== 'spawned') return;
          handDraftTo(result.agent_id, item.text);
          host.openAgent?.(result.agent_id);
          announce('Forked into a new tab. The message is in its message box');
        }
      : null;
  const userActions = (item: Extract<Item, { type: 'user_message' }>) => {
    const choices = rewindChoices(snapshot, item, agentProductName(agentType));
    const fork = forkHere !== null && forksFromMessage(snapshot, item.id);
    if (choices.length === 0 && !fork) return null;
    return (
      <>
        {fork && (
          <ForkFromHereButton
            onFork={() => {
              void forkHere(item);
            }}
          />
        )}
        {choices.length > 0 && (
          <RewindButton
            choices={choices}
            onRewind={(option) => {
              void rewind(item, option);
            }}
          />
        )}
      </>
    );
  };

  const context: TranscriptContext = {
    agentName: agent,
    agentNames: host.agentNames,
    meshMemberNames: host.meshMemberNames,
    turn: snapshot?.turn,
    deliveriesByMessage: Object.fromEntries(
      Object.values(snapshot?.deliveries ?? {}).map((delivery) => [delivery.message_id, delivery]),
    ),
    now,
    root,
    openFile: host.openFile,
    loadImage,
    userActions,
    plan: planActions,
    reviews: snapshot?.thread.driver === 'codex',
    retry: host.allowRetry === false ? undefined : retry,
  };
  const steerLabel = running && !directSend ? steeringActionLabel(snapshot) : undefined;
  const runningTurnId = snapshot?.turn?.id;
  const steer =
    capabilities?.steer === true
      ? (id: string) => {
          void conversation.sendNow(id);
        }
      : undefined;

  const composer = (
    <AgentChatComposer
      agent={agent}
      agentId={agentId}
      welcome={welcome}
      autoFocus={autoFocus}
      canStop={running && capabilities?.interrupt === true}
      onStop={conversation.interrupt}
      onSend={send}
      running={running}
      followUpTurnId={
        running && !directSend && capabilities?.native_follow_up === true
          ? runningTurnId
          : undefined
      }
      onSent={follow}
      attachments={attachments}
      dropFrame={frame}
      dropScope={JSON.stringify([
        agentId,
        snapshot?.thread.native_session_id,
        host.machineIdentity,
      ])}
      dropHost={host.machineIdentity === undefined ? 'local' : host.machineIdentity}
      uploadDroppedFile={
        client === null
          ? undefined
          : (bytes, name) => uploadAttachment(bytes, name, (request) => client.send(request))
      }
      modeChip={modeChip}
      modelChip={modelChip}
      effortChip={effortChip}
      optionsChip={optionsChip}
      onCycleMode={cycleMode}
      announce={announce}
      draftRequest={draftRequest}
      focusRequest={composerFocus}
      waitingCommands={
        running && snapshot?.thread.driver === 'codex' ? CODEX_AFTER_TURN : undefined
      }
      queued={snapshot?.queued ?? []}
      meshMemberNames={host.meshMemberNames}
      deliveriesByMessage={context.deliveriesByMessage}
      queuedSteerLabel={steerLabel === 'Interrupt and send next' ? steerLabel : 'Send now'}
      steering={
        steerLabel === undefined || runningTurnId === undefined
          ? undefined
          : { label: steerLabel, turnId: runningTurnId }
      }
      steeringFeedback={conversation.steeringFeedback}
      queueCount={snapshot?.queued_total ?? snapshot?.queued?.length ?? 0}
      queueMaxHeight={Math.max(44, Math.min(188, height / 4))}
      onSendNow={steer}
      onUnqueue={(id) => {
        void conversation.unqueue(id);
      }}
      plan={plan !== null && !wide ? plan : null}
      commands={session?.commands ?? []}
      loadTemplates={loadTemplates}
      templateBody={templateBody}
      loadFiles={loadFiles}
    />
  );

  const moreItems = moreMenu(capabilities, {
    openChat: host.openAgent !== undefined,
    review: true,
  });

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
        role={host.role ?? null}
        computer={host.computer}
        openComputerUse={host.openComputerUse}
        status={status}
        usage={usageData}
        cost={chatCost(snapshot)}
        contextLine={contextLine(session?.usage, compactionStart !== null)}
        shells={
          shells.length === 0
            ? null
            : {
                shells,
                now,
                canStop: capabilities?.background_tasks === true,
                runAction,
                announce,
              }
        }
        triggers={
          triggers === null
            ? null
            : {
                triggers,
                openCommitChecks: host.openCommitChecks,
                openPresets: host.openPresets,
                announce,
              }
        }
        more={(overflow) =>
          moreItems.length === 0 && overflow.length === 0 ? null : (
            <AgentChatMoreMenu
              items={moreItems}
              overflow={overflow}
              runAction={runAction}
              currentSessionId={sessionId}
              title={header.title}
              projectName={host.projectName ?? null}
              agent={agentProductName(agentType)}
              openAgent={host.openAgent}
              onReview={() => {
                setReviewOpen(true);
              }}
              reviewWaits={running}
              announce={announce}
            />
          )
        }
      />
      {announcements}
      {reviewOpen && (
        <ReviewDialog
          recordedBase={recordedBase}
          loadSources={loadReviewSources}
          waits={running}
          now={now}
          onStart={startReview}
          onClose={() => {
            setReviewOpen(false);
          }}
        />
      )}
      <div className="agent-chat-stage">
        {welcome ? (
          <div className="agent-chat-welcome">
            <div className="agent-chat-welcome-ring">
              <PurePointLogo size={76} label="PurePoint" />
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
            onWheel={(event) => {
              if (event.deltaY < 0) loadAtTop(event.currentTarget);
            }}
          >
            <QuietScrollLayer axis="y" />
            <div className="agent-chat-columns">
              <main className="agent-chat-column">
                <AgentChatTranscript sections={sections} context={context} />
                {compactionStart !== null && (
                  <AgentChatCompactionRow
                    agentName={agent}
                    sinceMs={compactionStart}
                    contextUsed={session?.usage?.context_used}
                    now={now}
                  />
                )}
                {review !== null && (
                  <div
                    className="agent-chat-tool-line agent-chat-reviewing"
                    data-running="true"
                    data-testid="agent-chat-reviewing"
                  >
                    {reviewingText(review)}
                  </div>
                )}
                {shownUndo !== null && (
                  <UndoRow
                    count={shownUndo.count}
                    canRedo={capabilities?.redo === true ? !running : null}
                    onRedo={() => {
                      void redo();
                    }}
                  />
                )}
                <SettledRequests requests={requests} offers={host.confirming?.offers ?? []}>
                  {requests.map((request) => (
                    <AgentChatRequestCard
                      key={request.id}
                      request={request}
                      items={items}
                      root={root}
                      isAnswering={conversation.answering.has(request.id)}
                      onDecide={(decision) => {
                        void answer(request, decision);
                      }}
                      openUrl={openUrl}
                      loadPlan={loadPlan}
                      confirming={host.confirming}
                    />
                  ))}
                </SettledRequests>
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
            {triggers !== null && (
              <AgentChatPrOffer
                triggers={triggers}
                onAnswered={(announcement) => {
                  announce(announcement);
                  setComposerFocus((serial) => serial + 1);
                }}
              />
            )}
            {composer}
          </div>
        </footer>
      </div>
    </div>
  );
}
