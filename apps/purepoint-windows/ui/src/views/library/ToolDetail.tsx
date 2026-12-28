// One of the person's own tools on the Agents & skills page: what it needs from them, what it runs,
// and what agents get from it: its tools, and the guide the person writes.
import { useEffect, useState } from 'react';
import { useStore } from 'zustand';
import type { OwnToolInfo } from '../../protocol';
import { FetchSecretSheet } from './ToolSheets.tsx';
import {
  canFetch,
  fetchCommand,
  secretHint,
  isToolComplete,
  ownValue,
  referencedSecrets,
  signedInText,
  TIME_LIMIT,
  TIME_LIMITS,
  timeLimitTitle,
  TOOL_KINDS,
  toolOrigin,
  toolReach,
  toolTrouble,
  toolVersion,
  type ListedTool,
  type NamedRow,
  type ToolDraft,
} from '../../model/ownTools.ts';
import { nextRowKey } from '../../model/library.ts';
import type { LibraryState } from '../../state/libraryState.ts';
import { GUIDE_FILE, toolDraftOf, type ToolSession } from '../../state/toolSession.ts';
import { EditorNoticeBanners } from '../editor/EditorNoticeBanners.tsx';
import { QuietScroll } from '../scrollbar/QuietScroll.tsx';
import { Header, PageNotice, SaveButton, TextEditor } from './LibraryDetail.tsx';
import { Checkbox, Select, TextArea, TextInput } from './libraryControls.tsx';

export function ToolDetail({
  library,
  tool,
  onDelete,
}: {
  library: LibraryState;
  tool: ListedTool;
  onDelete: () => void;
}) {
  const session = library.toolSession(tool);
  const fields = useStore(session.store);
  const isTextUnsaved = useStore(session.editor.store, (s) => s.currentFile?.isDirty === true);
  const [part, setPart] = useState<'tools' | 'guide'>('tools');
  const draft = toolDraftOf(fields);
  const isUnsaved = isTextUnsaved || fields.changed !== null;
  const { place, info } = tool;
  const { name } = info.tool;
  // A change made elsewhere shows at once, unless something here is unsaved.
  const version = toolVersion(info.tool);
  useEffect(() => {
    if (place.isReachable) void session.refresh();
  }, [session, version, place.isReachable]);

  return (
    <>
      <Header name={name} reach={toolReach(tool)}>
        <label className="library-switch">
          <input
            type="checkbox"
            role="switch"
            checked={info.tool.off !== true}
            disabled={!place.isReachable}
            onChange={(event) => {
              const on = event.target.checked;
              void library.toolAction(`Could not turn ${name} ${on ? 'on' : 'off'}`, () =>
                library.tools.switch(tool, on),
              );
            }}
          />
          <span>On</span>
        </label>
        {isUnsaved && (
          <SaveButton
            disabled={!isToolComplete(draft) || !place.isReachable}
            onSave={() => {
              void session.save();
            }}
          />
        )}
        <button
          type="button"
          className="library-button"
          data-tone="destructive"
          disabled={!place.isReachable}
          onClick={onDelete}
        >
          Remove
        </button>
      </Header>
      <PageNotice library={library} />
      <Trouble library={library} tool={tool} />
      {part === 'tools' && <EditorNoticeBanners editor={session.editor} />}
      <div className="library-fields">
        <ToolFields library={library} session={session} draft={draft} tool={tool} />
        <p className="library-origin">
          <SignedIn library={library} tool={tool} />
          {toolOrigin(info)}
        </p>
      </div>
      {part === 'tools' ? (
        <div className="library-editor">
          <div className="library-strip">
            <PartPicker part={part} count={info.offers?.length} onChange={setPart} />
            <span className="library-strip-state" role="status">
              {info.state === 'starting' ? 'Starting…' : info.state === 'running' && 'Running'}
            </span>
            <button
              type="button"
              className="library-link"
              disabled={info.state === 'off' || info.state === 'starting' || !place.isReachable}
              onClick={() => {
                void library.toolAction(`Could not check ${name}`, () =>
                  library.tools.tryAgain(tool),
                );
              }}
            >
              Check again
            </button>
          </div>
          <Offers info={info} />
        </div>
      ) : (
        <TextEditor
          library={library}
          editor={session.editor}
          fileName={GUIDE_FILE}
          isUnsaved={isTextUnsaved}
          lead={<PartPicker part={part} count={info.offers?.length} onChange={setPart} />}
        />
      )}
    </>
  );
}

function PartPicker({
  part,
  count,
  onChange,
}: {
  part: 'tools' | 'guide';
  count: number | undefined;
  onChange: (part: 'tools' | 'guide') => void;
}) {
  const parts = [
    { id: 'tools', title: count === undefined ? 'Tools' : `Tools ${String(count)}` },
    { id: 'guide', title: 'Guide' },
  ] as const;
  return (
    <div className="file-pane-picker" role="radiogroup" aria-label="What agents get">
      {parts.map(({ id, title }) => (
        <button
          key={id}
          type="button"
          role="radio"
          aria-checked={part === id}
          onClick={() => {
            onChange(id);
          }}
        >
          {title}
        </button>
      ))}
    </div>
  );
}

