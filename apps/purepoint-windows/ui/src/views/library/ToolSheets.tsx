// The sheets of the Tools section: a new tool, and bringing in the servers that Claude, Codex and
// OpenCode already have.
import { useEffect, useState } from 'react';
import type { FoundTool, Runs } from '../../protocol';
import {
  fetchCommand,
  foundNote,
  isSamePlace,
  newTool,
  placeFor,
  runsLine,
  writtenOut,
  suggestedName,
  TOOL_KINDS,
  type ListedTool,
  type ToolPlace,
} from '../../model/ownTools.ts';
import { describeRequestError } from '../../services/daemonConnection.ts';
import type { LibraryState } from '../../state/libraryState.ts';
import { Select, Sheet, TextInput } from './libraryControls.tsx';

const reachablePlaces = (library: LibraryState): ToolPlace[] =>
  library.tools.places.flatMap(({ place }) => (place.isReachable ? [place] : []));

function PlaceSelect({
  label,
  places,
  place,
  onChange,
}: {
  label: string;
  places: readonly ToolPlace[];
  place: ToolPlace;
  onChange: (place: ToolPlace) => void;
}) {
  if (places.length < 2) return null;
  return (
    <Select
      label={label}
      value={String(places.findIndex((other) => isSamePlace(other, place)))}
      options={places.map(({ name, isHub }, at) => ({
        value: String(at),
        title: isHub ? `${name} (hub)` : name,
      }))}
      onChange={(at) => {
        const chosen = places[Number(at)];
        if (chosen !== undefined) onChange(chosen);
      }}
    />
  );
}

export function NewToolSheet({
  library,
  onDismiss,
}: {
  library: LibraryState;
  onDismiss: () => void;
}) {
  const places = reachablePlaces(library);
  const [kind, setKind] = useState<Runs['kind']>('web');
  const [what, setWhat] = useState('');
  /** Null: named and placed by what it runs. */
  const [typedName, setTypedName] = useState<string | null>(null);
  const [chosen, setChosen] = useState<ToolPlace | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const name = typedName ?? suggestedName(kind, what);
  const place = chosen ?? placeFor(kind, places);

  return (
    <Sheet
      title="New tool"
      canSubmit={what.trim() !== '' && name.trim() !== '' && place !== undefined && !saving}
      submitTitle="Add"
      error={place === undefined ? 'No computer can be reached to add it to.' : error}
      onCancel={onDismiss}
      onSubmit={() => {
        if (place === undefined) return;
        setSaving(true);
        library.tools.save(place, newTool(name.trim(), kind, what)).then(
          (tool) => {
            library.select({ kind: 'tool', id: tool.id });
            onDismiss();
          },
          (reason: unknown) => {
            setSaving(false);
            setError(describeRequestError(reason));
          },
        );
      }}
    >
      <Select
        label="Kind"
        value={kind}
        options={TOOL_KINDS}
        onChange={(value) => {
          setKind(value as Runs['kind']);
        }}
      />
      <TextInput
        label={kind === 'web' ? 'Address' : 'Command'}
        placeholder={
          kind === 'web'
            ? 'https://mcp.linear.app/mcp'
            : kind === 'server'
              ? 'npx -y @modelcontextprotocol/server-memory'
              : 'ffmpeg'
        }
        value={what}
        onChange={setWhat}
      />
      <TextInput label="Name" value={name} onChange={setTypedName} />
      {place !== undefined && (
        <PlaceSelect label="Runs on" places={places} place={place} onChange={setChosen} />
      )}
      <p>
        Agents on all your computers can use it, wherever it runs. Keys and other secrets come next,
        once it is added.
      </p>
    </Sheet>
  );
}

