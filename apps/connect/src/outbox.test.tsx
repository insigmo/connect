// What waits for its recipient.

import { act } from 'preact/test-utils';
import { describe, expect, it } from 'vitest';
import type { Found, Message } from './backend/types';
import { t } from './i18n';
import { person, place, press, settle, show, standIn } from './stand-in';

const waiting: Found = {
  contact: person.id,
  message: {
    id: 'ab'.repeat(16),
    mine: true,
    position: 7,
    text: 'Ещё в пути',
    sentAt: 0,
    storedAt: 0,
    edited: false,
    deleted: false,
    delivery: 'waiting',
    replyTo: null,
    reactions: [],
    files: [],
    call: null,
  } as Message,
};

describe('the outbox', () => {
  it('lists what waits and can call it back', async () => {
    const others = { waiting: async () => [waiting], remove: async () => {} };
    const { backend, sent } = standIn({ people: [person] }, [], others);
    const store = await show(backend);
    await act(async () => store.open({ kind: 'outbox' }));
    await settle();
    expect(place.textContent).toContain('Ещё в пути');

    await press(t.outbox.cancel);
    const named = [...document.querySelectorAll('button')].filter((entry) => entry.textContent?.trim() === t.outbox.cancel);
    await act(async () => named.at(-1)!.click());
    await settle();

    expect(sent('remove')).toEqual([[person.id, waiting.message.id]]);
  });
});
