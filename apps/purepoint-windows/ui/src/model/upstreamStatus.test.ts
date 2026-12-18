// A checkout's upstream on the wire (contract C16). Port of
// apps/purepoint-macos/purepoint-macosTests/UpstreamStatusTests.swift.
import { describe, expect, it } from 'vitest';
import { identitiesByRoot, type ProjectIdentity } from './projectGroup.ts';

/** C16 fixture: two roots, one ahead 2 and behind 3 of `origin/main`, one with no upstream. */
const PUSH_FIXTURE = `{"type":"projects_changed","projects":["/a","/b"],"identities":[
  {"project_root":"/a","project_id":"p-abcdefghijklmnop","remote_key":"github.com/o/r","current_branch":"main",
   "head":"0123","upstream":{"upstream_ref":"origin/main","ahead":2,"behind":3,"fetched_at_ms":1765238400000}},
  {"project_root":"/b","project_id":"p-abcdefghijklmnop","remote_key":"github.com/o/r","current_branch":"main",
   "head":"0123"}]}`;

/** C16 fixture: an upstream with a negative count reads as no upstream, and the identity stays. */
const MALFORMED_FIXTURE = `{"type":"projects_changed","projects":["/a"],"identities":[
  {"project_root":"/a","project_id":"p-abcdefghijklmnop","current_branch":"main",
   "upstream":{"upstream_ref":"origin/main","ahead":-1,"behind":0}}]}`;

const FETCHED_AT = 1_765_238_400_000;

interface PushFixture {
  readonly identities: readonly ({ readonly project_root: string } & Record<string, unknown>)[];
}

function pushed(json: string): Map<string, ProjectIdentity | null> {
  return identitiesByRoot((JSON.parse(json) as PushFixture).identities);
}

describe('C16 wire', () => {
  it('given an identity push with upstream, should decode it', () => {
    const identities = pushed(PUSH_FIXTURE);
    expect(identities.get('/a')?.upstream).toEqual({
      upstreamRef: 'origin/main',
      ahead: 2,
      behind: 3,
      fetchedAtMs: FETCHED_AT,
      gone: false,
    });
    // An older daemon, or a checkout with no upstream, omits the field.
    expect(identities.get('/b')?.upstream).toBeUndefined();
    expect(identities.get('/b')?.currentBranch).toBe('main');
  });

  it('given a malformed upstream, should read it as absent and keep the identity', () => {
    const decoded = pushed(MALFORMED_FIXTURE).get('/a');
    expect(decoded?.upstream).toBeUndefined();
    expect(decoded?.projectId).toBe('p-abcdefghijklmnop');
  });
});
