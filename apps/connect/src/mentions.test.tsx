// Calling a member of a group by name.

import { act } from 'preact/test-utils';
import { describe, expect, it } from 'vitest';
import type { Group, Member } from './backend/types';
import { person, settle, show, standIn, write } from './stand-in';

const member = (id: string, name: string, mine = false): Member => ({
  id,
  name,
  mine,
  role: 'member',
  joined: true,
  waiting: false,
  blocked: false,
  contact: false,
  split: false,
});

const group: Group = {
  id: 'ef'.repeat(32),
  name: 'Дача',
  standing: 'joined',
  role: 'member',
  invitedBy: [],
  members: [member('1', 'Ира', true), member('2', 'Олег'), member('3', 'Ольга')],
  unread: 0,
  last: null,
  addedAt: 1,
  saved: false,
  pinned: null,
  rules: { slowSeconds: 0, maxFileBytes: 0, words: [], welcome: '', banned: [], channels: [] },
};

describe('a mention', () => {
  it('is offered while the name is typed and completed by a press', async () => {
    const { backend } = standIn({ people: [person], groups: [group] });
    const store = await show(backend);
    await act(async () => store.open({ kind: 'group', group: group.id }));
    await settle();
    const names = () => [...document.querySelectorAll('.mentions button')].map((entry) => entry.textContent);

    await write('.compose textarea', 'привет @ол');
    expect(names()).toEqual(['@Олег', '@Ольга']);

    await act(async () => document.querySelector<HTMLButtonElement>('.mentions button')!.click());
    expect(document.querySelector<HTMLTextAreaElement>('.compose textarea')!.value).toBe('привет @Олег ');
    expect(names()).toEqual([]);
  });
});
