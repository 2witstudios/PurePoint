import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { levelThatCounts, listedRoles } from '../../model/computerUse.ts';
import { meshDay } from '../../model/meshDeviceText.ts';
import type { ComputerTrust, Request, Response, RoleInfo } from '../../protocol';
import { SettingsComputerUseView } from './SettingsComputerUseView.tsx';

const SHOP = { projectRoot: '/code/shop-app', projectName: 'shop-app' };
const SITE = { projectRoot: '/code/website', projectName: 'website' };

function roleInfo(name: string, level?: ComputerTrust, more: Partial<RoleInfo> = {}): RoleInfo {
  return {
    name,
    place: 'project',
    role: {
      description: `What ${name} does`,
      permissions: ['read'],
      ...(level === undefined ? {} : { computer: { level } }),
    },
    approved: true,
    digest: `d-${name}-${level ?? 'same'}`,
    content: `description: What ${name} does\n`,
    path: `/roles/${name}.yaml`,
    ...more,
  };
}

function without(role: RoleInfo, field: 'path' | 'role' | 'approved_before'): RoleInfo {
  const rest = { ...role };
  Reflect.deleteProperty(rest, field);
  return rest;
}

const builtIn = (name: string): RoleInfo =>
  without(roleInfo(name, undefined, { place: 'built_in' }), 'path');

function renderRoles(
  trust: ComputerTrust,
  roles: Record<string, RoleInfo[]>,
  { held = true, projects = [SHOP, SITE] } = {},
) {
  const now = structuredClone(roles);
  const sent: Request[] = [];
  const daemon: { refuses: string | null; unreadable: string | null } = {
    refuses: null,
    unreadable: null,
  };
  const listOf = (root: string): Response => ({ type: 'role_list', roles: now[root] ?? [] });
  const client = {
    send: (request: Request): Promise<Response> => {
      sent.push(request);
      const refused = (message: string): Promise<Response> =>
        Promise.resolve({ type: 'error', code: 'X', message });
      if (request.type === 'computer_trust') {
        const tools = [{ name: 'hand', held }];
        return Promise.resolve({
          type: 'computer_trust',
          trust,
          rules: [],
          tools,
          never_ask: false,
        });
      }
      if (request.type === 'role_list') {
        if (request.project_root === daemon.unreadable) return refused('No such folder.');
        return Promise.resolve(listOf(request.project_root));
      }
      if (request.type !== 'role_trust_set' && request.type !== 'role_approve') {
        return refused('Not asked for here.');
      }
      if (daemon.refuses !== null) return refused(daemon.refuses);
      now[request.project_root] = (now[request.project_root] ?? []).map((role) => {
        if (role.name !== request.name) return role;
        if (request.type === 'role_trust_set') return roleInfo(role.name, request.trust);
        return without({ ...role, approved: true }, 'approved_before');
      });
      return Promise.resolve(listOf(request.project_root));
    },
  };
  render(<SettingsComputerUseView client={client} projects={projects} />);
  return { sent, daemon };
}

const row = (name: string) => screen.findByRole('group', { name: `The role ${name}` });
const levelOf = (name: string) =>
  screen.findByRole('combobox', { name: `How much agents in the role ${name} may do` });
const asks = (sent: readonly Request[]) => sent.filter(({ type }) => type === 'role_trust_set');

const opener = globalThis as { __PU_TEST_HOOKS__?: boolean; __PU_OPENER_SPY__?: string[] };

