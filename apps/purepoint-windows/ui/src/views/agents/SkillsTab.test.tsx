// The Agents hub's Skills tab (WIN-8.7) against an in-memory daemon and file host: the groups,
// a built-in opening read-only, Duplicate to edit, the first-run empty state and the conflict
// prompt.
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import type { Request, Response, SkillConflict, SkillInfo } from '../../protocol';
import { memoryFileHost } from '../../services/fileHost.fixtures';
import { SkillsState } from '../../state/skillsState';
import { stubScrollViewLayout } from '../../test/virtualLayout';
import { SkillsTab } from './SkillsTab';

stubScrollViewLayout('file-tree-outline', 240, 2000);

const HOME = 'C:\\Users\\me\\.agents\\skills';

function skill(name: string, scope: SkillInfo['scope'], description = ''): SkillInfo {
  return {
    name,
    description,
    scope,
    dir: `${HOME}\\${name}`,
    path: `${HOME}\\${name}\\SKILL.md`,
    read_only: scope === 'builtin',
  };
}

const PU = skill('pu', 'builtin', 'Spawn agents');

type OpenerSpyGlobal = typeof globalThis & { __PU_OPENER_SPY__?: string[] };

afterEach(() => {
  delete (globalThis as OpenerSpyGlobal).__PU_OPENER_SPY__;
});

function setup(
  options: {
    user?: SkillInfo[];
    conflicts?: SkillConflict[];
    builtins?: SkillInfo[];
    failLoad?: boolean;
  } = {},
) {
  let user = options.user ?? [];
  let conflicts = options.conflicts ?? [];
  let builtins = options.builtins ?? [PU];
  const sent: Request[] = [];
  const state = new SkillsState({
    send(request: Request): Promise<Response> {
      sent.push(request);
      switch (request.type) {
        case 'skills_list':
          if (options.failLoad === true) return Promise.reject(new Error('daemon down'));
          return Promise.resolve({ type: 'skill_list', skills: [...builtins, ...user], conflicts });
        case 'skill_duplicate': {
          const copy = skill(request.new_name, 'user', 'Spawn agents');
          user = [...user, copy];
          return Promise.resolve({ type: 'skill_detail', skill: copy, content: '', files: [] });
        }
        case 'skill_resolve_conflict':
          conflicts = conflicts.filter((c) => c.id !== request.id);
          // PurePoint's built-in replaces the person's skill in the same folder.
          if (request.keep === 'purepoint') {
            user = user.filter((s) => s.name !== request.id);
            builtins = [...builtins, skill(request.id, 'builtin')];
          }
          return Promise.resolve({ type: 'ok' });
        case 'skill_delete':
          user = user.filter((s) => s.name !== request.name);
          return Promise.resolve({ type: 'ok' });
        default:
          return Promise.resolve({ type: 'ok' });
      }
    },
  });
  const host = memoryFileHost({
    [`${HOME}\\pu\\SKILL.md`]: '---\nname: pu\n---\n\n# pu\n',
    [`${HOME}\\pu-copy\\SKILL.md`]: '---\nname: pu-copy\n---\n\n# pu\n',
    [`${HOME}\\review\\SKILL.md`]: '---\nname: review\n---\n\n# review\n',
  });
  render(<SkillsTab state={state} projectRoots={[]} host={host} />);
  return { state, sent };
}

