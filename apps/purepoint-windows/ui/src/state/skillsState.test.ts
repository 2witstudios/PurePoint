// Port of apps/purepoint-macos/purepoint-macosTests/SkillsStateTests.swift (WIN-8.7), plus the
// load and actions against an in-memory daemon.
import { describe, expect, it } from 'vitest';
import type { Request, Response, SkillConflict, SkillInfo } from '../protocol';
import type { DaemonRequester } from '../services/daemonConnection';
import {
  duplicateSkillName,
  showsFirstRunOf,
  skillGroups,
  skillImportNotice,
  skillReach,
  SkillsState,
} from './skillsState';

function skill(
  name: string,
  scope: SkillInfo['scope'],
  projectRoot?: string,
  description = '',
): SkillInfo {
  const base = projectRoot ?? 'C:\\Users\\me';
  const dir = `${base}\\.agents\\skills\\${name}`;
  return {
    name,
    description,
    scope,
    dir,
    path: `${dir}\\SKILL.md`,
    read_only: scope === 'builtin',
    ...(projectRoot === undefined ? {} : { project_root: projectRoot }),
  };
}

const PU = skill('pu', 'builtin', undefined, 'Spawn agents');
const DESIGN = skill('design', 'builtin');
const REVIEW = skill('review', 'user');
const AIDD = skill('aidd', 'user');
const TASK = skill('task', 'project', 'C:\\repos\\zeta');
const HANDOFF = skill('handoff', 'project', 'C:\\repos\\alpha');

const CONFLICT: SkillConflict = {
  id: 'orchestrate',
  name: 'orchestrate',
  current: { source: 'current', path: 'C:\\x', description: 'Mine', modified_ms: 2 },
  parked: [],
  builtin: true,
};

describe('SkillsStateTests (Swift)', () => {
  it('groups PurePoint, then yours, then projects by name', () => {
    const groups = skillGroups([PU, DESIGN, REVIEW, AIDD, TASK, HANDOFF]);
    expect(groups.map((g) => g.title)).toEqual(['PurePoint', 'Yours', 'alpha', 'zeta']);
    // PurePoint's keep the order the app ships them in; the rest are by name.
    expect(groups[0]?.skills.map((s) => s.name)).toEqual(['pu', 'design']);
    expect(groups[1]?.skills.map((s) => s.name)).toEqual(['aidd', 'review']);
    expect(groups[2]?.projectRoot).toBe('C:\\repos\\alpha');
  });

  it('lists Yours even when empty', () => {
    expect(skillGroups([]).map((g) => g.title)).toEqual(['Yours']);
  });

  it('names a duplicate with a free name', () => {
    expect(duplicateSkillName('pu', new Set(['pu']))).toBe('pu-copy');
    expect(duplicateSkillName('pu', new Set(['pu', 'pu-copy', 'pu-copy-2']))).toBe('pu-copy-3');
  });

  it('describes an import', () => {
    expect(skillImportNotice([], [])).toBe('No new skills to bring in.');
    expect(skillImportNotice(['a', 'b'], ['c'])).toBe(
      'Brought in 2 skills: a, b. Skipped c: the name is taken or not a skill name.',
    );
    expect(skillImportNotice(['a'], [], ['d'])).toBe('Brought in 1 skill: a. Could not copy d.');
  });

  it('says who gets a skill', () => {
    expect(skillReach(PU)).toBe(
      'Every agent · Claude, Codex and OpenCode all get it · Built in, read-only',
    );
    expect(skillReach(TASK)).toBe('Agents in zeta · Claude, Codex and OpenCode all get it');
  });
});

/** A daemon holding the person's skills and one project's. */
function fakeDaemon(): { client: DaemonRequester; sent: Request[] } {
  let user: SkillInfo[] = [REVIEW];
  const sent: Request[] = [];
  const client: DaemonRequester = {
    send(request: Request): Promise<Response> {
      sent.push(request);
      switch (request.type) {
        case 'skills_list':
          if (request.project_root === 'C:\\repos\\gone') {
            return Promise.resolve({ type: 'error', code: 'PROJECT_NOT_FOUND', message: 'no' });
          }
          return Promise.resolve({
            type: 'skill_list',
            skills: [PU, ...user, ...(request.project_root === 'C:\\repos\\zeta' ? [TASK] : [])],
            conflicts: [CONFLICT],
          });
        case 'skill_create': {
          if (user.some((s) => s.name === request.name)) {
            return Promise.resolve({
              type: 'error',
              code: 'ALREADY_EXISTS',
              message: `a skill named "${request.name}" already exists`,
            });
          }
          const created = skill(request.name, 'user');
          user = [...user, created];
          return Promise.resolve({
            type: 'skill_detail',
            skill: created,
            content: '',
            files: ['SKILL.md'],
          });
        }
        case 'skill_delete':
          user = user.filter((s) => s.name !== request.name);
          return Promise.resolve({ type: 'ok' });
        case 'skill_import':
          return Promise.resolve({
            type: 'skill_import_result',
            imported: ['deploy'],
            skipped: ['review'],
            failed: ['broken'],
          });
        default:
          return Promise.resolve({ type: 'ok' });
      }
    },
  };
  return { client, sent };
}

