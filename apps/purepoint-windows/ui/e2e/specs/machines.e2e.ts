// Machines (WIN-8.14): add a machine, see it healthy in Settings › Devices, open a project on it
// through its Home launcher's remote folder picker, and stream an agent's terminal from it. The
// sidebar has no Computers section (MESH-ONE): a computer's Home opens from its Devices row, and
// its running sessions sit in the sidebar's Home group. The "machine" is a second daemon in its
// own temp HOME (wdio.conf.ts), reached through the app's ssh relay with a fake `ssh.cmd` as
// `PU_SSH` (fixtures/fakeSsh.ts) that runs `pu daemon proxy` against that daemon.

import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { browser, $, $$, expect } from '@wdio/globals';
import { DaemonFixture } from '../fixtures/daemon.ts';
import { workspace } from '../fixtures/paths.ts';
import { agentRow, agentRowSelector, projectRow } from '../fixtures/sidebar.ts';

const echoScript = join(workspace.appDir, 'ui', 'e2e', 'fixtures', 'echo-bytes.mjs');

interface HookWindow {
  __PU_TERMINAL_STATS__?: boolean;
  __puTerminals: { text(agentId: string): string | null };
}

function env(name: string): string {
  const value = process.env[name];
  if (value === undefined) throw new Error(`${name} is not set`);
  return value;
}

/** Settings › Devices, open. */
async function openDevices() {
  await browser.keys(['Control', ',']);
  const settings = $('[data-testid="settings-view"]');
  await expect(settings).toBeDisplayed();
  await $('[data-testid="settings-section-devices"]').click();
  return settings;
}

/** An SSH computer's row in Settings › Devices, by its machines.json id. */
function devicesRow(id: string) {
  return $(`[data-testid="devices-computer-${id}"]`);
}

/** The computer's Home launcher, from its row in Settings › Devices (which closes Settings). */
async function openHome(id: string) {
  await openDevices();
  const home = devicesRow(id).$('button=Home…');
  await expect(home).toBeEnabled({ wait: 30_000 });
  await home.click();
  await $('[data-testid="settings-view"]').waitForExist({ reverse: true });
  const palette = $('[data-testid="command-palette"]');
  await expect(palette).toBeDisplayed({ wait: 30_000 });
  return palette;
}

async function screenText(agentId: string): Promise<string> {
  return (
    (await browser.execute(
      (id) => (window as unknown as HookWindow).__puTerminals.text(id),
      agentId,
    )) ?? ''
  );
}

