// A chat on the scripted Codex server (codex-chat.mjs), which answers every turn at once.
import { copyFile, mkdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { DaemonFixture } from './daemon.ts';

export interface CodexChat {
  readonly agentId: string;
  /** The terminal agent the worktree was made for. */
  readonly separateId: string;
  readonly worktreeId: string;
}

/** Spawn the chat in a new worktree that a terminal agent named `name` also works in. */
export async function spawnCodexChat(fixture: DaemonFixture, name: string): Promise<CodexChat> {
  const script = fileURLToPath(new URL('./codex-chat.mjs', import.meta.url));
  const separateId = await fixture.spawnWorktreeTerminal(name);
  const peer = await fixture.pu(['status', '--agent', separateId, '--json']);
  const worktreeId = /"worktree_id"\s*:\s*"([^"]+)"/.exec(peer.stdout)?.[1];
  if (!worktreeId) throw new Error('Expected the worktree of the separate fixture agent');
  // The worktree is where the daemon put it, in its worktree home: read the manifest's path.
  const manifest = JSON.parse(
    await readFile(join(fixture.projectRoot, '.pu', 'manifest-v2.json'), 'utf8'),
  ) as { worktreesById: Record<string, { path: string }> };
  const worktreePath = manifest.worktreesById[worktreeId]?.path;
  if (!worktreePath) throw new Error(`Expected ${worktreeId} in the manifest`);
  const fixtureDirectory = join(worktreePath, '.pu');
  await mkdir(fixtureDirectory, { recursive: true });
  await copyFile(script, join(fixtureDirectory, 'codex-chat.mjs'));
  // The command parser accepts a quoted Windows executable and whitespace-delimited arguments.
  const command = `"${process.execPath.replaceAll('\\', '/')}" .pu/codex-chat.mjs`;
  await writeFile(
    join(fixture.projectRoot, '.pu', 'config.yaml'),
    [
      'agents:',
      '  fixture-codex:',
      '    name: Fixture Codex',
      `    command: ${JSON.stringify(command)}`,
      '    driver: codex',
      '    mode: chat',
    ].join('\n'),
  );
  const { stdout } = await fixture.pu([
    'spawn',
    '--worktree',
    worktreeId,
    '--agent',
    'fixture-codex',
    '--chat',
    '--json',
  ]);
  const agentId = /"(?:agent_id|id)"\s*:\s*"([^"]+)"/.exec(stdout)?.[1];
  if (!agentId) throw new Error(`Expected a fixture agent ID: ${stdout}`);
  return { agentId, separateId, worktreeId };
}

/** Every `codex` agent of the fixture's project is the scripted server, as a chat. */
export async function useScriptedCodex(fixture: DaemonFixture): Promise<void> {
  const directory = join(fixture.projectRoot, '.pu');
  const script = fileURLToPath(new URL('./codex-chat.mjs', import.meta.url));
  await copyFile(script, join(directory, 'codex-chat.mjs'));
  const command = `"${process.execPath.replaceAll('\\', '/')}" .pu/codex-chat.mjs`;
  await writeFile(
    join(directory, 'config.yaml'),
    `agents:\n  codex:\n    name: Codex\n    command: ${JSON.stringify(command)}\n    driver: codex\n    mode: chat\n`,
  );
}
