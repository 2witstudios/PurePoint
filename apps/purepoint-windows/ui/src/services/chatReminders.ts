// "Notify me" on the agent chat's usage-limit banner (REQ-CHATUI-019): a Windows toast at the
// time the limit resets, naming the agent. The notification plugin cannot schedule on Windows, so
// the app holds a timer for each reminder until it fires; reminders live for the app's session.
import { invoke } from '@tauri-apps/api/core';

export interface ReminderHost {
  post(toast: { readonly title: string; readonly body: string }): Promise<void>;
  setTimer(run: () => void, delayMs: number): unknown;
  now(): number;
}

export const tauriReminderHost: ReminderHost = {
  post: (toast) =>
    invoke('plugin:notification|notify', { options: { title: toast.title, body: toast.body } }),
  setTimer: (run, delayMs) => setTimeout(run, delayMs),
  now: () => Date.now(),
};

/** setTimeout's largest delay; a longer wait is re-armed when it fires. */
const MAX_DELAY_MS = 2_147_483_647;

/** The toast for a reset: the agent's name and what happened. */
export function usageResetToast(agent: string): { title: string; body: string } {
  return { title: agent, body: 'Usage limit reset' };
}

export class ChatReminders {
  private readonly scheduled = new Set<string>();

  constructor(private readonly host: ReminderHost = tauriReminderHost) {}

  /** Whether a reminder is set for this agent and reset time. */
  has(agentId: string, atMs: number): boolean {
    return this.scheduled.has(`${agentId}@${String(atMs)}`);
  }

  /** Post `usageResetToast(agent)` at `atMs`, once per agent and reset time. */
  scheduleUsageReset(agentId: string, agent: string, atMs: number): void {
    const key = `${agentId}@${String(atMs)}`;
    if (this.scheduled.has(key)) return;
    this.scheduled.add(key);
    const arm = () => {
      const wait = atMs - this.host.now();
      if (wait > 0) {
        this.host.setTimer(arm, Math.min(wait, MAX_DELAY_MS));
        return;
      }
      this.scheduled.delete(key);
      this.host.post(usageResetToast(agent)).catch((error: unknown) => {
        console.error('PurePoint: the usage reminder could not be shown', error);
      });
    };
    arm();
  }
}

/** The app's reminders. */
export const chatReminders = new ChatReminders();
