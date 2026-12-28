import { describe, expect, it } from 'vitest';
import fixture from '../../../../../docs/reference/fixtures/computer-use.json';
import { levelChoices, NEVER_ASK, unheldNotice } from './computerUse.ts';

/** The Apple apps say the same (ComputerUseTests). */
describe('What the page for the apps says', () => {
  const on = (text: string) => text.replaceAll('<computer>', 'this PC');

  it('should say what each level means, and what On means without one', () => {
    const levels = fixture.levels.map((level) => ({ ...level, sentence: on(level.sentence) }));
    expect(levelChoices('this PC', true)).toEqual(levels);
    expect(levelChoices('this PC', false)).toEqual([levels[0], fixture.as_it_is]);
  });

  it('should say why no level counts', () => {
    expect(unheldNotice({ name: 'hand', held: false })).toEqual(fixture.not_held);
    expect(unheldNotice({ name: 'hand' })).toEqual(fixture.not_asked);
  });

  it('should say what Never ask me does', () => {
    const { details, ...words } = NEVER_ASK;
    expect({ ...words, details: details('this PC') }).toEqual({
      ...fixture.never_ask,
      details: on(fixture.never_ask.details),
    });
  });
});
