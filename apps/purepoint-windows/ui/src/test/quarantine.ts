// Test quarantine (AOPS-3): a known-flaky test is skipped with its issue code, and the nightly
// Quarantine workflow runs it with PU_RUN_QUARANTINED=1 to see whether it is fixed.
//
//   it.skipIf(quarantined('MESH-ISSUE.3: live duration races useNow'))('…', …)   // vitest
//   (quarantined('MESH-ISSUE.5: WebView2 .61 start') ? it.skip : it)('…', …)    // wdio (mocha)

const CODE = /^[A-Z][A-Z0-9]*-ISSUE\.\d+: \S/;

/** Node's environment (the app's tsconfig has no Node types). */
const env = (globalThis as unknown as { process?: { env: Record<string, string | undefined> } })
  .process?.env;

/**
 * Whether to skip a quarantined test: true, unless the nightly run asks for quarantined tests.
 * `reason` must start with the issue code, e.g. `MESH-ISSUE.3: why it flakes`.
 */
export function quarantined(reason: string): boolean {
  if (!CODE.test(reason)) {
    throw new Error(`quarantine reason must start with an issue code (EPIC-ISSUE.n: …): ${reason}`);
  }
  return env?.PU_RUN_QUARANTINED !== '1';
}
