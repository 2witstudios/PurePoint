// The Agents & skills page's list: New, Find, and one scrolling list of sections. The arrow
// keys, Home and End move through it and it is one Tab stop.
import { useEffect, useId, useRef, useState, type KeyboardEvent, type ReactNode } from 'react';
import { useStore } from 'zustand';
import { createStore } from 'zustand/vanilla';
import type { SkillInfo } from '../../protocol';
import type { FileNode } from '../../model/fileNode.ts';
import {
  DEFINITION_KINDS,
  LIBRARY_KINDS,
  libraryKindTitle,
  librarySectionTitle,
  matchesQuery,
  scopeBadge,
  type Definition,
  type DefinitionKind,
  type LibraryKind,
} from '../../model/library.ts';
import {
  isSamePlace,
  placeNote,
  runsText,
  toolNote,
  type ToolPlace,
} from '../../model/ownTools.ts';
import { pickFolder } from '../../services/dialog.ts';
import type { LibrarySelection, LibraryState } from '../../state/libraryState.ts';
import { showsFirstRunOf, skillGroups, type SkillGroup } from '../../state/skillsState.ts';
import { Icon } from '../../theme/Icon.tsx';
import {
  FileTreeContextMenu,
  fileTreeMenuItems,
} from '../filetree/FileTreeOutlineViewController.tsx';
import { useFileTreeActions } from '../filetree/useFileTreeActions.tsx';
import { QuietScroll } from '../scrollbar/QuietScroll.tsx';
import { Notice } from './libraryControls.tsx';

const NO_FILES = createStore(() => ({ files: [] as readonly FileNode[] }));

const descriptionOf = (item: Definition): string =>
  item.kind === 'prompt' || item.kind === 'preset' ? item.description : '';

interface RowProps {
  name: string;
  title: string;
  /** What is said at the right: who it is for, or that it can't be used. */
  note: string | null;
  /** The note asks the person for something. */
  needsPerson?: boolean;
  isCurrent: boolean;
  isTabStop: boolean;
  isUnsaved: boolean;
  isFile?: boolean;
  onSelect: () => void;
  onMenu?: (x: number, y: number) => void;
}

function Row({
  name,
  title,
  note,
  needsPerson = false,
  isCurrent,
  isTabStop,
  isUnsaved,
  isFile = false,
  onSelect,
  onMenu,
}: RowProps) {
  return (
    <li>
      <button
        type="button"
        className="library-row"
        data-file={isFile}
        data-name={name}
        aria-current={isCurrent}
        tabIndex={isTabStop ? 0 : -1}
        title={title === '' ? name : title}
        onClick={onSelect}
        onContextMenu={
          onMenu &&
          ((event) => {
            event.preventDefault();
            // The menu key gives no pointer position.
            const { left, bottom } = event.currentTarget.getBoundingClientRect();
            const byKey = event.clientX === 0 && event.clientY === 0;
            onMenu(byKey ? left : event.clientX, byKey ? bottom : event.clientY);
          })
        }
      >
        <span className="library-row-name">{name}</span>
        {isUnsaved && (
          <span
            className="library-dot"
            role="img"
            aria-label="Unsaved changes"
            title="Unsaved changes"
          />
        )}
        {note !== null && (
          <span className="library-row-note" data-needs-person={needsPerson}>
            {note}
          </span>
        )}
      </button>
    </li>
  );
}

/** Move to another row and show it. */
function moveInList(event: KeyboardEvent<HTMLElement>): void {
  const rows = [...event.currentTarget.querySelectorAll<HTMLButtonElement>('.library-row')];
  const index = rows.findIndex((row) => row === document.activeElement);
  if (index < 0) return;
  const last = rows.length - 1;
  const targets: Partial<Record<string, number>> = {
    ArrowDown: Math.min(index + 1, last),
    ArrowUp: Math.max(index - 1, 0),
    Home: 0,
    End: last,
  };
  const target = targets[event.key];
  if (target === undefined) return;
  event.preventDefault();
  rows[target]?.focus();
  if (target !== index) rows[target]?.click();
}