/** Has a secret fetched by a command, on this PC. */
export function FetchSecretSheet({
  library,
  tool: opened,
  secret,
  onUse,
  onDismiss,
}: {
  library: LibraryState;
  tool: ListedTool;
  secret: string;
  /** The command fetches it from now on. */
  onUse: () => void;
  onDismiss: () => void;
}) {
  // As the person saw it when they opened this: an agent may change it meanwhile, and the command is
  // only for what they saw.
  const [tool] = useState(opened);
  const now = fetchCommand(tool.info, secret);
  const [line, setLine] = useState(now ?? '');
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const { name, runs } = tool.info.tool;
  const save = (command: string | null) => {
    setSaving(true);
    setError(null);
    library.tools.fetch(tool, secret, command).then(
      () => {
        if (command !== null) onUse();
        onDismiss();
      },
      (reason: unknown) => {
        setSaving(false);
        setError(describeRequestError(reason));
      },
    );
  };
  return (
    <Sheet
      title={`Fetch ${writtenOut(secret)} with a command`}
      canSubmit={line.trim() !== '' && !saving}
      submitTitle="Use this command"
      error={error}
      onCancel={onDismiss}
      onSubmit={() => {
        save(line);
      }}
    >
      <TextInput
        label="Command"
        placeholder={`gopass show ${name}/key`}
        value={line}
        onChange={setLine}
      />
      <p>{`It is for what ${name} runs now: ${runsLine(runs)}`}</p>
      <p>
        {`PurePoint runs it here each time ${name} starts, and uses the one line it prints. It keeps no value itself. No shell reads the command.`}
      </p>
      <p>
        This doesn’t keep the value from your agents: one that may run commands here can run this
        one too. They can also read the command, so don’t write a key in it.
      </p>
      {now !== null && (
        <button
          type="button"
          className="library-link"
          disabled={saving}
          onClick={() => {
            save(null);
          }}
        >
          Stop fetching it
        </button>
      )}
    </Sheet>
  );
}

export function BringInSheet({
  library,
  onDismiss,
}: {
  library: LibraryState;
  onDismiss: () => void;
}) {
  const places = reachablePlaces(library);
  const [place, setPlace] = useState(() => placeFor('server', places));
  const [found, setFound] = useState<readonly FoundTool[] | null>(null);
  const [picked, setPicked] = useState<ReadonlySet<string>>(new Set());
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const canPick = (tool: FoundTool) => tool.already === undefined && tool.problem === undefined;

  const machineId = place?.machineId;
  useEffect(() => {
    if (place === undefined) return;
    let isCurrent = true;
    library.tools.find(place).then(
      (all) => {
        if (!isCurrent) return;
        setFound(all);
        setPicked(new Set(all.filter(canPick).map(({ tool }) => tool.name)));
      },
      (reason: unknown) => {
        if (isCurrent) setError(describeRequestError(reason));
      },
    );
    return () => {
      isCurrent = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps -- a computer is its ID
  }, [library, machineId]);

  return (
    <Sheet
      title="Bring in tools"
      canSubmit={picked.size > 0 && !saving}
      submitTitle={picked.size > 0 ? `Bring in ${String(picked.size)}` : 'Bring in'}
      error={place === undefined ? 'No computer can be reached.' : error}
      onCancel={onDismiss}
      onSubmit={() => {
        if (place === undefined) return;
        setSaving(true);
        library.tools.bringIn(place, [...picked]).then(
          () => {
            library.selectSection('tool');
            onDismiss();
          },
          (reason: unknown) => {
            setSaving(false);
            setError(describeRequestError(reason));
          },
        );
      }}
    >
      {place !== undefined && (
        <PlaceSelect
          label="Found on"
          places={places}
          place={place}
          onChange={(next) => {
            setFound(null);
            setError(null);
            setPicked(new Set());
            setPlace(next);
          }}
        />
      )}
      <p>
        They are copied with their keys, and every agent gets them. The settings of Claude, Codex
        and OpenCode stay as they are.
      </p>
      {found === null
        ? error === null && <p role="status">Looking…</p>
        : found.length === 0 && (
            <p role="status">Claude, Codex and OpenCode have no servers of their own here.</p>
          )}
      {found?.map((tool) => (
        <label key={tool.tool.name} className="library-found">
          <input
            type="checkbox"
            disabled={!canPick(tool)}
            checked={picked.has(tool.tool.name)}
            onChange={(event) => {
              const next = new Set(picked);
              if (event.target.checked) next.add(tool.tool.name);
              else next.delete(tool.tool.name);
              setPicked(next);
            }}
          />
          <span>
            {tool.tool.name}
            <small>{foundNote(tool)}</small>
          </span>
        </label>
      ))}
    </Sheet>
  );
}
