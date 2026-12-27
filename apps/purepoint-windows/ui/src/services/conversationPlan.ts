import type { RuntimeRequest } from '../protocol';
import type { DaemonRequester } from './daemonConnection.ts';

/** A question with a whole plan: the request as it is to be shown, and every line. */
export interface PlanQuestion {
  request: RuntimeRequest;
  plan: readonly string[];
}

/** The question that the request `requestId` stands in for; null when it can't be had. */
export async function readPlanQuestion(
  client: DaemonRequester,
  agentId: string,
  requestId: string,
): Promise<PlanQuestion | null> {
  const response = await client.send({
    type: 'conversation_plan',
    agent_id: agentId,
    request_id: requestId,
  });
  if (response.type !== 'conversation_plan' || response.plan.length === 0) return null;
  return { request: response.request, plan: response.plan };
}