export function LibraryList({
  library,
  selected,
  onNew,
  onBringInTools,
  onConflicts,
}: {
  library: LibraryState;
  selected: LibrarySelection | null;
  onNew: (kind: LibraryKind) => void;
  onBringInTools: () => void;
  onConflicts: () => void;
}) {
  const { query, unsaved } = useStore(library.store);
  const { loaded, failures } = useStore(library.definitions.store);
  const skillsState = useStore(library.skills.store);
  const list = useRef<HTMLDivElement>(null);
  const selectedSkill =
    selected?.kind === 'skill'
      ? library.listedSkills().find(({ dir }) => dir === selected.id)
      : undefined;
  const files = useStore(
    selectedSkill === undefined ? NO_FILES : library.files(selectedSkill).store,
    (s) => s.files,
  );
  const isSearching = query.trim() !== '';

  const skills = library
    .listedSkills()
    .filter(({ name, description }) => matchesQuery(query, name, description));
  const groups = skillGroups(skills).filter((group) => !isSearching || group.skills.length > 0);
  const definitionsOf = (kind: DefinitionKind): readonly Definition[] =>
    library.listed(kind).filter((item) => matchesQuery(query, item.name, descriptionOf(item)));
  const { places } = useStore(library.tools.store);
  const tools = library
    .listedTools()
    .filter(({ info }) => matchesQuery(query, info.tool.name, runsText(info.tool.runs)));
  const placesShown = places
    .map((of) => ({ ...of, tools: tools.filter(({ place }) => isSamePlace(place, of.place)) }))
    .filter((of) => of.tools.length > 0 || (!isSearching && of.failure !== null));
  const shownIds = [
    ...groups.flatMap((group) => group.skills.map(({ dir }) => dir)),
    ...placesShown.flatMap((of) => of.tools.map(({ id }) => id)),
    ...DEFINITION_KINDS.flatMap((kind) => definitionsOf(kind).map(({ id }) => id)),
  ];
  // The selected row is the Tab stop, or the first while Find hides it.
  const isShown = selected !== null && shownIds.includes(selected.id);
  const tabStop = isShown ? selected.id : shownIds[0];
  const shownFile = files.find(({ absolutePath }) => absolutePath === selected?.file);

  useEffect(() => {
    list.current?.querySelector('[aria-current="true"]')?.scrollIntoView({ block: 'nearest' });
  }, [selected?.id, selected?.file]);

  const importSkills = () => {
    void pickFolder({
      title: "Choose a skill's folder, or a folder of skills (such as .claude\\skills)",
    }).then((path) => (path === null ? undefined : library.importSkills(path)));
  };

  const skillRow = (skill: SkillInfo) => {
    const isSelected = skill.dir === selected?.id;
    return [
      <Row
        key={skill.dir}
        name={skill.name}
        title={skill.description}
        note={skill.read_only ? 'built in' : null}
        isCurrent={isSelected && shownFile === undefined}
        isTabStop={skill.dir === tabStop && !(isSelected && shownFile !== undefined)}
        isUnsaved={library.hasUnsavedFiles(skill)}
        onSelect={() => {
          library.select({ kind: 'skill', id: skill.dir });
        }}
      />,
      isSelected && selectedSkill !== undefined && files.length > 0 && (
        <SkillFileRows
          key={`${skill.dir}:files`}
          library={library}
          skill={selectedSkill}
          files={files}
          shown={shownFile}
          unsaved={unsaved}
        />
      ),
    ];
  };

  const sections: Record<LibraryKind, ReactNode> = {
    skill: (
      <>
        {skillsState.conflicts.length > 0 && (
          <div className="library-notice" role="status">
            <Icon name="exclamationmark.triangle.fill" size={12} />
            <span>
              {skillsState.conflicts.length === 1
                ? '1 skill had different copies'
                : `${String(skillsState.conflicts.length)} skills had different copies`}
            </span>
            <button type="button" className="library-button" onClick={onConflicts}>
              Choose
            </button>
          </div>
        )}
        {!skillsState.hasLoaded ? (
          <p className="library-none">Loading…</p>
        ) : (
          groups.map((group) => (
            <SkillGroupRows key={group.id} group={group}>
              {group.skills.length > 0 ? (
                <ul>{group.skills.map(skillRow)}</ul>
              ) : showsFirstRunOf(skillsState) ? (
                <FirstRun
                  onWrite={() => {
                    onNew('skill');
                  }}
                  onImport={importSkills}
                />
              ) : (
                !skillsState.loadFailed && <p className="library-none">None yet</p>
              )}
            </SkillGroupRows>
          ))
        )}
      </>
    ),
    tool:
      placesShown.length > 0 ? (
        placesShown.map(({ place, tools: listed, failure }) => (
          <ToolPlaceRows key={place.machineId ?? ''} place={place} isOnly={places.length < 2}>
            {failure !== null && (
              <p
                className="library-error"
                role="status"
              >{`Could not load its tools: ${failure}`}</p>
            )}
            <ul>
              {listed.map((tool) => {
                const note = toolNote(tool.info);
                return (
                  <Row
                    key={tool.id}
                    name={tool.info.tool.name}
                    title={runsText(tool.info.tool.runs)}
                    note={note?.text ?? null}
                    needsPerson={note?.needsPerson === true}
                    isCurrent={tool.id === selected?.id}
                    isTabStop={tool.id === tabStop}
                    isUnsaved={unsaved.has(tool.id)}
                    onSelect={() => {
                      library.select({ kind: 'tool', id: tool.id });
                    }}
                  />
                );
              })}
            </ul>
          </ToolPlaceRows>
        ))
      ) : places.some((of) => of.place.isReachable && !of.loaded) ? (
        <p className="library-none">Loading…</p>
      ) : (
        <FirstTool
          onAdd={() => {
            onNew('tool');
          }}
          onBringIn={onBringInTools}
        />
      ),
    ...(Object.fromEntries(
      DEFINITION_KINDS.map((kind) => {
        const items = definitionsOf(kind);
        const failure = failures[kind];
        return [
          kind,
          <>
            {failure !== null && (
              <p className="library-error" role="status">
                {`Could not load ${librarySectionTitle(kind).toLowerCase()}: ${failure}`}
              </p>
            )}
            {items.length > 0 ? (
              <ul>
                {items.map((item) => (
                  <Row
                    key={item.id}
                    name={item.name}
                    title={descriptionOf(item)}
                    note={
                      item.kind === 'preset' && item.error !== null ? 'Invalid' : scopeBadge(item)
                    }
                    isCurrent={item.id === selected?.id}
                    isTabStop={item.id === tabStop}
                    isUnsaved={unsaved.has(item.id)}
                    onSelect={() => {
                      library.select({ kind, id: item.id });
                    }}
                  />
                ))}
              </ul>
            ) : (
              failure === null && (
                <p className="library-none">{loaded[kind] ? 'None yet' : 'Loading…'}</p>
              )
            )}
          </>,
        ];
      }),
    ) as Record<DefinitionKind, ReactNode>),
  };
  const shownKinds = LIBRARY_KINDS.filter(
    (kind) =>
      !isSearching ||
      (kind === 'skill'
        ? groups.length > 0
        : (kind === 'tool' ? tools : definitionsOf(kind)).length > 0),
  );

  return (
    <div className="library-list-column">
      <header className="library-title">
        <h1>Agents &amp; skills</h1>
        <NewMenu onNew={onNew} onImport={importSkills} onBringInTools={onBringInTools} />
      </header>
      <div className="library-find">
        <input
          type="search"
          className="library-input"
          aria-label="Find"
          placeholder="Find"
          value={query}
          onChange={(event) => {
            library.setQuery(event.target.value);
          }}
        />
      </div>
      {skillsState.notice !== null && (
        <Notice
          text={skillsState.notice}
          onDismiss={() => {
            library.skills.dismissNotice();
          }}
        />
      )}
      {skillsState.error !== null && (
        <Notice
          text={skillsState.error}
          isError
          onDismiss={() => {
            library.skills.dismissError();
          }}
        />
      )}
      <QuietScroll className="library-list-host" axis="y">
        <div className="library-list" ref={list} onKeyDown={moveInList}>
          {shownKinds.map((kind) => (
            <Section key={kind} kind={kind}>
              {sections[kind]}
            </Section>
          ))}
          {shownKinds.length === 0 && (
            <p className="library-none" role="status">{`Nothing matches “${query.trim()}”`}</p>
          )}
        </div>
      </QuietScroll>
    </div>
  );
}

