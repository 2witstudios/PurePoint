// The palette's Role (ROLE-13): Full is chosen, another goes with the agent, and one the person has
// not approved starts nothing until they do.
import { act, fireEvent, render, screen } from '@testing-library/react';
import { beforeAll, describe, expect, it, vi } from 'vitest';
import { CLAUDE, CODEX, TERMINAL } from '../../model/agentVariant.ts';
import {
  type CommandPaletteItem,
  type CommandPaletteResult,
  agentDefItem,
  builtInItem,
} from '../../model/commandPalette.ts';
import { agentDef } from '../../model/commandPaletteFixtures.ts';
import type { RoleInfo } from '../../protocol';
import { CommandPalettePanel } from './CommandPalettePanel.tsx';

beforeAll(() => {
  Element.prototype.scrollIntoView = () => undefined;
});

const full: RoleInfo = {
  name: 'full',
  place: 'built_in',
  approved: true,
  digest: 'f',
  content: '',
};
const reviewer: RoleInfo = {
  name: 'reviewer',
  place: 'built_in',
  approved: true,
  digest: 'r',
  content: 'commands: [git status]\n',
  role: { description: 'Reads code.', permissions: ['read'], commands: ['git status'] },
};
const changed: RoleInfo = {
  ...reviewer,
  name: 'tester',
  place: 'project',
  approved: false,
  approved_before: 'commands: [git status]\n',
  content: 'commands: [git push]\n',
};

async function open(item: CommandPaletteItem, roles: RoleInfo[] | null) {
  const onSelect = vi.fn<(result: CommandPaletteResult) => void>();
  const source = {
    list: () => Promise.resolve(roles),
    approve: vi.fn<(role: RoleInfo) => Promise<string | null>>(),
  };
  const at = () => source;
  render(
    <CommandPalettePanel
      items={[item]}
      initialItem={item}
      roles={at}
      onSelect={onSelect}
      onDismiss={() => undefined}
    />,
  );
  await act(async () => {
    await Promise.resolve();
  });
  return { onSelect, source };
}

const choose = (role: string) => {
  fireEvent.change(screen.getByRole('combobox', { name: 'Role' }), { target: { value: role } });
};
const enter = () => {
  fireEvent.keyDown(screen.getByRole('textbox', { name: 'Prompt' }), { key: 'Enter' });
};

describe('the palette Role', () => {
  it('is Full until another is chosen, which goes with the agent', async () => {
    const { onSelect } = await open(builtInItem(CLAUDE), [full, reviewer, changed]);
    expect(screen.getByRole('combobox', { name: 'Role' })).toHaveValue('full');
    expect(screen.queryByRole('status')).toBeNull();
    choose('reviewer');
    expect(screen.getByRole('status')).toHaveTextContent('not by a sandbox');
    enter();
    expect(onSelect).toHaveBeenCalledWith(expect.objectContaining({ role: 'reviewer' }));
  });

  it('is not mentioned to someone who has written none', async () => {
    const { onSelect } = await open(builtInItem(CLAUDE), [full, reviewer]);
    expect(screen.queryByRole('combobox', { name: 'Role' })).toBeNull();
    enter();
    expect(onSelect).toHaveBeenCalledOnce();
  });

  it('is what an agent is set up with', async () => {
    const item = agentDefItem(agentDef('mine', { role: 'reviewer' }));
    await open(item, [full, reviewer]);
    expect(screen.getByRole('combobox', { name: 'Role' })).toHaveValue('reviewer');
  });

  it('starts nothing in a role that changed until it is approved', async () => {
    const roles = [full, changed];
    const { onSelect, source } = await open(builtInItem(CLAUDE), roles);
    choose('tester');
    const region = screen.getByRole('region', { name: 'What changed' });
    expect(region).toHaveTextContent('removed: commands: [git status]');
    expect(region).toHaveTextContent('added: commands: [git push]');
    expect(screen.queryByRole('textbox', { name: 'Prompt' })).toBeNull();

    source.approve.mockResolvedValueOnce('It changed again.');
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Approve tester' }));
      await Promise.resolve();
    });
    expect(screen.getByRole('alert')).toHaveTextContent('It changed again.');

    roles[1] = { ...changed, approved: true };
    source.approve.mockResolvedValueOnce(null);
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Approve tester' }));
      await Promise.resolve();
    });
    expect(source.approve).toHaveBeenLastCalledWith(changed);
    expect(screen.queryByRole('region')).toBeNull();
    expect(screen.getByRole('textbox', { name: 'Prompt' })).toHaveFocus();
    expect(onSelect).not.toHaveBeenCalled();
    enter();
    expect(onSelect).toHaveBeenCalledWith(expect.objectContaining({ role: 'tester' }));
  });

  it('starts nothing in a role that this kind of agent cannot be held to', async () => {
    const { onSelect } = await open(builtInItem(CODEX), [full, reviewer, changed]);
    choose('reviewer');
    expect(screen.getByRole('status')).toHaveTextContent('only Claude');
    enter();
    expect(onSelect).not.toHaveBeenCalled();
  });

  it('is left out for a terminal', async () => {
    await open(builtInItem(TERMINAL), [full, reviewer]);
    expect(screen.queryByRole('combobox', { name: 'Role' })).toBeNull();
  });

  it('is left out where a computer has none to offer', async () => {
    const { onSelect } = await open(builtInItem(CLAUDE), null);
    expect(screen.queryByRole('combobox', { name: 'Role' })).toBeNull();
    enter();
    expect(onSelect).toHaveBeenCalledOnce();
  });
});