describe('SkillsTab', () => {
  it('shows no first-run card while loading or when loading failed', async () => {
    const { state } = setup({ failLoad: true });
    expect(screen.getByTestId('skills-loading')).toBeInTheDocument();
    expect(screen.queryByTestId('skills-empty')).toBeNull();
    await state.load([]);
    expect(await screen.findByText('Could not load skills: daemon down')).toBeInTheDocument();
    expect(screen.queryByTestId('skills-empty')).toBeNull();
    expect(screen.queryByText('None yet')).toBeNull();
  });

  it("offers no rename or delete in a built-in's file tree", async () => {
    const { state } = setup();
    await state.load([]);
    const detail = await screen.findByTestId('skill-detail');
    const row = await within(detail).findByRole('treeitem', { name: /SKILL\.md/ });
    fireEvent.contextMenu(row, { clientX: 10, clientY: 10 });
    const menu = within(screen.getByRole('menu'));
    expect(menu.getByRole('menuitem', { name: 'Copy Path' })).toBeInTheDocument();
    expect(menu.queryByRole('menuitem', { name: 'Rename…' })).toBeNull();
    expect(menu.queryByRole('menuitem', { name: 'Delete…' })).toBeNull();
  });

  it('makes an open skill read-only when its folder becomes the built-in', async () => {
    const mine = {
      ...skill('pu-design', 'user'),
      dir: `${HOME}\\pu`,
      path: `${HOME}\\pu\\SKILL.md`,
    };
    const conflict: SkillConflict = {
      id: 'pu',
      name: 'pu',
      current: { source: 'current', path: `${HOME}\\pu`, description: '', modified_ms: 2 },
      parked: [],
      builtin: true,
    };
    const { state } = setup({
      builtins: [],
      user: [{ ...mine, name: 'pu' }],
      conflicts: [conflict],
    });
    await state.load([]);
    const detail = await screen.findByTestId('skill-detail');
    expect(await within(detail).findByRole('button', { name: 'Delete' })).toBeInTheDocument();
    expect(within(detail).queryByText(/Built in, read-only/)).toBeNull();

    await state.resolve(conflict, 'purepoint', []);
    expect(
      await within(screen.getByTestId('skill-detail')).findByText(
        /Built in, read-only: PurePoint updates this skill/,
      ),
    ).toBeInTheDocument();
  });

  it('asks before deleting a skill', async () => {
    const { state, sent } = setup({ user: [skill('review', 'user')] });
    await state.load([]);
    fireEvent.click(await screen.findByRole('button', { name: 'Delete' }));
    const dialog = within(screen.getByRole('dialog'));
    expect(dialog.getByText(/no agent gets it any more/)).toBeInTheDocument();
    expect(sent.some((r) => r.type === 'skill_delete')).toBe(false);
    fireEvent.click(dialog.getByRole('button', { name: 'Delete' }));
    await waitFor(() => {
      expect(sent.find((r) => r.type === 'skill_delete')).toEqual({
        type: 'skill_delete',
        name: 'review',
      });
    });
  });

  it('shows the first-run state beside the built-ins, and opens a built-in read-only', async () => {
    const { state } = setup();
    await state.load([]);
    const empty = await screen.findByTestId('skills-empty');
    expect(empty).toHaveTextContent('No skills yet');
    expect(within(empty).getByRole('button', { name: /Write a skill/ })).toBeInTheDocument();
    expect(
      within(empty).getByRole('button', { name: /Bring in existing skills/ }),
    ).toBeInTheDocument();
    expect(screen.getByText('updates with the app')).toBeInTheDocument();

    const detail = await screen.findByTestId('skill-detail');
    expect(detail).toHaveTextContent('Every agent · Claude, Codex and OpenCode all get it');
    expect(
      await within(detail).findByText(/Built in, read-only: PurePoint updates this skill/),
    ).toBeInTheDocument();
    expect(within(detail).queryByRole('button', { name: 'Delete' })).toBeNull();
  });

  it('duplicates a built-in to edit it, and selects the copy', async () => {
    const { state, sent } = setup();
    await state.load([]);
    fireEvent.click(await screen.findByRole('button', { name: 'Duplicate to edit' }));
    const dialog = within(screen.getByRole('dialog'));
    expect(dialog.getByLabelText<HTMLInputElement>('Name').value).toBe('pu-copy');
    fireEvent.click(dialog.getByRole('button', { name: 'Duplicate' }));

    await waitFor(() => {
      expect(screen.queryByRole('dialog')).toBeNull();
    });
    expect(sent.find((r) => r.type === 'skill_duplicate')).toEqual({
      type: 'skill_duplicate',
      name: 'pu',
      new_name: 'pu-copy',
    });
    const detail = await screen.findByTestId('skill-detail');
    await waitFor(() => {
      expect(within(detail).getByRole('heading', { name: 'pu-copy' })).toBeInTheDocument();
    });
    expect(within(detail).getByRole('button', { name: 'Delete' })).toBeInTheDocument();
    expect(screen.queryByTestId('skills-empty')).toBeNull();
  });

  it('asks which copy of a conflicting skill to keep', async () => {
    const conflict: SkillConflict = {
      id: 'review',
      name: 'review',
      current: { source: 'current', path: `${HOME}\\review`, description: 'new', modified_ms: 2 },
      parked: [
        {
          source: 'claude',
          path: 'C:\\Users\\me\\.pu\\skill-conflicts\\review\\claude',
          found_at: 'C:\\Users\\me\\.claude\\skills\\review',
          description: 'old',
          modified_ms: 1,
        },
      ],
      builtin: false,
    };
    const { state, sent } = setup({ user: [skill('review', 'user')], conflicts: [conflict] });
    await state.load([]);
    fireEvent.click(await screen.findByRole('button', { name: 'Choose' }));
    const card = await screen.findByTestId('skill-conflict');
    expect(card).toHaveTextContent("From Claude's skills folder");
    expect(card).toHaveTextContent('C:\\Users\\me\\.claude\\skills\\review');
    (globalThis as OpenerSpyGlobal).__PU_OPENER_SPY__ = [];
    fireEvent.click(within(card).getAllByRole('button', { name: 'Show' })[1] as HTMLElement);
    expect((globalThis as OpenerSpyGlobal).__PU_OPENER_SPY__).toEqual([
      'reveal:C:\\Users\\me\\.pu\\skill-conflicts\\review\\claude',
    ]);

    const keep = within(card).getAllByRole('button', { name: 'Keep this' });
    fireEvent.click(keep[1] as HTMLElement);
    // Nothing is deleted until the person confirms, and the prompt names what goes.
    const confirm = within(card).getByRole('alertdialog');
    expect(confirm).toHaveTextContent(
      `Keep from claude's skills folder? This deletes the copy agents use now (${HOME}\\review)`,
    );
    expect(sent.some((r) => r.type === 'skill_resolve_conflict')).toBe(false);
    fireEvent.click(within(confirm).getByRole('button', { name: 'Cancel' }));
    expect(within(card).queryByRole('alertdialog')).toBeNull();
    expect(sent.some((r) => r.type === 'skill_resolve_conflict')).toBe(false);

    fireEvent.click(within(card).getAllByRole('button', { name: 'Keep this' })[1] as HTMLElement);
    fireEvent.click(
      within(within(card).getByRole('alertdialog')).getByRole('button', {
        name: 'Delete the other copy',
      }),
    );

    await waitFor(() => {
      expect(screen.queryByRole('dialog')).toBeNull();
    });
    expect(sent.find((r) => r.type === 'skill_resolve_conflict')).toEqual({
      type: 'skill_resolve_conflict',
      id: 'review',
      keep: 'claude',
    });
  });
});
