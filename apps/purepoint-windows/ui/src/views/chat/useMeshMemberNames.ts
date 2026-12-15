import { useEffect, useState } from 'react';
import type { MeshMemberNames } from '../../model/conversation.ts';
import type { Response } from '../../protocol';
import type { DaemonRequester } from '../../services/daemonConnection.ts';

const NONE: MeshMemberNames = new Map();

/** The member names in a `mesh_status` reply's roster; none when the daemon is in no mesh. */
export function meshMemberNamesFrom(response: Response): MeshMemberNames {
  if (response.type !== 'mesh_result') return NONE;
  return new Map((response.policy?.members ?? []).map((member) => [member.id, member.name]));
}

/**
 * The computer names of the mesh members that sent messages in this chat. Asks the agent's daemon
 * for its roster only when such a message is shown, and again when a new member appears; an older
 * daemon, or one in no mesh, leaves the labels on member IDs.
 */
export function useMeshMemberNames(
  client: DaemonRequester | null | undefined,
  machines: readonly string[],
): MeshMemberNames {
  const [names, setNames] = useState<MeshMemberNames>(NONE);
  const key = machines.join('\n');
  useEffect(() => {
    if (client == null || key === '') return;
    let current = true;
    client.send({ type: 'mesh_status' }).then(
      (response) => {
        if (current) setNames(meshMemberNamesFrom(response));
      },
      () => {
        // Labels stay on member IDs.
      },
    );
    return () => {
      current = false;
    };
  }, [client, key]);
  return names;
}
