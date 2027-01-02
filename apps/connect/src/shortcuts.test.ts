import { beforeEach, describe, expect, it } from 'vitest';
import { chordOf, DEFAULTS, rebind, saveShortcuts, savedShortcuts, spell } from './shortcuts';

const press = (code: string, keys: KeyboardEventInit = {}) => chordOf(new KeyboardEvent('keydown', { code, ...keys }));

describe('own key combinations', () => {
  beforeEach(() => localStorage.clear());

  it('are made with a command key or a function key', () => {
    expect(press('KeyJ', { ctrlKey: true })).toBe('Ctrl+KeyJ');
    expect(press('KeyJ', { metaKey: true, shiftKey: true })).toBe('Ctrl+Shift+KeyJ');
    expect(press('ArrowDown', { altKey: true })).toBe('Alt+ArrowDown');
    expect(press('F3')).toBe('F3');
    expect(press('KeyJ')).toBeNull();
    expect(press('KeyJ', { shiftKey: true })).toBeNull();
    expect(press('ControlLeft', { ctrlKey: true })).toBeNull();
  });

  it('mean one thing each', () => {
    const next = rebind(DEFAULTS, 'search', DEFAULTS.lock);
    expect(next.search).toBe('Ctrl+KeyL');
    expect(next.lock).toBe('');
  });

  it('are remembered, and forgotten when they are the first ones again', () => {
    saveShortcuts(rebind(DEFAULTS, 'next', 'F4'));
    expect(savedShortcuts().next).toBe('F4');
    saveShortcuts(DEFAULTS);
    expect(localStorage.length).toBe(0);
    localStorage.setItem('shortcuts', 'nonsense');
    expect(savedShortcuts()).toEqual(DEFAULTS);
  });

  it('are shown as the keys are labelled', () => {
    expect(spell('Ctrl+KeyK', false)).toBe('Ctrl K');
    expect(spell('Alt+ArrowUp', true)).toBe('⌥ ↑');
  });
});