/** What stops agents from using it, and the one thing to do about it. */
function Trouble({ library, tool }: { library: LibraryState; tool: ListedTool }) {
  const isSigningIn = useStore(library.tools.store, (s) => s.signingIn.has(tool.id));
  const { name } = tool.info.tool;
  if (!tool.place.isReachable) {
    return (
      <div className="library-trouble" role="status">
        <span>{`${tool.place.name} can’t be reached now. This is what it had.`}</span>
      </div>
    );
  }
  if (isSigningIn) {
    return (
      <div className="library-trouble" role="status">
        <span>Waiting for you to sign in, in your browser.</span>
        <button
          type="button"
          className="library-button"
          onClick={() => {
            library.tools.cancelSignIn(tool);
          }}
        >
          Cancel
        </button>
      </div>
    );
  }
  const trouble = toolTrouble({ tool: name, info: tool.info });
  if (trouble === null) return null;
  return (
    <div className="library-trouble" role="status">
      <span>{trouble.text}</span>
      {trouble.fix === 'sign-in' && (
        <button
          type="button"
          className="library-button"
          data-tone="primary"
          onClick={() => {
            void library.toolAction(`Could not sign in to ${name}`, () =>
              library.tools.signIn(tool),
            );
          }}
        >
          Sign in
        </button>
      )}
      {trouble.fix === 'try' && (
        <button
          type="button"
          className="library-button"
          onClick={() => {
            void library.toolAction(`Could not start ${name}`, () => library.tools.tryAgain(tool));
          }}
        >
          Try again
        </button>
      )}
    </div>
  );
}

function SignedIn({ library, tool }: { library: LibraryState; tool: ListedTool }) {
  const text = signedInText(tool.info);
  if (text === null) return null;
  return (
    <>
      {`${text} `}
      <button
        type="button"
        className="library-link"
        onClick={() => {
          void library.toolAction(`Could not sign out of ${tool.info.tool.name}`, () =>
            library.tools.signOut(tool),
          );
        }}
      >
        Sign out
      </button>
      {' · '}
    </>
  );
}

function ToolFields({
  library,
  session,
  draft,
  tool,
}: {
  library: LibraryState;
  session: ToolSession;
  draft: ToolDraft;
  tool: ListedTool;
}) {
  const edit = (changes: Partial<ToolDraft>) => {
    session.edit(changes);
  };
  const limits = [...new Set([...TIME_LIMITS, draft.timeLimit ?? TIME_LIMIT])].sort(
    (a, b) => a - b,
  );
  return (
    <>
      <Select
        label="Kind"
        value={draft.kind}
        options={TOOL_KINDS}
        onChange={(kind) => {
          edit({ kind: kind as ToolDraft['kind'] });
        }}
      />
      <div className="library-wide">
        {draft.kind === 'web' ? (
          <TextInput
            label="Address"
            value={draft.url}
            onChange={(url) => {
              edit({ url });
            }}
          />
        ) : (
          <TextInput
            label="Command"
            value={draft.command}
            onChange={(command) => {
              edit({ command });
            }}
          />
        )}
      </div>
      <Select
        label="Stop a call after"
        value={String(draft.timeLimit ?? TIME_LIMIT)}
        options={limits.map((limit) => ({ value: String(limit), title: timeLimitTitle(limit) }))}
        onChange={(value) => {
          const limit = Number(value);
          edit({ timeLimit: limit === TIME_LIMIT ? null : limit });
        }}
      />
      {draft.kind !== 'web' && (
        <div className="library-wide">
          <TextArea
            label="Arguments, one on each line"
            value={draft.args}
            onChange={(args) => {
              edit({ args });
            }}
          />
        </div>
      )}
      {draft.kind === 'server' && (
        <div className="library-wide">
          <TextInput
            label="Folder it starts in"
            placeholder="Your home folder"
            value={draft.folder}
            onChange={(folder) => {
              edit({ folder });
            }}
          />
        </div>
      )}
      <SecretFields
        library={library}
        draft={draft}
        tool={tool}
        onEdit={edit}
        onFetched={(secret) => {
          session.forgetTyped(secret, draft);
        }}
      />
      <Checkbox
        label="Each chat gets its own copy"
        checked={draft.perChat}
        onChange={(perChat) => {
          edit({ perChat });
        }}
      />
      <Checkbox
        label={`It uses apps or files on ${tool.place.name}`}
        checked={draft.bound}
        onChange={(bound) => {
          edit({ bound });
        }}
      />
    </>
  );
}

