import { afterEach, describe, expect, it } from 'vitest';
import { quarantined } from './quarantine';

const env = (globalThis as unknown as { process: { env: Record<string, string | undefined> } })
  .process.env;

describe('quarantined', () => {
  const saved = env.PU_RUN_QUARANTINED;
  afterEach(() => {
    if (saved === undefined) delete env.PU_RUN_QUARANTINED;
    else env.PU_RUN_QUARANTINED = saved;
  });

  it('given an issue-coded reason should skip the test outside the nightly run', () => {
    delete env.PU_RUN_QUARANTINED;
    expect(quarantined('MESH-ISSUE.3: timer race')).toBe(true);
  });

  it('given the nightly run should run the quarantined test', () => {
    env.PU_RUN_QUARANTINED = '1';
    expect(quarantined('MESH-ISSUE.3: timer race')).toBe(false);
  });

  it('given a reason without an issue code should refuse it', () => {
    expect(() => quarantined('flaky on CI')).toThrow(/issue code/);
    expect(() => quarantined('MESH-ISSUE.3:')).toThrow(/issue code/);
  });
});
