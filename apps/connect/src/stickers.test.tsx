// One's own stickers.

import { act } from 'preact/test-utils';
import { describe, expect, it } from 'vitest';
import { t } from './i18n';
import { message, person, place, press, settle, show, standIn } from './stand-in';

const sticker = '0123456789abcdef.webp';

describe('a sticker', () => {
  it('is sent with one press from beside the emoji', async () => {
    const others = {
      stickers: async () => [sticker],
      pickSticker: async (name: string) => ({ token: 'chosen', name: `sticker-${name}`, size: 1 }),
    };
    const { backend, sent } = standIn({ people: [person] }, [message], others);
    const store = await show(backend);
    await act(async () => store.open({ kind: 'chat', contact: person.id }));
    await settle();

    await act(async () => place.querySelector<HTMLButtonElement>('.smile')!.click());
    await settle();
    await press(t.stickers.send(1));
    expect(sent('send')).toEqual([[person.id, { text: '', files: ['chosen'], replyTo: null }]]);
  });

  it('stands without a bubble', async () => {
    const file = { hash: 'h', name: `sticker-${sticker}`, size: 1, state: 'present' as const };
    const { backend } = standIn({ people: [person] }, [{ ...message, text: '', files: [file] }]);
    const store = await show(backend);
    await act(async () => store.open({ kind: 'chat', contact: person.id }));
    await settle();
    expect(place.querySelector('.m.sticker img')).not.toBeNull();
  });
});