function Section({ kind, children }: { kind: LibraryKind; children: ReactNode }) {
  const headingId = useId();
  return (
    <section aria-labelledby={headingId} data-section={kind}>
      <h2 id={headingId}>{librarySectionTitle(kind)}</h2>
      {children}
    </section>
  );
}

function SkillGroupRows({ group, children }: { group: SkillGroup; children: ReactNode }) {
  const headingId = useId();
  return (
    <div role="group" aria-labelledby={headingId}>
      <div className="library-group">
        <h3 id={headingId}>
          {group.kind === 'project' ? `Project · ${group.title}` : group.title}
        </h3>
        {group.kind === 'builtin' && <span>updates with the app</span>}
      </div>
      {children}
    </div>
  );
}

/** The tools one computer runs, under its name when there are several. */
function ToolPlaceRows({
  place,
  isOnly,
  children,
}: {
  place: ToolPlace;
  isOnly: boolean;
  children: ReactNode;
}) {
  const headingId = useId();
  if (isOnly) return children;
  return (
    <div role="group" aria-labelledby={headingId}>
      <div className="library-group">
        <h3 id={headingId}>{place.name}</h3>
        <span>{placeNote(place)}</span>
      </div>
      {children}
    </div>
  );
}

/** The selected skill's other files, each with the menu the file tree gives it. */
function SkillFileRows({
  library,
  skill,
  files,
  shown,
  unsaved,
}: {
  library: LibraryState;
  skill: SkillInfo;
  files: readonly FileNode[];
  shown: FileNode | undefined;
  unsaved: ReadonlySet<string>;
}) {
  const [menu, setMenu] = useState<{ x: number; y: number; node: FileNode } | null>(null);
  const { actions, dialogs } = useFileTreeActions({
    host: library.host,
    onFileSelected: (path) => {
      library.openSkillFile(path);
    },
    onChanged: (node, target) => library.skillFileMoved(skill, node, target),
  });
  return (
    <li>
      <ul aria-label={`Files of ${skill.name}`}>
        {files.map((node) => (
          <Row
            key={node.absolutePath}
            name={node.relativePath}
            title=""
            note={null}
            isFile
            isCurrent={node === shown}
            isTabStop={node === shown}
            isUnsaved={unsaved.has(node.absolutePath)}
            onSelect={() => {
              library.openSkillFile(node.absolutePath);
            }}
            onMenu={(x, y) => {
              setMenu({ x, y, node });
            }}
          />
        ))}
      </ul>
      {menu !== null && (
        <FileTreeContextMenu
          x={menu.x}
          y={menu.y}
          items={fileTreeMenuItems(
            menu.node,
            {
              isLocal: true,
              canRename: library.host.rename !== null,
              readOnly: skill.read_only,
            },
            actions,
          )}
          onClose={() => {
            setMenu(null);
          }}
        />
      )}
      {dialogs}
    </li>
  );
}

