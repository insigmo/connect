import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { Backend } from './backend/types';
import { Store } from './store';

const TALK = 'a'.repeat(64);

describe('a window of one conversation', () => {
  beforeEach(() => localStorage.clear());

  it('never writes the arrangement of the chats', () => {
    const saveShelf = vi.fn(async () => {});
    const store = new Store({ saveShelf } as Partial<Backend> as Backend, TALK);
    store.toggleMuted(TALK);
    store.saveShelf();
    expect(saveShelf).not.toHaveBeenCalled();
  });

  it('does not close its conversation', () => {
    const back = vi.spyOn(history, 'back').mockImplementation(() => {});
    const store = new Store({} as Backend, TALK);
    store.set({ pages: [{ kind: 'chat', contact: TALK }] });
    store.back();
    expect(store.closeLast()).toBe(false);
    expect(back).not.toHaveBeenCalled();
    back.mockRestore();
  });

  it('takes only the files that were dropped on it', () => {
    const forgetFiles = vi.fn(async () => {});
    const backend = { forgetFiles } as Partial<Backend> as Backend;
    const files = [{ token: '1', name: 'a', size: 1 }];
    new Store(backend, TALK).handle({ type: 'filesDropped', files, window: null });
    new Store(backend).handle({ type: 'filesDropped', files, window: TALK });
    expect(forgetFiles).not.toHaveBeenCalled();
  });
});