describe('Settings › Computer use › Roles', () => {
  beforeEach(() => {
    opener.__PU_OPENER_SPY__ = [];
  });
  afterEach(() => {
    delete opener.__PU_OPENER_SPY__;
    vi.restoreAllMocks();
  });

  it('should list every role once, the own ones first and Full not at all', () => {
    const everywhere = roleInfo('fixer', 'off', { place: 'machine' });
    const listed = listedRoles([
      { project: SHOP, roles: [builtIn('full'), builtIn('reviewer'), everywhere, roleInfo('up')] },
      { project: SITE, roles: [builtIn('reviewer'), everywhere, roleInfo('up')] },
    ]);
    expect(listed.map(({ role, where }) => `${role.name}: ${where}`)).toEqual([
      'fixer: Every project',
      'up: Only in shop-app',
      'up: Only in website',
      'reviewer: Built in',
    ]);
    expect(listedRoles([{ project: SHOP, roles: [builtIn('reviewer')] }])).toEqual([]);
  });

  it('should say that an agent approved a role, and what the person had set', async () => {
    const at = 1_790_000_000;
    const by = { agent: 'ag-1', at };
    renderRoles('ask', {
      [SHOP.projectRoot]: [
        roleInfo('uploader', 'full', {
          approved_by: { ...by, agent_name: 'Build', raised_from: 'ask' },
        }),
        roleInfo('fixer', undefined, { approved_by: { ...by, raised_from: 'off' } }),
        roleInfo('quiet', 'off', { approved_by: by }),
        roleInfo('mine', 'full'),
      ],
    });
    const when = `approved it on ${meshDay(at)}, while “Never ask me” was on.`;
    const said = async (name: string) =>
      within(await row(name)).queryByTestId('role-by-agent')?.textContent;
    expect(await said('uploader')).toBe(
      `The agent “Build” ${when} You had set Ask me first, now it says Full.`,
    );
    expect(await said('fixer')).toBe(
      `An agent ${when} You had set Off, now it says as much as this PC allows.`,
    );
    expect(await said('quiet')).toBe(`An agent ${when}`);
    expect(await said('mine')).toBeUndefined();
  });

  it('should say which rule of a role is left out, and still let the role count', async () => {
    const left_out = '/x/uploader.yaml, line 9: no rule allows every file';
    renderRoles('ask', {
      [SHOP.projectRoot]: [roleInfo('uploader', 'ask', { left_out }), roleInfo('fixer', 'ask')],
    });
    const uploader = await row('uploader');
    expect(within(uploader).getByTestId('role-left-out')).toHaveTextContent(left_out);
    expect(uploader).toHaveTextContent('On this PC now: Ask me first');
    expect(within(await row('fixer')).queryByTestId('role-left-out')).toBeNull();
  });

  it('should let the stricter of a role and the computer count', () => {
    expect(levelThatCounts('ask', 'full')).toBe('ask');
    expect(levelThatCounts('ask', 'off')).toBe('off');
    expect(levelThatCounts('full', undefined)).toBe('full');
    expect(levelThatCounts('off', undefined)).toBe('off');
  });

  it('should show what comes out for each role, its rules, and only the built-in one unchanging', async () => {
    renderRoles('ask', {
      [SHOP.projectRoot]: [
        roleInfo('uploader', 'full', { rules: [{ answer: 'never', about: 'pay anywhere' }] }),
        roleInfo('fixer', 'off'),
        roleInfo('notes'),
        builtIn('reviewer'),
      ],
    });
    const uploader = await row('uploader');
    expect(uploader).toHaveTextContent('Only in shop-app · What uploader does');
    expect(uploader).toHaveTextContent('On this PC now: Ask me first, as this PC allows no more');
    expect(within(uploader).getByText('1 rule')).toBeInTheDocument();
    expect(uploader).toHaveTextContent('NeverPay anywhere');
    expect((await row('fixer')).textContent).toContain('On this PC now: OffOpen file');
    expect((await row('notes')).textContent).toContain('On this PC now: Ask me firstOpen file');
    expect(await levelOf('notes')).toHaveDisplayValue('Same as this PC');
    const reviewer = await row('reviewer');
    expect(within(reviewer).queryByRole('combobox')).toBeNull();
    expect(within(reviewer).queryByRole('button')).toBeNull();
    expect(reviewer).toHaveTextContent('Same as this PC');
  });

  it('should write a level into the role as it was shown', async () => {
    const { sent } = renderRoles('ask', { [SITE.projectRoot]: [roleInfo('mail', 'ask')] });
    fireEvent.change(await levelOf('mail'), { target: { value: 'off' } });
    await waitFor(async () => {
      expect(await levelOf('mail')).toHaveDisplayValue('Off');
    });
    const about = { type: 'role_trust_set', project_root: SITE.projectRoot, name: 'mail' };
    expect(asks(sent)).toEqual([{ ...about, digest: 'd-mail-ask', trust: 'off' }]);
    fireEvent.change(await levelOf('mail'), { target: { value: '' } });
    await waitFor(async () => {
      expect(await levelOf('mail')).toHaveDisplayValue('Same as this PC');
    });
    expect(asks(sent)[1]).toEqual({ ...about, digest: 'd-mail-off' });
  });

  it.each(['full', ''])(
    'given a computer at Full, should ask once before a role gets there too (%s)',
    async (chosen) => {
      const { sent } = renderRoles('full', { [SHOP.projectRoot]: [roleInfo('mail', 'ask')] });
      fireEvent.change(await levelOf('mail'), { target: { value: chosen } });
      const question = 'Let agents in the role mail use your apps without asking?';
      const dialog = await screen.findByRole('dialog', { name: question });
      fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));
      expect(await levelOf('mail')).toHaveDisplayValue('Ask me first');
      expect(asks(sent)).toEqual([]);
      fireEvent.change(await levelOf('mail'), { target: { value: chosen } });
      fireEvent.click(await screen.findByRole('button', { name: 'Use Full' }));
      await waitFor(async () => {
        expect(await row('mail')).toHaveTextContent('On this PC now: Full');
      });
      expect(asks(sent)).toHaveLength(1);
    },
  );

  it('given a computer that allows less, should not ask before a role is set to Full', async () => {
    const { sent } = renderRoles('ask', { [SHOP.projectRoot]: [roleInfo('mail', 'ask')] });
    fireEvent.change(await levelOf('mail'), { target: { value: 'full' } });
    await waitFor(async () => {
      expect(await levelOf('mail')).toHaveDisplayValue('Full');
    });
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(asks(sent)).toHaveLength(1);
  });

  it('given a refusal, should keep the level and say why', async () => {
    const { daemon } = renderRoles('ask', { [SHOP.projectRoot]: [roleInfo('mail', 'ask')] });
    daemon.refuses = 'The role changed since you looked at it.';
    fireEvent.change(await levelOf('mail'), { target: { value: 'off' } });
    expect(await screen.findByRole('alert')).toHaveTextContent(
      'That wasn’t savedThe role changed since you looked at it.',
    );
    expect(await levelOf('mail')).toHaveDisplayValue('Ask me first');
    fireEvent.click(screen.getByRole('button', { name: 'OK' }));
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('given a role that changed, should show the change before a level can be chosen', async () => {
    const changed = roleInfo('mail', 'ask', {
      approved: false,
      approved_before: 'description: Before\n',
    });
    renderRoles('ask', { [SHOP.projectRoot]: [changed] });
    expect(await row('mail')).toHaveTextContent(
      'Changed since you approved it. No agent can start in it until you approve it.',
    );
    expect(await levelOf('mail')).toBeDisabled();
    fireEvent.click(screen.getByRole('button', { name: 'Look at the change…' }));
    const dialog = await screen.findByRole('dialog', { name: 'What changed in the role mail' });
    expect(dialog).toHaveTextContent('description: Before');
    fireEvent.click(within(dialog).getByRole('button', { name: 'Approve mail' }));
    await waitFor(async () => {
      expect(await levelOf('mail')).toBeEnabled();
    });
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('given a file with a mistake, should say so and open it', async () => {
    const broken = { problem: 'unknown level `some`', approved: false };
    renderRoles('ask', {
      [SHOP.projectRoot]: [without(roleInfo('mail', undefined, broken), 'role')],
    });
    const mail = await row('mail');
    expect(mail).toHaveTextContent('This file can’t be used. Unknown level `some`');
    expect(within(mail).queryByRole('combobox')).toBeNull();
    fireEvent.click(within(mail).getByRole('button', { name: 'Open the file of the role mail' }));
    expect(opener.__PU_OPENER_SPY__).toEqual(['open-path:/roles/mail.yaml']);
  });

  it('given a project that can’t be read, should show the roles of the others', async () => {
    const { daemon } = renderRoles('ask', { [SHOP.projectRoot]: [roleInfo('mail')] });
    expect(await row('mail')).toBeInTheDocument();
    daemon.unreadable = SITE.projectRoot;
    fireEvent.change(await levelOf('mail'), { target: { value: 'off' } });
    expect(await screen.findByRole('alert')).toHaveTextContent('No such folder.');
    expect(await levelOf('mail')).toHaveDisplayValue('Off');
  });

  it('given no role of their own, should say so', async () => {
    renderRoles('ask', { [SHOP.projectRoot]: [builtIn('reviewer')] });
    expect(await screen.findByText(/^You have no roles of your own/)).toBeInTheDocument();
    expect(screen.queryByText(/^The stricter of a role/)).toBeNull();
  });

  it('given a thirdhand that no level holds, should promise nothing for roles', async () => {
    renderRoles('ask', { [SHOP.projectRoot]: [roleInfo('mail')] }, { held: false });
    expect(await screen.findByText('Your rules')).toBeInTheDocument();
    expect(screen.queryByText('Roles')).toBeNull();
  });
});
