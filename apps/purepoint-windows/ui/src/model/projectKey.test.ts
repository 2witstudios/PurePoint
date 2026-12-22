import { describe, expect, it } from 'vitest';
import {
  lastPathComponent,
  parseProjectKey,
  projectKey,
  projectKeyId,
  projectName,
} from './projectKey.ts';
import { isRemoteProjectKey } from '../state/workspaceRegistry.ts';

// No Swift suite covers ProjectKey directly; these pin the string form the sidebar keys by.
describe('ProjectKey', () => {
  const member = 'M-ABCDEFGHIJKLMNOP';

  it('givenALocalRootShouldUseTheBareRootAsItsId', () => {
    expect(projectKeyId(projectKey('/tmp/p'))).toBe('/tmp/p');
    expect(parseProjectKey('/tmp/p')).toEqual({ machineId: null, root: '/tmp/p' });
  });

  it('givenARemoteKeyShouldRoundTripWithALowercaseMachineId', () => {
    const id = projectKeyId(projectKey('/srv/app', member));
    expect(id).toBe(`machine:${member.toLowerCase()}:/srv/app`);
    expect(parseProjectKey(id)).toEqual({ machineId: member.toLowerCase(), root: '/srv/app' });
  });

  it('givenAMalformedRemoteKeyShouldReadItAsALocalRoot', () => {
    expect(parseProjectKey('machine:not-a-member:/x')).toEqual({
      machineId: null,
      root: 'machine:not-a-member:/x',
    });
  });

  it('givenARootShouldNameTheProjectByItsLastComponent', () => {
    expect(projectName(projectKey('/tmp/confirm/'))).toBe('confirm');
    expect(lastPathComponent('C:\\Users\\me\\repo')).toBe('repo');
    expect(lastPathComponent('/')).toBe('/');
  });

  it('givenAMemberIdShouldReadItAsTheMachine', () => {
    const key = projectKey('/srv/app', 'm-abcdefghijklmnop');
    expect(projectKeyId(key)).toBe('machine:m-abcdefghijklmnop:/srv/app');
    expect(parseProjectKey('machine:m-abcdefghijklmnop:/srv/app')).toEqual(key);
    expect(isRemoteProjectKey('machine:m-abcdefghijklmnop:/srv/app')).toBe(true);
    expect(isRemoteProjectKey('machine:d-phone:/srv/app')).toBe(false);
  });
});
