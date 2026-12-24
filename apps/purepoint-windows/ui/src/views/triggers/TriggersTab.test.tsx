// The Agents hub's Triggers tab against an in-memory daemon.
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { Request, Response, TriggerPreset } from '../../protocol';
import { AgentsHubView } from '../agents/AgentsHubView.tsx';
import { AppStateContext } from '../shell/appContext.ts';
import { makeTestApp } from '../shell/testApp.ts';

const sent: Request[] = [];
let presets: TriggerPreset[] = [];
let refusal: string | null = null;

function reply(request: Request): Response {
  switch (request.type) {
    case 'list_trigger_presets':
      return { type: 'trigger_presets', presets };
    case 'save_trigger_preset': {
      if (refusal !== null) return { type: 'error', code: 'INVALID', message: refusal };
      const { name, description = '', scope, triggers } = request;
      presets = [...presets, { name, description, scope, triggers, error: null }];
      return { type: 'ok' };
    }
    case 'delete_trigger_preset':
      presets = presets.filter((preset) => preset.name !== request.name);
      return { type: 'ok' };
    case 'list_templates':
      return {
        type: 'template_list',
        templates: [
          { name: 'fix', description: '', agent: 'claude', source: 'local', variables: ['BUG'] },
        ],
      };
    case 'list_agent_defs':
      return { type: 'agent_def_list', agent_defs: [] };
    case 'list_swarm_defs':
      return { type: 'swarm_def_list', swarm_defs: [] };
    default:
      return { type: 'ok' };
  }
}

vi.mock('@tauri-apps/api/core', () => ({
  invoke: (command: string, args?: { json: Request }) => {
    if (command !== 'daemon_request' || args === undefined) return Promise.resolve(null);
    sent.push(args.json);
    return Promise.resolve(reply(args.json));
  },
}));

function renderTriggers() {
  const app = makeTestApp();
  app.openProject('C:\\repos\\demo');
  render(
    <AppStateContext.Provider value={app}>
      <AgentsHubView tab="triggers" />
    </AppStateContext.Provider>,
  );
}

async function openSheet() {
  renderTriggers();
  fireEvent.click(await screen.findByRole('button', { name: 'New preset' }));
  return within(screen.getByRole('dialog'));
}

beforeEach(() => {
  sent.length = 0;
  presets = [];
  refusal = null;
});

describe('TriggersTab', () => {
  it('should create a project preset of two triggers, show it and delete it', async () => {
    const dialog = await openSheet();
    const create = dialog.getByRole('button', { name: 'Create' });
    fireEvent.change(dialog.getByLabelText('Name'), { target: { value: 'ship-it' } });
    fireEvent.click(dialog.getByRole('radio', { name: 'One project' }));
    fireEvent.change(dialog.getByLabelText('Message'), { target: { value: '/simplify' } });
    fireEvent.click(dialog.getByRole('radio', { name: 'Once' }));
    fireEvent.click(dialog.getByRole('button', { name: 'Add trigger' }));
    const second = within(dialog.getByRole('region', { name: 'Trigger 2' }));
    fireEvent.click(second.getByRole('button', { name: 'Run a check' }));
    expect(create).toBeDisabled();
    fireEvent.change(second.getByLabelText('Command'), { target: { value: 'npm test' } });
    fireEvent.change(second.getByLabelText('If it fails, send'), {
      target: { value: 'prompt:fix' },
    });
    expect(create).toBeDisabled();
    fireEvent.change(second.getByLabelText('BUG'), { target: { value: 'the tests' } });
    fireEvent.click(create);

    const row = await screen.findByRole('option', { name: /ship-it/ });
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(sent.find((request) => request.type === 'save_trigger_preset')).toEqual({
      type: 'save_trigger_preset',
      project_root: 'C:\\repos\\demo',
      name: 'ship-it',
      description: '',
      scope: 'local',
      triggers: [
        {
          event: 'turn_finished',
          action: { kind: 'send', message: { text: '/simplify' } },
          repeat: 'once',
        },
        {
          event: 'turn_finished',
          action: {
            kind: 'run',
            command: 'npm test',
            on_fail: { prompt: 'fix', variables: { BUG: 'the tests' } },
          },
          repeat: 'until_passes',
          limit: 3,
        },
      ],
    });
    expect(row).toHaveTextContent('2 triggers');
    expect(row).toHaveTextContent('demo');

    fireEvent.click(row);
    const detail = within(await screen.findByTestId('trigger-preset'));
    expect(detail.getByText('/simplify · Once')).toBeInTheDocument();
    expect(detail.getByText('If it fails: fix · Until it passes · 3 rounds')).toBeInTheDocument();
    fireEvent.click(detail.getByRole('button', { name: 'Delete Preset' }));
    await waitFor(() => {
      expect(screen.queryByRole('option', { name: /ship-it/ })).toBeNull();
    });
    expect(sent.find((request) => request.type === 'delete_trigger_preset')).toMatchObject({
      project_root: 'C:\\repos\\demo',
      name: 'ship-it',
      scope: 'local',
    });
  });

  it('given a file that can’t be used, should list it with the reason', async () => {
    presets = [
      {
        name: 'gate',
        description: '',
        scope: 'global',
        triggers: [],
        error: 'triggers[0]: unknown field `spawn`',
      },
    ];
    renderTriggers();
    const row = await screen.findByRole('option', { name: /gate/ });
    expect(row).toHaveTextContent('Invalid');
    fireEvent.click(row);
    expect(await screen.findByRole('alert')).toHaveTextContent(
      'triggers[0]: unknown field `spawn`',
    );
  });

  it('given a refused save, should keep the sheet open with the reason', async () => {
    refusal = 'a preset named ship-it exists';
    const dialog = await openSheet();
    fireEvent.change(dialog.getByLabelText('Name'), { target: { value: 'ship-it' } });
    fireEvent.click(dialog.getByRole('button', { name: 'Create' }));
    expect(await dialog.findByRole('alert')).toHaveTextContent('a preset named ship-it exists');
    expect(dialog.getByLabelText('Name')).toHaveValue('ship-it');
  });

  it('given a global preset, should offer no project’s own prompts', async () => {
    const dialog = await openSheet();
    expect(dialog.queryByRole('option', { name: 'fix' })).toBeNull();
    fireEvent.click(dialog.getByRole('radio', { name: 'One project' }));
    expect(dialog.getByRole('option', { name: 'fix' })).toBeInTheDocument();
  });
});
