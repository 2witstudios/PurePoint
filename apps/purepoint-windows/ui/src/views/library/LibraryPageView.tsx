// The Agents & skills page: every skill, tool, saved prompt, agent, swarm and trigger preset in one list,
// beside the one selected. It takes the place of the workspace area (ContentView.tsx); its state is
// the window's (state/libraryState.ts), so it is found as it was left.
import { useEffect, useRef, useState } from 'react';
import { useStore } from 'zustand';
import type { SkillInfo } from '../../protocol';
import type { Definition, LibraryKind } from '../../model/library.ts';
import type { ListedTool, ToolPlace } from '../../model/ownTools.ts';
import type { AppState } from '../../state/appState.ts';
import { hostNameStore } from '../../services/hostName.ts';
import { libraryStateFor, type LibraryState } from '../../state/libraryState.ts';
import { DefinitionDetail, SkillDetail } from './LibraryDetail.tsx';
import { LibraryList } from './LibraryList.tsx';
import { DeleteSheet, ItemSheet, RemoveToolSheet, SkillConflictsSheet } from './LibrarySheets.tsx';
import { ToolDetail } from './ToolDetail.tsx';
import { BringInSheet, NewToolSheet } from './ToolSheets.tsx';
import './library.css';

type ShownSheet =
  | { readonly kind: 'new'; readonly item: LibraryKind }
  | { readonly kind: 'duplicate' | 'delete'; readonly source: Definition | SkillInfo }
  | { readonly kind: 'remove-tool'; readonly tool: ListedTool }
  | { readonly kind: 'bring-in' }
  | { readonly kind: 'conflicts' };

export function LibraryPageView({
  app,
  library = libraryStateFor(app),
}: {
  app: AppState;
  library?: LibraryState;
}) {
  const page = useRef<HTMLDivElement>(null);
  const [sheet, setSheet] = useState<ShownSheet | null>(null);
  const roots = useStore(app.store, () => app.libraryProjectRoots.join('\n'));
  const projectRoots = roots === '' ? [] : roots.split('\n');
  useEffect(() => {
    void library.load(roots === '' ? [] : roots.split('\n'));
  }, [library, roots]);

  useStore(app.meshStore);
  useStore(hostNameStore);
  const places = useStore(app.store, () => JSON.stringify(app.toolPlaces));
  useEffect(() => {
    library.tools.setPlaces(JSON.parse(places) as ToolPlace[]);
  }, [library, places]);
  useEffect(() => library.tools.follow(), [library]);

  // What is selected follows the choice and the lists.
  useStore(library.store);
  const { loaded } = useStore(library.definitions.store);
  const { hasLoaded: skillsLoaded } = useStore(library.skills.store);
  const toolsLoaded = useStore(library.tools.store, (s) => s.places.some((of) => of.loaded));
  useStore(library.tools.store);
  const selected = library.selected();
  const skill =
    selected?.kind === 'skill'
      ? library.listedSkills().find(({ dir }) => dir === selected.id)
      : undefined;
  const definition =
    selected === null || selected.kind === 'skill' || selected.kind === 'tool'
      ? undefined
      : library.listed(selected.kind).find(({ id }) => id === selected.id);
  const tool =
    selected?.kind === 'tool'
      ? library.listedTools().find(({ id }) => id === selected.id)
      : undefined;

  // A link opened the page at a section: it shows once that section has loaded.
  const requested = useStore(app.store, (s) => s.requestedLibrarySection);
  const isReady =
    requested !== null &&
    (requested === 'skill' ? skillsLoaded : requested === 'tool' ? toolsLoaded : loaded[requested]);
  useEffect(() => {
    if (requested === null || !isReady) return;
    app.clearRequestedLibrarySection();
    library.selectSection(requested);
    page.current?.querySelector(`[data-section="${requested}"]`)?.scrollIntoView();
  }, [app, isReady, library, requested]);

  const dismiss = () => {
    setSheet(null);
  };
  const actionsFor = (source: Definition | SkillInfo) => ({
    onDuplicate: () => {
      setSheet({ kind: 'duplicate', source });
    },
    onDelete: () => {
      setSheet({ kind: 'delete', source });
    },
  });

  return (
    <>
      <div
        className="library-page"
        data-testid="library-page"
        ref={page}
        onKeyDown={(event) => {
          // The editor saves its own; this is for the fields.
          if (event.defaultPrevented || !event.ctrlKey || event.key.toLowerCase() !== 's') return;
          event.preventDefault();
          if (definition !== undefined) void library.session(definition).save();
          else if (tool !== undefined) void library.toolSession(tool).save();
          else if (skill !== undefined) {
            void library
              .files(skill)
              .editor(selected?.file ?? skill.path)
              .requestSave();
          }
        }}
      >
        <LibraryList
          library={library}
          selected={selected}
          onNew={(item) => {
            setSheet({ kind: 'new', item });
          }}
          onBringInTools={() => {
            setSheet({ kind: 'bring-in' });
          }}
          onConflicts={() => {
            setSheet({ kind: 'conflicts' });
          }}
        />
        <div className="library-detail" data-testid="library-detail">
          {skill !== undefined && selected !== null ? (
            <SkillDetail
              key={skill.dir}
              library={library}
              skill={skill}
              selection={selected}
              {...actionsFor(skill)}
            />
          ) : tool !== undefined ? (
            <ToolDetail
              key={tool.id}
              library={library}
              tool={tool}
              onDelete={() => {
                setSheet({ kind: 'remove-tool', tool });
              }}
            />
          ) : definition !== undefined ? (
            <DefinitionDetail
              key={definition.id}
              app={app}
              library={library}
              item={definition}
              {...actionsFor(definition)}
            />
          ) : (
            <p className="library-placeholder">{skillsLoaded ? 'Select an item' : 'Loading…'}</p>
          )}
        </div>
      </div>
      {sheet?.kind === 'conflicts' && <SkillConflictsSheet library={library} onDismiss={dismiss} />}
      {sheet?.kind === 'delete' && (
        <DeleteSheet library={library} item={sheet.source} onDismiss={dismiss} />
      )}
      {sheet?.kind === 'remove-tool' && (
        <RemoveToolSheet library={library} tool={sheet.tool} onDismiss={dismiss} />
      )}
      {sheet?.kind === 'bring-in' && <BringInSheet library={library} onDismiss={dismiss} />}
      {sheet?.kind === 'new' && sheet.item === 'tool' && (
        <NewToolSheet library={library} onDismiss={dismiss} />
      )}
      {((sheet?.kind === 'new' && sheet.item !== 'tool') || sheet?.kind === 'duplicate') && (
        <ItemSheet
          library={library}
          kind={
            sheet.kind === 'new'
              ? (sheet.item as Exclude<LibraryKind, 'tool'>)
              : 'dir' in sheet.source
                ? 'skill'
                : sheet.source.kind
          }
          source={sheet.kind === 'new' ? null : sheet.source}
          projectRoots={projectRoots}
          onDismiss={dismiss}
        />
      )}
    </>
  );
}
