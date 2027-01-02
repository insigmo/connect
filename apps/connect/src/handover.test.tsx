// A file handed over by a code.

import { act } from 'preact/test-utils';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Group } from './backend/types';
import { t } from './i18n';
import { place, press, settle, show, standIn, write } from './stand-in';

const picked = { token: 'one', name: 'смета.pdf', size: 2048 };
const code = { link: 'connect://file/abc', expiresAt: null };

const text = () => place.textContent ?? '';

const saved: Group = {
  id: 'ee'.repeat(32),
  name: null,
  standing: 'joined',
  role: 'creator',
  invitedBy: [],
  members: [],
  unread: 0,
  last: null,
  addedAt: 1,
  saved: true,
  pinned: null,
  rules: { slowSeconds: 0, maxFileBytes: 0, words: [], welcome: '', banned: [], channels: [] },
};

describe('a file by code', () => {
  afterEach(() => vi.useRealTimers());

  it('is offered until the screen is left', async () => {
    const { backend, sent } = standIn({}, [], {
      pickFiles: async () => [picked, { token: 'two', name: 'other', size: 1 }],
      forgetFiles: async () => {},
      offerFile: async () => code,
      offerState: async () => 'delivered',
      withdrawFile: async () => {},
    });
    const store = await show(backend);
    await act(async () => store.open({ kind: 'give' }));
    await settle();
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] });
    await press(t.give.choose);

    expect(sent('offerFile')).toEqual([['one']]);
    expect(sent('forgetFiles')).toEqual([[['two']]]);
    expect(text()).toContain(code.link);
    expect(text()).toContain(t.give.waiting);

    await act(async () => void (await vi.advanceTimersByTimeAsync(1000)));
    expect(text()).toContain(t.give.delivered);
    // A used code is not shown any more.
    expect(text()).not.toContain(code.link);

    expect(sent('withdrawFile')).toEqual([]);
    await act(async () => store.back());
    expect(sent('withdrawFile')).toEqual([[code.link, 'one']]);
  });

  it('is taken only after the user has seen what it is', async () => {
    const { backend, sent } = standIn({ groups: [saved] }, [], {
      askForFile: async () => ({ name: 'смета.pdf', size: 2048 }),
      takeFile: async () => saved.id,
      leaveFile: async () => {},
    });
    const store = await show(backend);
    await act(async () => store.open({ kind: 'add', link: '' }));
    await settle();
    await write('textarea', ` ${code.link}\n`);
    await press(t.add.next);

    expect(sent('askForFile')).toEqual([[code.link]]);
    expect(sent('readInvite')).toEqual([]);
    expect(text()).toContain('смета.pdf');
    expect(text()).toContain(t.add.fileText);
    expect(sent('takeFile')).toEqual([]);

    await press(t.add.take);
    expect(sent('takeFile')).toEqual([[]]);
    expect(store.state.pages.at(-1)).toEqual({ kind: 'group', group: saved.id });
  });
});
