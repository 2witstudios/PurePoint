// The Agents hub's Skills tab (WIN-8.7) against an in-memory daemon and file host: the groups,
// a built-in opening read-only, Duplicate to edit, the first-run empty state and the conflict
// prompt.
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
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

function setup(options: { user?: SkillInfo[]; conflicts?: SkillConflict[] } = {}) {
  let user = options.user ?? [];
  let conflicts = options.conflicts ?? [];
  const sent: Request[] = [];
  const state = new SkillsState({
    send(request: Request): Promise<Response> {
      sent.push(request);
      switch (request.type) {
        case 'skills_list':
          return Promise.resolve({ type: 'skill_list', skills: [PU, ...user], conflicts });
        case 'skill_duplicate': {
          const copy = skill(request.new_name, 'user', 'Spawn agents');
          user = [...user, copy];
          return Promise.resolve({ type: 'skill_detail', skill: copy, content: '', files: [] });
        }
        case 'skill_resolve_conflict':
          conflicts = conflicts.filter((c) => c.id !== request.id);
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
    const keep = within(card).getAllByRole('button', { name: 'Keep this' });
    fireEvent.click(keep[1] as HTMLElement);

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