describe('Machines', () => {
  const local = DaemonFixture.current();
  const remoteRoot = env('PU_E2E_REMOTE_ROOT');
  const remote = DaemonFixture.existing(remoteRoot);
  const remoteHome = join(remoteRoot, 'home');
  const remoteProject = join(remoteHome, 'remote-project');
  const sshLog = join(env('PU_E2E_RUN_ROOT'), 'fake-ssh', 'ssh.log');
  let agentId = '';
  /** The added machine's machines.json id. */
  let machineId = '';

  before(async () => {
    await expect(projectRow('e2e-project')).toBeDisplayed({ wait: 30_000 });
    await browser.execute(() => {
      (window as unknown as HookWindow).__PU_TERMINAL_STATS__ = true;
    });
  });

  it('given Add Machine, should save it untrusted, then show it healthy once trusted SSH is on', async () => {
    // The footer's Add computer opens the SSH form (LANP pairing is gone, C47).
    await $('button[aria-label="Add computer"]').click();
    const sheet = $('[data-testid="add-machine-sheet"]');
    await expect(sheet).toBeDisplayed();
    await sheet.$('input[placeholder="studio"]').setValue('local');
    await sheet.$('input[placeholder="alias or user@host[:port]"]').setValue('fakehost');
    await sheet.$('button=Add').click();
    await expect(sheet).not.toBeExisting({ wait: 10_000 });

    // The shared registry `pu machine` reads (pu-core's schema).
    const registry = JSON.parse(readFileSync(join(local.home, '.pu', 'machines.json'), 'utf8')) as {
      version: number;
      machines: { id: string; name: string; ssh_host: string; trusted?: boolean }[];
    };
    expect(registry.version).toBe(1);
    expect(registry.machines.map((m) => [m.name, m.ssh_host, m.trusted ?? false])).toEqual([
      ['local', 'fakehost', false],
    ]);
    const id = registry.machines[0]?.id ?? '';
    machineId = id;

    // A new SSH machine is neither trusted nor a mesh computer, so the app doesn't relay to it.
    const settings = await openDevices();
    const row = devicesRow(id);
    await expect(row).toBeDisplayed({ wait: 30_000 });
    await expect(row).toHaveText(expect.stringContaining('Not in the mesh'), { wait: 30_000 });

    // Settings › Devices › Trusted SSH (MESH-SSH, D-H5): the app relays to it over SSH.
    const trusted = $(`[data-testid="devices-trusted-${id}"] input[role="switch"]`);
    await expect(trusted).toBeDisplayed({ wait: 15_000 });
    await trusted.click();
    await expect(trusted).toBeSelected({ wait: 15_000 });

    // Healthy: the relayed `health` answered with this app's protocol.
    await expect(row).toHaveText(expect.stringContaining('Connected'), { wait: 60_000 });
    await expect(row).not.toHaveText(expect.stringContaining('Not in the mesh'));
    await browser.keys('Escape');
    await settings.waitForExist({ reverse: true });
    // Through the relay: the uname probe, then the machine's one multiplexed `pu daemon proxy`
    // (MACH-013) with connection sharing off.
    const log = readFileSync(sshLog, 'utf8').replace(/"/g, '');
    expect(log).toContain('uname -s');
    expect(log).toMatch(/-o ControlMaster=no -o ControlPath=none fakehost pu daemon proxy --mux/);
  });

  it('given the folder picker, should open a project on the machine', async () => {
    const palette = await openHome(machineId);
    await expect(palette.$('span=Terminal')).toBeDisplayed();
    await expect(palette.$('span=Worktree')).not.toBeExisting();
    await palette.$('span=Add Project…').doubleClick();
    await expect(palette).not.toBeExisting();
    const picker = $('[data-testid="remote-folder-picker"]');
    await expect(picker).toBeDisplayed();
    // It starts at the machine user's home, listing folders through the machine's daemon.
    await expect($('[data-testid="remote-folder-path"]')).toHaveText(remoteHome, {
      wait: 30_000,
    });
    const folder = $('[data-testid="remote-folder-remote-project"]');
    await expect(folder).toBeDisplayed();
    await folder.click();
    await picker.$('button=Open').click();
    await expect(picker).not.toBeExisting({ wait: 30_000 });

    // The machine's daemon registered it, and it is a project in the tree like any other.
    expect(existsSync(join(remoteProject, '.pu', 'manifest-v2.json'))).toBe(true);
    const row = projectRow('remote-project');
    await expect(row).toBeDisplayed({ wait: 30_000 });
  });

  it("given a remote machine's Devices row, should launch a Home terminal from its Home launcher", async () => {
    const palette = await openHome(machineId);
    await expect(palette.$('.palette-scope')).toHaveText(expect.stringContaining('local / Home'));
    await palette.$('span=Terminal').doubleClick();
    await expect(palette.$('textarea[aria-label="Prompt"]')).toBeFocused();
    await browser.keys(['Enter']);
    await expect(palette).not.toBeExisting({ wait: 15_000 });

    let homeAgentId = '';
    await browser.waitUntil(
      async () => {
        const { stdout } = await remote.pu(['--home', 'status', '--json'], remoteHome);
        homeAgentId = /"id"\s*:\s*"(ag-home-[^"]+)"/.exec(stdout)?.[1] ?? '';
        return homeAgentId !== '';
      },
      { timeout: 30_000, timeoutMsg: 'remote Home session did not appear' },
    );
    // A running session at a computer's root sits under that computer's row, above the projects.
    await expect(agentRow(homeAgentId)).toBeExisting({ wait: 30_000 });
    expect(await $$('[data-testid^="sidebar-row-computer-"]').length).toBe(2);
    await expect(
      $(`[data-testid="terminal-pane"][data-agent-id="${homeAgentId}"] .xterm`),
    ).toBeDisplayed({ wait: 30_000 });
    expect(existsSync(join(remoteHome, '.git'))).toBe(false);
    expect(existsSync(join(remoteHome, '.pu', 'manifest.json'))).toBe(false);

    const { stdout: localStatus } = await local.pu(['--home', 'status', '--json']);
    expect(localStatus).not.toContain(homeAgentId);
  });

  it('given an agent on the machine, should stream its terminal over the relay', async () => {
    const log = join(remoteRoot, 'echo.log');
    const { stdout } = await remote.pu(
      [
        'spawn',
        '--root',
        '--agent',
        'terminal',
        '--command',
        `node ${echoScript} echo ${log}`,
        '--json',
      ],
      remoteProject,
    );
    const match = /"(?:agent_id|id)"\s*:\s*"([^"]+)"/.exec(stdout);
    if (!match?.[1]) throw new Error(`pu spawn printed no agent id: ${stdout}`);
    agentId = match[1];

    // Status streams from the machine's daemon: the agent's workspace appears under its project.
    await expect(agentRow(agentId)).toBeExisting({ wait: 60_000 });
    await browser.execute((selector) => {
      document
        .querySelector(selector)
        ?.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, button: 0 }));
    }, agentRowSelector(agentId));
    const pane = $(`[data-testid="terminal-pane"][data-agent-id="${agentId}"] .xterm`);
    await expect(pane).toBeDisplayed({ wait: 30_000 });
    await browser.waitUntil(async () => (await screenText(agentId)).includes('ECHO READY'), {
      timeout: 60_000,
      timeoutMsg: 'the remote agent never showed ECHO READY',
    });

    // Input goes back to the machine's agent through the same relay.
    await pane.click();
    await browser.keys(['z']);
    await browser.waitUntil(() => existsSync(log) && readFileSync(log, 'utf8').includes('7a'), {
      timeout: 30_000,
      timeoutMsg: 'the remote agent never read the typed key',
    });
    await browser.waitUntil(async () => (await screenText(agentId)).includes('RX 7a'), {
      timeout: 30_000,
      timeoutMsg: 'the echo never came back',
    });
  });
});
