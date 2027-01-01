import { describe, expect, it } from 'vitest';
import { spoken } from './i18n';
import { en } from './i18n/en';
import { ru } from './i18n/ru';

/** Every text of a language, with the ones that are made from a value. */
function texts(value: unknown): string[] {
  if (typeof value === 'string') return [value];
  if (typeof value === 'function') return texts((value as (...args: unknown[]) => unknown)('x', 'x', false));
  if (value === null || typeof value !== 'object') return [];
  return Object.values(value).flatMap(texts);
}

describe('the languages', () => {
  it('follows a Russian system and speaks English to the others', () => {
    expect(spoken('ru-RU')).toBe('ru');
    expect(spoken('en-GB')).toBe('en');
    expect(spoken('de')).toBe('en');
  });

  it('leaves nothing in Russian in the English texts', () => {
    // The name of a language is written in that language.
    const left = texts({ ...en, me: { ...en.me, languages: {} } }).filter((text) => /\p{Script=Cyrillic}/u.test(text));
    expect(left).toEqual([]);
  });

  it('has as many lines in every list and table', () => {
    expect(Object.keys(en.errors).sort()).toEqual(Object.keys(ru.errors).sort());
    expect(en.keys.map((group) => group.keys.length)).toEqual(ru.keys.map((group) => group.keys.length));
    expect(en.move.steps).toHaveLength(ru.move.steps.length);
    expect(en.file.units).toHaveLength(ru.file.units.length);
  });
});
