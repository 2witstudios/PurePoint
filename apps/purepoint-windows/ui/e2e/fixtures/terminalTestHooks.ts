type TerminalTestWindow = Window & {
  __puTerminals?: unknown;
  __PU_TERMINAL_STATS__?: boolean;
  __PU_OPENER_SPY__?: string[];
};

/** Runs in the WebView via browser.execute. */
export function enableTerminalTestHooks(): boolean {
  const page = window as TerminalTestWindow;
  // A WebDriver session can be ready before WebView2 has loaded the app document.
  if (page.__puTerminals === undefined) return false;
  page.__PU_TERMINAL_STATS__ = true;
  // Record Ctrl+clicks at the opener service without launching the system browser.
  page.__PU_OPENER_SPY__ = [];
  return true;
}