function NewMenu({
  onNew,
  onImport,
  onBringInTools,
}: {
  onNew: (kind: LibraryKind) => void;
  onImport: () => void;
  onBringInTools: () => void;
}) {
  const button = useRef<HTMLButtonElement>(null);
  const [menu, setMenu] = useState<{ x: number; y: number } | null>(null);
  return (
    <>
      <button
        ref={button}
        type="button"
        className="library-button"
        aria-haspopup="menu"
        aria-expanded={menu !== null}
        onClick={(event) => {
          const { left, bottom } = event.currentTarget.getBoundingClientRect();
          setMenu({ x: left, y: bottom + 2 });
        }}
      >
        New
        <Icon name="chevron.down" size={10} />
      </button>
      {menu !== null && (
        <FileTreeContextMenu
          x={menu.x}
          y={menu.y}
          items={[
            ...LIBRARY_KINDS.map((kind) => ({
              id: kind,
              title: libraryKindTitle(kind),
              perform: () => {
                onNew(kind);
              },
            })),
            { id: 'import', title: 'Import skills', separatorBefore: true, perform: onImport },
            { id: 'bring-in', title: 'Bring in tools', perform: onBringInTools },
          ]}
          onClose={() => {
            setMenu(null);
            button.current?.focus();
          }}
        />
      )}
    </>
  );
}

/** First run: the person has no skill of their own yet. */
function FirstRun({ onWrite, onImport }: { onWrite: () => void; onImport: () => void }) {
  return (
    <div className="library-first-run" data-testid="skills-empty">
      <strong>No skills yet</strong>
      <p>
        Skills teach agents how you work. Write one once and every agent can use it, whichever
        harness it runs in.
      </p>
      <button type="button" onClick={onWrite}>
        <b>Write a skill</b>
        <small>Start from a blank SKILL.md</small>
      </button>
      <button type="button" onClick={onImport}>
        <b>Bring in existing skills</b>
        <small>From Claude, Codex or OpenCode folders</small>
      </button>
    </div>
  );
}

/** The person has no tool of their own on any computer. */
function FirstTool({ onAdd, onBringIn }: { onAdd: () => void; onBringIn: () => void }) {
  return (
    <div className="library-first-run" data-testid="tools-empty">
      <strong>No tools yet</strong>
      <p>
        Add an MCP server or a program once, and every agent on all your computers can use it,
        whichever harness it runs in.
      </p>
      <button type="button" onClick={onAdd}>
        <b>Add a tool</b>
        <small>A service on the web, or a command here</small>
      </button>
      <button type="button" onClick={onBringIn}>
        <b>Bring in what you have</b>
        <small>From Claude, Codex or OpenCode</small>
      </button>
    </div>
  );
}