describe('SkillsState', () => {
  it("loads PurePoint's and the person's once, each project's own, and every conflict once", async () => {
    const { client } = fakeDaemon();
    const state = new SkillsState(client);
    await state.load(['C:\\repos\\zeta', 'C:\\repos\\gone']);
    expect(state.skills.map((s) => s.name)).toEqual(['pu', 'review', 'task']);
    expect(state.conflicts).toHaveLength(1);
    // The person's first skill is selected, not a built-in.
    expect(state.selectedSkill?.name).toBe('review');
    expect(state.store.getState().hasLoaded).toBe(true);
    expect(state.error).toBeNull();
  });

  it('selects a created skill, and shows the refusal of a taken name', async () => {
    const { client } = fakeDaemon();
    const state = new SkillsState(client);
    await state.load([]);
    expect(await state.create('deploy', 'Ship it', null, [])).toBe(true);
    expect(state.selectedSkill?.name).toBe('deploy');
    expect(await state.create('deploy', '', null, [])).toBe(false);
    expect(state.error).toBe('a skill named "deploy" already exists');
  });

  it('sends a project skill with its root, and reports an import', async () => {
    const { client, sent } = fakeDaemon();
    const state = new SkillsState(client);
    await state.create('task', '', 'C:\\repos\\zeta', []);
    expect(sent.find((r) => r.type === 'skill_create')).toEqual({
      type: 'skill_create',
      name: 'task',
      description: '',
      project_root: 'C:\\repos\\zeta',
    });
    await state.importSkills('C:\\Users\\me\\.claude\\skills', null, []);
    expect(sent.find((r) => r.type === 'skill_import')).toEqual({
      type: 'skill_import',
      path: 'C:\\Users\\me\\.claude\\skills',
    });
    expect(state.notice).toBe(
      'Brought in 1 skill: deploy. Skipped review: the name is taken or not a skill name. Could not copy broken.',
    );
  });

  it("shows the first-run card only after a load that found none of the person's", async () => {
    const empty: DaemonRequester = {
      send: () => Promise.resolve({ type: 'skill_list', skills: [PU], conflicts: [] }),
    };
    const state = new SkillsState(empty);
    // Before the first load: unknown, so no card.
    expect(showsFirstRunOf(state.store.getState())).toBe(false);
    await state.load([]);
    expect(showsFirstRunOf(state.store.getState())).toBe(true);

    // A load that fails: the person's skills may just be unreachable.
    const down = new SkillsState({ send: () => Promise.reject(new Error('daemon down')) });
    await down.load([]);
    expect(down.store.getState().hasLoaded).toBe(true);
    expect(down.store.getState().loadFailed).toBe(true);
    expect(down.error).toBe('Could not load skills: daemon down');
    expect(showsFirstRunOf(down.store.getState())).toBe(false);

    // The person has skills of their own: no card.
    const { client } = fakeDaemon();
    const full = new SkillsState(client);
    await full.load([]);
    expect(showsFirstRunOf(full.store.getState())).toBe(false);
  });

  it("sends the copy to keep when a conflict is settled, PurePoint's included", async () => {
    const { client, sent } = fakeDaemon();
    const state = new SkillsState(client);
    await state.resolve(CONFLICT, 'purepoint', []);
    expect(sent.find((r) => r.type === 'skill_resolve_conflict')).toEqual({
      type: 'skill_resolve_conflict',
      id: 'orchestrate',
      keep: 'purepoint',
    });
  });

  it('drops a deleted skill and its editor session', async () => {
    const { client } = fakeDaemon();
    const state = new SkillsState(client);
    await state.load([]);
    const session = state.session(REVIEW);
    expect(state.session(REVIEW)).toBe(session);
    await state.delete(REVIEW, []);
    expect(state.skills.map((s) => s.name)).toEqual(['pu']);
    expect(state.selectedSkill?.name).toBe('pu');
    expect(state.session(REVIEW)).not.toBe(session);
  });
});
