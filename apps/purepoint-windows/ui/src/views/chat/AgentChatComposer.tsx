// The agent chat composer (Main.dc.html, Conversation.dc.html, Composer.dc.html; CHAT-4.3): the
// message field that grows to a third of the window, Enter to send and Shift+Enter for a new line
// (IME-safe), the `/` menu (Commands, Skills, Saved prompts) and the `@` file menu, attachments as
// chips, the mode and model chips, queued messages with "Send now" and remove, and Stop. The rules
// are model/agentChatComposer; every control is drawn only when the agent supports it.
import {
  type MeshMemberNames,
  queuedSenderLabel,
  steeringLabel,
} from '../../model/conversation.ts';
import {
  type ClipboardEvent,
  type ReactNode,
  type RefObject,
  type KeyboardEvent,
  useEffect,
  useEffectEvent,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';
import {
  applyComposerTrigger,
  chatComposerKeyAction,
  type ChatComposerTrigger,
  type FileRow,
  fileMenu,
  findComposerTrigger,
  insertCompletion,
  type MenuGroup,
  mentionRuns,
  mentionsInText,
  type SlashRow,
  slashMenu,
} from '../../model/agentChatComposer.ts';
import { queuedChipText } from '../../model/agentChatSession.ts';
import type { PlanProgress } from '../../model/agentChatTranscript.ts';
import type { PaletteFileEntry } from '../../model/commandPalette.ts';
import type { ComposerAttachment } from '../../model/composerAttachment.ts';
import type {
  Attachment,
  Delivery,
  QueuedMessage,
  SessionCommand,
  TemplateInfo,
} from '../../protocol';
import { droppedFiles, readDroppedFile, typedLine } from '../../services/attachmentUpload';
import { filePathDragType, readFilePathDrag } from '../../services/filePathDrag';
import { isImageFile } from '../../services/attachmentImport.ts';
import type { AgentConversation } from '../../state/agentConversation.ts';
import { PlanChip } from './AgentChatPlan.tsx';
import { type ChatMenuItem, ChatIcon, ChatMenuButton } from './agentChatParts.tsx';
import { AttachmentChip } from './AttachmentChip.tsx';
import { QuietScrollLayer } from '../scrollbar/QuietScroll.tsx';
import { attachQuietScroll } from '../scrollbar/quietScrollbar.ts';
import { paneMayTakeFocus } from '../panegrid/paneFocus.ts';
import { onChatDraftAddition } from '../../state/chatDrafts.ts';
import { draftAdding } from '../../model/sim.ts';

export interface ComposerChip {
  readonly label: string;
  readonly items: readonly ChatMenuItem[];
  /** The accessibility label: "Mode: Plan", "Effort: High". */
  readonly accessibleLabel?: string;
  /** The menu's heading: "Effort · Opus 5.5". */
  readonly title?: string;
}

export interface ComposerAttachments {
  /** Prepare a picked, pasted or dropped image for sending. */
  readonly prepare: (file: File) => Promise<ComposerAttachment>;
  /** Upload a prepared image to the agent's daemon (`attach_file`); resolves its path there. */
  readonly upload: (file: ComposerAttachment) => Promise<string>;
}

export interface AgentChatComposerProps {
  readonly agent: string;
  /** The chat's agent: text added to its message box from elsewhere lands here (C5). */
  readonly agentId?: string | undefined;
  readonly welcome: boolean;
  readonly autoFocus: boolean;
  /** Stop is offered: a turn runs and the agent can be interrupted. */
  readonly canStop: boolean;
  readonly onStop: () => void;
  readonly onSend: AgentConversation['send'];
  readonly running?: boolean;
  readonly followUpTurnId?: string | undefined;
  readonly attachments: ComposerAttachments | null;
  readonly dropFrame: RefObject<HTMLDivElement | null>;
  readonly dropScope: string;
  readonly dropHost: string | null;
  readonly uploadDroppedFile: ((bytes: Uint8Array, name: string) => Promise<string>) | undefined;
  readonly modeChip: ComposerChip | null;
  readonly modelChip: ComposerChip | null;
  readonly effortChip?: ComposerChip | null;
  /** The ⚙ Options chip, when the agent reports settings. */
  readonly optionsChip?: ReactNode;
  /**
   * Shift+Tab with no menu open: step to the next mode. Resolves 'changed', or 'refused' when the
   * agent cannot change mode now. Absent when there is no mode cycle.
   */
  readonly onCycleMode?: (() => Promise<'changed' | 'refused'>) | undefined;
  /** Say something to screen readers ("Left the message box"). */
  readonly announce?: ((text: string) => void) | undefined;
  /** Put this text in an empty draft (a rewound message). A new serial asks again. */
  readonly draftRequest?: { readonly text: string; readonly serial: number } | undefined;
  /** Commands the agent refuses during the running turn, dimmed "after this turn". */
  readonly waitingCommands?: ReadonlySet<string> | undefined;
  /** A new number moves focus to the message field (Keep planning). */
  readonly focusRequest?: number | undefined;
  readonly queued: readonly QueuedMessage[];
  /** Mesh member names, for queued messages from another machine or device. */
  readonly meshMemberNames?: MeshMemberNames | undefined;
  readonly queueCount: number;
  readonly deliveriesByMessage?: Readonly<Record<string, Delivery>> | undefined;
  readonly queuedSteerLabel: string;
  readonly steering?: { readonly label: string; readonly turnId: string } | undefined;
  readonly steeringFeedback?: string | undefined;
  readonly queueMaxHeight: number;
  readonly onSendNow?: ((id: string) => void) | undefined;
  readonly onUnqueue?: ((id: string) => void) | undefined;
  readonly plan: PlanProgress | null;
  readonly commands: readonly SessionCommand[];
  readonly loadTemplates: () => Promise<TemplateInfo[]>;
  readonly templateBody: (name: string) => Promise<string | null>;
  readonly loadFiles: () => Promise<PaletteFileEntry[]>;
  /** Called when the person sends, so the transcript follows again. */
  readonly onSent?: (() => void) | undefined;
}

interface PendingAttachment {
  readonly file: ComposerAttachment;
  readonly path: string | null;
}

type MenuState =
  | { readonly kind: 'slash'; readonly groups: MenuGroup<SlashRow>[]; readonly rows: SlashRow[] }
  | { readonly kind: 'files'; readonly rows: FileRow[] };

function QueueRow({
  message,
  delivery,
  queuedSteerLabel,
  meshMemberNames,
  onSendNow,
  onUnqueue,
}: {
  message: QueuedMessage;
  meshMemberNames: MeshMemberNames | undefined;
  delivery: Delivery | undefined;
  queuedSteerLabel: string;
  onSendNow?: ((id: string) => void) | undefined;
  onUnqueue?: ((id: string) => void) | undefined;
}) {
  const sender = queuedSenderLabel(message.sender, meshMemberNames);
  const steering = steeringLabel(delivery);
  const status = steering ?? (message.state === 'handed_over' ? 'Awaiting agent' : 'Queued');
  return (
    <li className="agent-chat-queue-row" data-testid="agent-chat-queued">
      <div className="agent-chat-queue-copy">
        <div className="agent-chat-ellipsis">
          {sender} · {status}
        </div>
        <div className="agent-chat-ellipsis">{queuedChipText(message.text)}</div>
      </div>
      {onSendNow !== undefined && message.state !== 'handed_over' && steering === undefined && (
        <button
          type="button"
          className="agent-chat-send-now"
          onClick={() => {
            onSendNow(message.id);
          }}
        >
          {queuedSteerLabel}
        </button>
      )}
      {onUnqueue !== undefined && (
        <button
          type="button"
          className="agent-chat-icon-button agent-chat-small-icon"
          aria-label="Remove queued message"
          onClick={() => {
            onUnqueue(message.id);
          }}
        >
          <ChatIcon name="close" size={12} strokeWidth={2.4} />
        </button>
      )}
    </li>
  );
}

export function AgentChatQueue({
  queued,
  meshMemberNames,
  queueCount,
  queueMaxHeight,
  deliveriesByMessage,
  queuedSteerLabel,
  onSendNow,
  onUnqueue,
}: Pick<
  AgentChatComposerProps,
  | 'queued'
  | 'meshMemberNames'
  | 'queueCount'
  | 'queueMaxHeight'
  | 'deliveriesByMessage'
  | 'queuedSteerLabel'
  | 'onSendNow'
  | 'onUnqueue'
>) {
  const [expanded, setExpanded] = useState(false);
  return (
    <div className="agent-chat-queue">
      <button
        type="button"
        className="agent-chat-chip"
        aria-expanded={expanded}
        onClick={() => {
          setExpanded((value) => !value);
        }}
      >
        <ChatIcon name={expanded ? 'chevronDown' : 'chevronRight'} size={12} />
        Queued · {queueCount}
      </button>
      {expanded && (
        <>
          {queued.length > 0 && (
            <ul
              className="agent-chat-queue-list"
              aria-label="Queued messages"
              style={{ maxHeight: queueMaxHeight }}
            >
              <QuietScrollLayer axis="y" as="li" />
              {queued.map((message) => (
                <QueueRow
                  key={message.id}
                  message={message}
                  delivery={deliveriesByMessage?.[message.id]}
                  queuedSteerLabel={queuedSteerLabel}
                  meshMemberNames={meshMemberNames}
                  onSendNow={onSendNow}
                  onUnqueue={onUnqueue}
                />
              ))}
            </ul>
          )}
          {queued.length < queueCount && (
            <span>
              Showing {queued.length} of {queueCount}
            </span>
          )}
        </>
      )}
    </div>
  );
}

export function AgentChatComposer(props: AgentChatComposerProps) {
  const { agent, welcome, attachments } = props;
  const [draft, setDraft] = useState('');
  const [caret, setCaret] = useState(0);
  const [mentions, setMentions] = useState<string[]>([]);
  const [pending, setPending] = useState<PendingAttachment[]>([]);
  const [importing, setImporting] = useState(0);
  const [dropError, setDropError] = useState('');
  const [sending, setSending] = useState(false);
  const submissionInFlight = useRef(false);
  const submissionVersion = useRef(0);
  const [templates, setTemplates] = useState<TemplateInfo[] | null>(null);
  const [files, setFiles] = useState<PaletteFileEntry[] | null>(null);
  const [selected, setSelected] = useState(0);
  const [dismissed, setDismissed] = useState<string | null>(null);
  const field = useRef<HTMLTextAreaElement>(null);
  /** The grid stack the textarea sits in: the overlay capsule's host when the draft scrolls. */
  const fieldHost = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const textarea = field.current;
    const host = fieldHost.current;
    if (!textarea || !host) return undefined;
    return attachQuietScroll(textarea, { axis: 'y', host });
  }, []);
  const backdrop = useRef<HTMLDivElement>(null);
  const picker = useRef<HTMLInputElement>(null);
  const nextCaret = useRef<number | null>(null);
  const loadingTemplates = useRef(false);
  const loadingFiles = useRef(false);
  const listId = useId();
  /** Esc was the last key: Shift+Tab now leaves the composer (Windows). */
  const escapeArmed = useRef(false);
  const [modeCue, setModeCue] = useState<{ kind: 'flash' | 'shake'; serial: number } | null>(null);
  useEffect(() => {
    if (modeCue === null) return;
    const timer = setTimeout(
      () => {
        setModeCue(null);
      },
      modeCue.kind === 'flash' ? 700 : 320,
    );
    return () => {
      clearTimeout(timer);
    };
  }, [modeCue]);

  useEffect(() => {
    if (props.autoFocus && paneMayTakeFocus()) field.current?.focus();
  }, [props.autoFocus]);
  const focusRequest = props.focusRequest ?? 0;
  useEffect(() => {
    if (focusRequest > 0) field.current?.focus();
  }, [focusRequest]);

  // Text added from elsewhere (a simulator's Add to Chat) goes after what is typed, never sent.
  const addedTo = props.agentId;
  useEffect(() => {
    if (addedTo === undefined) return;
    return onChatDraftAddition(addedTo, (text) => {
      setDraft((current) => {
        const next = draftAdding(current, text);
        setCaret(next.length);
        return next;
      });
    });
  }, [addedTo]);

  const draftRequest = props.draftRequest;
  const [appliedDraftRequest, setAppliedDraftRequest] = useState<number | undefined>(undefined);
  if (draftRequest !== undefined && draftRequest.serial !== appliedDraftRequest) {
    setAppliedDraftRequest(draftRequest.serial);
    if (draft.trim() === '' && !sending) {
      setDraft(draftRequest.text);
      setCaret(draftRequest.text.length);
    }
  }

  // Grow with the text, up to a third of the window.
  useLayoutEffect(() => {
    const element = field.current;
    if (element === null) return;
    element.style.height = 'auto';
    const max = Math.max(80, Math.floor(window.innerHeight / 3));
    element.style.height = `${String(Math.min(element.scrollHeight, max))}px`;
    if (nextCaret.current !== null) {
      element.setSelectionRange(nextCaret.current, nextCaret.current);
      nextCaret.current = null;
    }
  }, [draft, welcome]);

  const trigger: ChatComposerTrigger | null = sending ? null : findComposerTrigger(draft, caret);
  const triggerKey = trigger === null ? null : `${trigger.kind}:${String(trigger.range.start)}`;

  // Load what the menus list the first time each opens.
  const { loadTemplates, loadFiles } = props;
  useEffect(() => {
    if (trigger?.kind === 'command' && templates === null && !loadingTemplates.current) {
      loadingTemplates.current = true;
      void loadTemplates()
        .catch(() => [])
        .then((list) => {
          setTemplates(list);
        });
    }
    if (trigger?.kind === 'mention' && files === null && !loadingFiles.current) {
      loadingFiles.current = true;
      void loadFiles()
        .catch(() => [])
        .then((list) => {
          setFiles(list);
        });
    }
  }, [trigger?.kind, templates, files, loadTemplates, loadFiles]);

  let menu: MenuState | null = null;
  if (trigger !== null && triggerKey !== dismissed) {
    if (trigger.kind === 'command' || trigger.kind === 'skill') {
      const groups = slashMenu(
        props.commands,
        templates ?? [],
        trigger.query,
        trigger.kind === 'skill',
        props.waitingCommands,
      );
      const rows = groups.flatMap((group) => group.rows);
      if (rows.length > 0) menu = { kind: 'slash', groups, rows };
    } else if (files !== null) {
      const rows = fileMenu(files, trigger.query);
      if (rows.length > 0) menu = { kind: 'files', rows };
    }
  }
  const rowCount = menu === null ? 0 : menu.rows.length;
  const active = Math.min(selected, Math.max(0, rowCount - 1));

  const edit = (text: string, cursor: number) => {
    nextCaret.current = cursor;
    setDraft(text);
    setCaret(cursor);
    setSelected(0);
  };

  const choose = async (index: number) => {
    if (menu === null || trigger === null || submissionInFlight.current) return;
    if (menu.kind === 'files') {
      const row = menu.rows[index];
      if (row === undefined) return;
      const result = applyComposerTrigger(trigger, `@${row.path}`, draft);
      setMentions((current) => [...current, row.path]);
      edit(result.text, result.cursor);
      return;
    }
    const row = menu.rows[index];
    if (row === undefined || (row.kind !== 'prompt' && row.waits === true)) return;
    if (row.kind === 'prompt') {
      const beforeSubmit = submissionVersion.current;
      const body = (await props.templateBody(row.template.name)) ?? '';
      if (submissionVersion.current !== beforeSubmit) return;
      const result = insertCompletion(draft, trigger.range, body);
      edit(result.text, result.caret);
      return;
    }
    const result = applyComposerTrigger(trigger, `/${row.name}`, draft);
    if (trigger.kind === 'skill') setDismissed(triggerKey);
    edit(result.text, result.cursor);
  };

  const attach = async (picked: readonly File[]) => {
    if (attachments === null || submissionInFlight.current) return;
    const images = picked.filter(isImageFile);
    setImporting((count) => count + images.length);
    for (const image of images) {
      try {
        const file = await attachments.prepare(image);
        setPending((current) => [...current, { file, path: null }]);
        void attachments.upload(file).then(
          (path) => {
            setPending((current) =>
              current.map((entry) => (entry.file === file ? { file, path } : entry)),
            );
          },
          (error: unknown) => {
            console.error('PurePoint: uploading the attachment failed', error);
            setPending((current) => current.filter((entry) => entry.file !== file));
          },
        );
      } catch (error) {
        console.error('PurePoint: preparing the attachment failed', error);
      } finally {
        setImporting((count) => count - 1);
      }
    }
    field.current?.focus();
  };

  const hasContent = draft.trim() !== '' || pending.length > 0;
  const canSend =
    hasContent && !sending && importing === 0 && pending.every((entry) => entry.path !== null);
  const showStop = props.canStop && !hasContent;
  const steering = props.steering;

  const submit = async (expectedTurnId?: string, queueNext = false) => {
    if (!canSend || submissionInFlight.current) return;
    submissionInFlight.current = true;
    submissionVersion.current += 1;
    setSending(true);
    const text = draft.trim();
    const sentMentions = mentionsInText(text, mentions);
    try {
      const uploaded = pending.flatMap(({ path, file }): Attachment[] =>
        path === null ? [] : [{ path, mime: file.mimeType }],
      );
      const sent = await props.onSend(
        text,
        uploaded,
        sentMentions.map((path) => ({ path })),
        expectedTurnId,
        queueNext || expectedTurnId !== undefined ? undefined : props.followUpTurnId,
        queueNext,
      );
      if (sent) {
        setDraft('');
        setCaret(0);
        setMentions([]);
        setPending([]);
        props.onSent?.();
      }
    } finally {
      submissionInFlight.current = false;
      setSending(false);
    }
  };

  const onKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (submissionInFlight.current) return;
    const armed = escapeArmed.current;
    if (event.key !== 'Shift') escapeArmed.current = event.key === 'Escape';
    const action = chatComposerKeyAction({
      key: event.key,
      shiftKey: event.shiftKey,
      altKey: event.altKey,
      ctrlKey: event.ctrlKey,
      composing: event.nativeEvent.isComposing,
      completionOpen: menu !== null,
      canStop: showStop,
      canCycleMode: props.onCycleMode !== undefined,
      escapeArmed: armed,
    });
    switch (action.kind) {
      case 'cycleMode': {
        event.preventDefault();
        const outcome = props.onCycleMode?.();
        if (outcome !== undefined) {
          // Flash at once; shake instead if the agent refuses the change.
          setModeCue((previous) => ({ kind: 'flash', serial: (previous?.serial ?? 0) + 1 }));
          void outcome.then((result) => {
            if (result === 'refused') {
              setModeCue((previous) => ({ kind: 'shake', serial: (previous?.serial ?? 0) + 1 }));
            }
          });
        }
        break;
      }
      case 'leave':
        // The browser moves focus back; say where the person is.
        props.announce?.('Left the message box');
        break;
      case 'ignore':
        event.preventDefault();
        break;
      case 'send':
        event.preventDefault();
        void submit();
        break;
      case 'acceptCompletion':
        event.preventDefault();
        void choose(active);
        break;
      case 'moveCompletion': {
        event.preventDefault();
        const index = Math.min(rowCount - 1, Math.max(0, active + action.by));
        setSelected(index);
        document.getElementById(optionId(index))?.scrollIntoView({ block: 'nearest' });
        break;
      }
      case 'dismissCompletion':
        event.preventDefault();
        setDismissed(triggerKey);
        break;
      case 'stop':
        event.preventDefault();
        props.onStop();
        break;
      case 'insertNewline':
      case 'passThrough':
        break;
    }
  };

  const onPaste = (event: ClipboardEvent<HTMLTextAreaElement>) => {
    if (attachments === null) return;
    // An image with no text attaches; anything else pastes as text.
    const pasted = [...event.clipboardData.files];
    if (pasted.length > 0 && event.clipboardData.getData('text/plain') === '') {
      event.preventDefault();
      void attach(pasted);
    }
  };

  const canDrop = useEffectEvent(
    () => props.uploadDroppedFile !== undefined && !submissionInFlight.current && importing === 0,
  );
  const currentScope = useEffectEvent(() => props.dropScope);
  const handleDrop = useEffectEvent(async (data: DataTransfer, inField: boolean) => {
    const upload = props.uploadDroppedFile;
    if (upload === undefined) return;
    const scope = props.dropScope;
    const isCurrent = () => scope === currentScope() && field.current !== null;
    const original = field.current?.value;
    const selection =
      inField && field.current !== null
        ? ([field.current.selectionStart, field.current.selectionEnd] as const)
        : undefined;
    const paths: string[] = [];
    const errors: string[] = [];
    setDropError('');
    setImporting((count) => count + 1);
    try {
      if (data.types.includes(filePathDragType)) {
        const file = readFilePathDrag(data);
        if (file === null) errors.push('The dropped file path could not be read.');
        else if (file.host !== props.dropHost) errors.push('This file is on a different machine.');
        else paths.push(file.path);
      } else {
        // DataTransfer is readable only during the event. Keep the File objects before awaiting uploads.
        const items = droppedFiles(data);
        const files =
          items.length > 0
            ? items
            : Array.from(data.files, (file) => ({ file, isDirectory: false }));
        for (const { file, isDirectory } of files) {
          if (!isCurrent()) break;
          try {
            if (!isDirectory && attachments !== null && isImageFile(file)) {
              const prepared = await attachments.prepare(file);
              const path = await attachments.upload(prepared);
              if (isCurrent()) {
                setPending((current) => [...current, { file: prepared, path }]);
              }
            } else {
              paths.push(await upload(await readDroppedFile(file, isDirectory), file.name));
            }
          } catch (error: unknown) {
            errors.push(
              `${file.name}: ${error instanceof Error ? error.message : 'Import failed.'}`,
            );
          }
        }
      }
      const input = field.current;
      if (scope !== currentScope() || input === null) return;
      if (paths.length > 0) {
        const current = input.value;
        const [start, end] =
          current === original && selection !== undefined
            ? selection
            : [current.length, current.length];
        const insertion = typedLine(paths);
        edit(current.slice(0, start) + insertion + current.slice(end), start + insertion.length);
        input.focus();
      }
      setDropError(errors.join(' '));
    } finally {
      setImporting((count) => count - 1);
    }
  });

  const { dropFrame } = props;
  useEffect(() => {
    const pane = dropFrame.current;
    if (pane === null) return;
    const carriesFiles = (data: DataTransfer | null): data is DataTransfer =>
      data !== null && (data.types.includes(filePathDragType) || data.types.includes('Files'));
    const over = (event: DragEvent) => {
      if (!carriesFiles(event.dataTransfer)) return;
      event.preventDefault();
      const allowed = canDrop();
      event.dataTransfer.dropEffect = allowed ? 'copy' : 'none';
      if (allowed) pane.dataset.fileDrop = 'true';
      else delete pane.dataset.fileDrop;
    };
    const leave = (event: DragEvent) => {
      if (!(event.relatedTarget instanceof Node) || !pane.contains(event.relatedTarget)) {
        delete pane.dataset.fileDrop;
      }
    };
    const drop = (event: DragEvent) => {
      delete pane.dataset.fileDrop;
      if (!carriesFiles(event.dataTransfer)) return;
      event.preventDefault();
      if (canDrop()) void handleDrop(event.dataTransfer, event.target === field.current);
    };
    pane.addEventListener('dragover', over);
    pane.addEventListener('dragleave', leave);
    pane.addEventListener('drop', drop);
    return () => {
      pane.removeEventListener('dragover', over);
      pane.removeEventListener('dragleave', leave);
      pane.removeEventListener('drop', drop);
      delete pane.dataset.fileDrop;
    };
  }, [dropFrame]);

  const runs = mentionRuns(draft, mentions);
  const groupOffsets =
    menu?.kind === 'slash'
      ? menu.groups.map((_, index) =>
          menu.groups.slice(0, index).reduce((count, group) => count + group.rows.length, 0),
        )
      : [];
  const optionId = (index: number) => `${listId}-${String(index)}`;

  return (
    <div className="agent-chat-composer-stack" data-welcome={welcome}>
      {menu !== null && (
        <div
          className="agent-chat-completion"
          id={listId}
          role="listbox"
          aria-label={
            menu.kind === 'files' ? 'Files' : trigger?.kind === 'skill' ? 'Skills' : 'Commands'
          }
        >
          <QuietScrollLayer axis="y" />
          {menu.kind === 'slash'
            ? menu.groups.map((group, groupIndex) => {
                const offset = groupOffsets[groupIndex] ?? 0;
                return (
                  <div key={group.label} role="group" aria-label={group.label}>
                    <div className="agent-chat-completion-group" aria-hidden="true">
                      {group.label}
                    </div>
                    {group.rows.map((row, rowIndex) => {
                      const at = offset + rowIndex;
                      return (
                        <div
                          key={row.id}
                          id={optionId(at)}
                          role="option"
                          aria-selected={at === active}
                          aria-disabled={
                            row.kind !== 'prompt' && row.waits === true ? true : undefined
                          }
                          className="agent-chat-completion-row"
                          data-active={at === active}
                          onMouseEnter={() => {
                            setSelected(at);
                          }}
                          onMouseDown={(event) => {
                            event.preventDefault();
                          }}
                          onClick={() => {
                            void choose(at);
                          }}
                        >
                          <span className="agent-chat-completion-name">/{row.name}</span>
                          <span className="agent-chat-completion-detail">{row.detail}</span>
                          {row.kind !== 'prompt' && row.waits === true && (
                            <span className="agent-chat-completion-waits">after this turn</span>
                          )}
                        </div>
                      );
                    })}
                  </div>
                );
              })
            : menu.rows.map((row, at) => (
                <div
                  key={row.id}
                  id={optionId(at)}
                  role="option"
                  aria-selected={at === active}
                  className="agent-chat-completion-row agent-chat-completion-file"
                  data-active={at === active}
                  onMouseEnter={() => {
                    setSelected(at);
                  }}
                  onMouseDown={(event) => {
                    event.preventDefault();
                  }}
                  onClick={() => {
                    void choose(at);
                  }}
                >
                  <ChatIcon name="file" size={15} />
                  <span className="agent-chat-completion-file-name">{row.name}</span>
                  <span className="agent-chat-completion-detail">{row.folder}</span>
                </div>
              ))}
        </div>
      )}
      {props.steeringFeedback !== undefined && (
        <div className="agent-chat-delivery-label" role="status">
          {props.steeringFeedback}
        </div>
      )}
      {(props.queueCount > 0 || props.plan !== null) && (
        <div className="agent-chat-above-composer">
          {props.plan !== null && <PlanChip plan={props.plan} />}
          {props.queueCount > 0 && (
            <AgentChatQueue
              queued={props.queued}
              meshMemberNames={props.meshMemberNames}
              queueCount={props.queueCount}
              deliveriesByMessage={props.deliveriesByMessage}
              queuedSteerLabel={props.queuedSteerLabel}
              queueMaxHeight={props.queueMaxHeight}
              onSendNow={props.onSendNow}
              onUnqueue={props.onUnqueue}
            />
          )}
        </div>
      )}
      <div className="agent-chat-composer" data-testid="agent-chat-composer">
        {dropError !== '' && (
          <div className="agent-chat-error" role="alert">
            {dropError}
          </div>
        )}
        {pending.length > 0 && (
          <div className="agent-chat-attachments">
            {pending.map((entry) => (
              <AttachmentChip
                key={entry.file.id}
                file={entry.file}
                disabled={sending}
                onRemove={() => {
                  setPending((current) => current.filter((candidate) => candidate !== entry));
                }}
              />
            ))}
          </div>
        )}
        <div className="agent-chat-field" ref={fieldHost}>
          <div className="agent-chat-field-backdrop" ref={backdrop} aria-hidden="true">
            {runs.map((run, index) =>
              run.mention ? (
                <mark key={index} className="agent-chat-mention">
                  {run.text}
                </mark>
              ) : (
                <span key={index}>{run.text}</span>
              ),
            )}
            {'\n'}
          </div>
          <textarea
            ref={field}
            rows={welcome ? 3 : 1}
            aria-label={`Message ${agent}`}
            placeholder={`Message ${agent}`}
            value={draft}
            readOnly={sending}
            role="combobox"
            aria-autocomplete="list"
            aria-expanded={menu !== null}
            aria-controls={menu === null ? undefined : listId}
            aria-activedescendant={menu === null ? undefined : optionId(active)}
            onChange={(event) => {
              if (submissionInFlight.current) return;
              setDraft(event.target.value);
              setCaret(event.target.selectionStart);
              setSelected(0);
              setDismissed(null);
              setMentions((current) => mentionsInText(event.target.value, current));
            }}
            onSelect={(event) => {
              setCaret(event.currentTarget.selectionStart);
            }}
            onScroll={(event) => {
              if (backdrop.current !== null)
                backdrop.current.scrollTop = event.currentTarget.scrollTop;
            }}
            onKeyDown={onKeyDown}
            onPaste={onPaste}
          />
        </div>
        <div className="agent-chat-toolbar">
          {attachments !== null && (
            <>
              <input
                ref={picker}
                type="file"
                multiple
                hidden
                accept="image/*"
                onChange={(event) => {
                  const picked = [...(event.target.files ?? [])];
                  event.target.value = '';
                  void attach(picked);
                }}
              />
              <button
                type="button"
                className="agent-chat-attach"
                aria-label="Attach files or images"
                disabled={sending}
                onClick={() => picker.current?.click()}
              >
                <ChatIcon name="plus" size={17} />
              </button>
            </>
          )}
          {props.modeChip !== null && (
            <ChatMenuButton
              className="agent-chat-mode-chip"
              anchorClassName="agent-chat-chip-slot agent-chat-chip-slot-mode"
              label={props.modeChip.accessibleLabel}
              title={props.modeChip.title}
              items={props.modeChip.items}
              placement="above"
              buttonData={{
                'data-cue': modeCue?.kind,
                // A second shake right after the first restarts the animation.
                'data-cue-parity': modeCue === null ? undefined : String(modeCue.serial % 2),
              }}
            >
              <ChatIcon name="shield" size={14} />
              <span className="agent-chat-chip-label">{props.modeChip.label}</span>
              <ChatIcon name="chevronDown" size={12} strokeWidth={2.4} />
            </ChatMenuButton>
          )}
          <span className="agent-chat-spacer" />
          {props.modelChip !== null && (
            <ChatMenuButton
              className="agent-chat-model-chip"
              anchorClassName="agent-chat-chip-slot agent-chat-chip-slot-model"
              label={props.modelChip.accessibleLabel}
              items={props.modelChip.items}
              placement="above"
              align="end"
            >
              <span className="agent-chat-chip-label">{props.modelChip.label}</span>
              <ChatIcon name="chevronDown" size={12} strokeWidth={2.4} />
            </ChatMenuButton>
          )}
          {props.effortChip != null && (
            <ChatMenuButton
              className="agent-chat-model-chip agent-chat-effort-chip"
              anchorClassName="agent-chat-chip-slot agent-chat-chip-slot-effort"
              label={props.effortChip.accessibleLabel}
              title={props.effortChip.title}
              items={props.effortChip.items}
              placement="above"
              align="end"
            >
              <ChatIcon name="gauge" size={14} />
              <span className="agent-chat-chip-label">{props.effortChip.label}</span>
              <ChatIcon name="chevronDown" size={12} strokeWidth={2.4} />
            </ChatMenuButton>
          )}
          {props.optionsChip}
          {canSend && (steering !== undefined || props.followUpTurnId !== undefined) && (
            <ChatMenuButton
              label="Send options"
              className="agent-chat-model-chip"
              placement="above"
              align="end"
              items={[
                ...(props.followUpTurnId === undefined
                  ? []
                  : [
                      {
                        id: 'queue-next',
                        label: 'Queue for next turn',
                        onSelect: () => {
                          void submit(undefined, true);
                        },
                      },
                    ]),
                ...(steering === undefined
                  ? []
                  : [
                      {
                        id: 'steer',
                        label: steering.label,
                        onSelect: () => {
                          void submit(steering.turnId);
                        },
                      },
                    ]),
              ]}
            >
              <ChatIcon name="chevronDown" size={12} strokeWidth={2.4} />
            </ChatMenuButton>
          )}
          {showStop ? (
            <button
              type="button"
              className="agent-chat-send"
              data-stop="true"
              aria-label={`Stop ${agent}`}
              onClick={props.onStop}
            >
              <ChatIcon name="stop" size={14} />
            </button>
          ) : (
            <button
              type="button"
              className="agent-chat-send"
              aria-label="Send message"
              title={
                !props.running
                  ? undefined
                  : props.followUpTurnId === undefined
                    ? 'Queue for next turn'
                    : 'Follow up in the current turn when available'
              }
              disabled={!canSend}
              onClick={() => {
                void submit();
              }}
            >
              <ChatIcon name="arrowUp" size={18} strokeWidth={2.4} />
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
