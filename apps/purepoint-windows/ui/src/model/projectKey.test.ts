import { describe, expect, it } from 'vitest';
import {
  lastPathComponent,
  machineEndpoint,
  parseProjectKey,
  projectKey,
  projectKeyId,
  projectName,
} from './projectKey.ts';
import { isRemoteProjectKey } from '../state/workspaceRegistry.ts';

// No Swift suite covers ProjectKey directly; these pin the string form the sidebar keys by.
describe('ProjectKey', () => {
  const uuid = 'AB4B5A3C-1D2E-4F60-8A9B-0C1D2E3F4A5B';

  it('givenALocalRootShouldUseTheBareRootAsItsId', () => {
    expect(projectKeyId(projectKey('/tmp/p'))).toBe('/tmp/p');
    expect(parseProjectKey('/tmp/p')).toEqual({ machineId: null, root: '/tmp/p' });
  });

  it('givenARemoteKeyShouldRoundTripWithALowercaseMachineId', () => {
    const id = projectKeyId(projectKey('/srv/app', uuid));
    expect(id).toBe(`machine:${uuid.toLowerCase()}:/srv/app`);
    expect(parseProjectKey(id)).toEqual({ machineId: uuid.toLowerCase(), root: '/srv/app' });
  });

  it('givenAMalformedRemoteKeyShouldReadItAsALocalRoot', () => {
    expect(parseProjectKey('machine:not-a-uuid:/x')).toEqual({
      machineId: null,
      root: 'machine:not-a-uuid:/x',
    });
  });

  it('givenARootShouldNameTheProjectByItsLastComponent', () => {
    expect(projectName(projectKey('/tmp/confirm/'))).toBe('confirm');
    expect(lastPathComponent('C:\\Users\\me\\repo')).toBe('repo');
    expect(lastPathComponent('/')).toBe('/');
  });

  it('givenAMeshComputerKeyShouldReadItsMemberIdAsTheMachine', () => {
    const key = projectKey('/srv/app', 'm-abcdefghijklmnop');
    expect(projectKeyId(key)).toBe('machine:m-abcdefghijklmnop:/srv/app');
    expect(parseProjectKey('machine:m-abcdefghijklmnop:/srv/app')).toEqual(key);
    expect(isRemoteProjectKey('machine:m-abcdefghijklmnop:/srv/app')).toBe(true);
    expect(isRemoteProjectKey('machine:d-phone:/srv/app')).toBe(false);
  });

  it('givenAMeshComputerShouldUseThisDaemonsVirtualSocket', () => {
    expect(machineEndpoint('m-abcdefghijklmnop', '/home/me/.pu').socketPath).toBe(
      '/home/me/.pu/mesh/machines/m-abcdefghijklmnop/daemon.sock',
    );
  });

  it('givenAMachineShouldPutItsSocketUnderItsLowercaseDirectory', () => {
    expect(machineEndpoint(uuid, '/home/me/.pu').socketPath).toBe(
      `/home/me/.pu/machines/${uuid.toLowerCase()}/daemon.sock`,
    );
  });
});
