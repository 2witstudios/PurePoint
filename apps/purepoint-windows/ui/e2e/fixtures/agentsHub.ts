import { $, browser, expect } from '@wdio/globals';

/** The hub's tabs, inside Settings › Agents. */
export type HubTab = 'Skills' | 'Prompts' | 'Agents' | 'Swarms' | 'Triggers';

/** Opens Settings › Agents (Alt+Shift+2 works from anywhere) and picks one of the hub's tabs. */
export async function openAgentsHub(tab: HubTab): Promise<void> {
  const page = $('[data-testid="settings-agents"]');
  if (!(await page.isExisting())) await browser.keys(['Alt', 'Shift', '2']);
  await expect(page).toBeDisplayed({ wait: 10_000 });
  await page.$(`button[role="tab"]=${tab}`).click();
  await expect($('[data-testid="agents-hub"]')).toBeDisplayed();
}

/** A hub creation sheet: Settings, around it, is a dialog too. */
export const hubSheet = () => $('.hub-sheet[role="dialog"]');
