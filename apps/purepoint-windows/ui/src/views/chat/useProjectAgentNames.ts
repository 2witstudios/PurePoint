import { useMemo } from 'react';
import type { ProjectState } from '../../state/projectState.ts';

/** The caller resolves the conversation's project and host before supplying a roster. */
export function useProjectAgentNames(
  project: ProjectState | null,
): ReadonlyMap<string, string> | undefined {
  const rootAgents = project?.rootAgents;
  const worktrees = project?.worktrees;
  const available = project?.isUnavailable === false;
  return useMemo(() => {
    if (!available) return undefined;
    const roster = [...(rootAgents ?? []), ...(worktrees?.flatMap((tree) => tree.agents) ?? [])];
    return new Map(roster.map((agent) => [agent.id, agent.name]));
  }, [available, rootAgents, worktrees]);
}