/** The names of a tool's secrets. A value goes to its computer, and never comes back. */
function SecretFields({
  library,
  draft,
  tool,
  onEdit,
  onFetched,
}: {
  library: LibraryState;
  draft: ToolDraft;
  tool: ListedTool;
  onEdit: (changes: Partial<ToolDraft>) => void;
  onFetched: (secret: string) => void;
}) {
  const { info, place } = tool;
  const [fetching, setFetching] = useState<string | null>(null);
  const what = draft.kind === 'web' ? 'header' : 'variable';
  const hint = (name: string) => {
    const command = fetchCommand(info, name.trim());
    if (command !== null) return { text: `Fetched with ${command}`, help: command };
    return secretHint(info, name.trim());
  };
  const command = (name: string) => {
    if (!canFetch(tool, draft, name)) return <span />;
    const isFetched = fetchCommand(info, name) !== null;
    return (
      <button
        type="button"
        className="library-link"
        aria-label={isFetched ? `Change the command for ${name}` : `Fetch ${name} with a command`}
        onClick={() => {
          setFetching(name);
        }}
      >
        {isFetched ? 'Change…' : 'Use a command…'}
      </button>
    );
  };
  const editRow = (key: number, changes: Partial<NamedRow>) => {
    onEdit({
      named: draft.named.map((row) => (row.key === key ? { ...row, ...changes } : row)),
    });
  };
  const parts = referencedSecrets(draft);
  return (
    <div className="library-secrets" role="group" aria-label="Secrets">
      {(draft.named.length > 0 || parts.length > 0) && (
        <p>{`Values stay on ${place.name} and are never shown again.`}</p>
      )}
      {/* Also before the person signs in: where that is kept. */}
      {(draft.named.length > 0 || parts.length > 0 || info.sign_in !== undefined) &&
        info.about_keys !== undefined && <p>{info.about_keys}</p>}
      {(draft.named.length > 0 || parts.length > 0) && info.changeable === true && (
        <p>Agents can change what this runs, so they can get at this key.</p>
      )}
      {draft.named.map((row) => (
        <div key={row.key} className="library-secret">
          <input
            type="text"
            className="library-input"
            aria-label={`Name of the ${what}`}
            placeholder={draft.kind === 'web' ? 'Authorization' : 'API_KEY'}
            spellCheck={false}
            value={row.name}
            onChange={(event) => {
              editRow(row.key, { name: event.target.value });
            }}
          />
          <SecretInput
            name={row.name}
            hint={hint(row.name)}
            value={row.value}
            onChange={(value) => {
              editRow(row.key, { value });
            }}
          />
          {command(row.name.trim())}
          <button
            type="button"
            className="library-link"
            aria-label={`Remove ${row.name === '' ? `the ${what}` : row.name}`}
            onClick={() => {
              onEdit({ named: draft.named.filter(({ key }) => key !== row.key) });
            }}
          >
            Remove
          </button>
        </div>
      ))}
      {parts.map((name) => (
        <div key={name} className="library-secret">
          <span title={name}>{name}</span>
          <SecretInput
            name={name}
            hint={hint(name)}
            value={ownValue(draft.values, name) ?? ''}
            onChange={(value) => {
              onEdit({ values: { ...draft.values, [name]: value } });
            }}
          />
          {command(name)}
        </div>
      ))}
      <button
        type="button"
        className="library-link"
        onClick={() => {
          onEdit({ named: [...draft.named, { key: nextRowKey() + 1000, name: '', value: '' }] });
        }}
      >
        {`Add a ${what}`}
      </button>
      {fetching !== null && (
        <FetchSecretSheet
          library={library}
          tool={tool}
          secret={fetching}
          onUse={() => {
            onFetched(fetching);
          }}
          onDismiss={() => {
            // One that was cancelled ends later, and another can be open by then.
            setFetching((now) => (now === fetching ? null : now));
          }}
        />
      )}
    </div>
  );
}

function SecretInput({
  name,
  hint,
  value,
  onChange,
}: {
  name: string;
  hint: { readonly text: string; readonly help?: string };
  value: string;
  onChange: (value: string) => void;
}) {
  return (
    <input
      type="password"
      className="library-input"
      autoComplete="off"
      aria-label={`Value of ${name}`}
      placeholder={hint.text}
      title={hint.help}
      aria-description={hint.help}
      disabled={name.trim() === ''}
      value={value}
      onChange={(event) => {
        onChange(event.target.value);
      }}
    />
  );
}

function Offers({ info }: { info: OwnToolInfo }) {
  const { offers, state } = info;
  if (offers === undefined || offers.length === 0) {
    const text =
      state === 'off'
        ? 'Turn it on to see its tools.'
        : state === 'needs_sign_in'
          ? 'Sign in to see its tools.'
          : state === 'starting'
            ? 'Starting it to see its tools…'
            : offers === undefined
              ? 'Its tools aren’t known yet.'
              : 'It has no tools.';
    return <p className="library-none">{text}</p>;
  }
  return (
    <QuietScroll className="library-form-host" axis="y">
      <dl className="library-offers">
        {offers.map(({ name, about }) => (
          <div key={name}>
            <dt>{name}</dt>
            <dd>{about}</dd>
          </div>
        ))}
      </dl>
    </QuietScroll>
  );
}
