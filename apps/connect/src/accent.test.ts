import { describe, expect, it } from 'vitest';
import { ACCENTS, applyAccent, isColour, onColour } from './accent';
import { en } from './i18n/en';

describe('a colour of one\'s own', () => {
  it('has a text on it that can be read', () => {
    expect(onColour('#ffd21f')).toBe('#000000');
    expect(onColour('#1f6feb')).toBe('#FFFFFF');
    expect(onColour('#000000')).toBe('#FFFFFF');
  });

  it('is put on the page and taken off again', () => {
    const root = document.createElement('div');
    applyAccent(root, '#1F6FEB');
    expect(root.style.getPropertyValue('--accent')).toBe('#1F6FEB');
    expect(root.style.getPropertyValue('--on-accent')).toBe('#FFFFFF');
    applyAccent(root, null);
    expect(root.getAttribute('style') ?? '').toBe('');
  });

  it('is taken from what was saved only if it is one', () => {
    expect(isColour('#A0b1C2')).toBe(true);
    for (const bad of [null, '', 'red', '#fff', '#12345g', '#1234567']) expect(isColour(bad)).toBe(false);
  });

  it('has a name for every one that is offered', () => {
    expect(en.me.accents).toHaveLength(ACCENTS.length);
  });
});
