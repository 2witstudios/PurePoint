import type { Request, Response } from '../protocol';
import type { DaemonRequester } from '../services/daemonConnection.ts';

export type MachineHome = Extract<Response, { type: 'machine_home' }>;

export async function readMachineHome(client: DaemonRequester): Promise<MachineHome> {
  const reply = await client.send({ type: 'open_machine_home' });
  if (reply.type === 'machine_home') return reply;
  if (reply.type === 'error' && reply.code !== 'PARSE_ERROR') throw new Error(reply.message);
  throw new Error('Update PurePoint on this machine to use Home sessions.');
}

export function spawnHomeRequest(
  scope: string,
  launch: Extract<Request, { type: 'spawn' }>,
): Request {
  return {
    type: 'spawn_machine_home',
    scope,
    request_id: crypto.randomUUID(),
    launch: { ...launch, project_root: '' },
  };
}

export async function addGitProject(
  client: DaemonRequester,
  scope: string,
  path: string,
): Promise<void> {
  const reply = await client.send({ type: 'add_project', scope, project_root: path });
  if (reply.type !== 'init_result') {
    throw new Error(
      reply.type === 'error' ? reply.message : 'The daemon did not register the project.',
    );
  }
}
