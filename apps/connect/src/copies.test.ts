import { beforeEach, describe, expect, it } from 'vitest';
import type { Backend } from './backend/types';
import { Store } from './store';

describe('what was copied', () => {
  beforeEach(() => localStorage.clear());

  it('is not kept unless the user wants that', () => {
    const store = new Store({} as Backend);
    store.remember('тайное');
    expect(store.state.copied).toEqual([]);
  });

  it('is kept without repeats, the latest first, and forgotten when switched off', () => {
    const store = new Store({} as Backend);
    store.setKeepCopies(true);
    for (const text of ['один', 'два', '   ', 'один']) store.remember(text);
    expect(store.state.copied).toEqual(['один', 'два']);
    for (let number = 0; number < 30; number += 1) store.remember(`ещё ${number}`);
    expect(store.state.copied).toHaveLength(20);
    store.setKeepCopies(false);
    expect(store.state.copied).toEqual([]);
  });
});
