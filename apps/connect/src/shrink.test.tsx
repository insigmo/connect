// A photo is made smaller before it leaves, unless this is not wished.

import { act } from 'preact/test-utils';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { t } from './i18n';
import { isShrinkable } from './photo';
import { message, person, place, press, settle, show, standIn } from './stand-in';

vi.mock('./photo', async (original) => ({
  ...(await original<typeof import('./photo')>()),
  lighter: async () => new Uint8Array([1, 2]),
}));

const picture = { token: 'original', name: 'кот.jpeg', size: 4_000_000 };
const others = {
  pictureContent: async () => new Uint8Array([9]),
  pasteFile: async (name: string) => ({ token: 'smaller', name, size: 2 }),
};

const open = async () => {
  const { backend, sent } = standIn({ people: [person] }, [message], others);
  const store = await show(backend);
  await act(async () => store.open({ kind: 'chat', contact: person.id }));
  await settle();
  await act(async () => store.addFiles(person.id, [picture]));
  return sent;
};

describe('a photo that is about to be sent', () => {
  beforeEach(() => localStorage.clear());

  it('is worth making smaller, whatever its size', () => {
    expect(isShrinkable({ name: 'a.JPG', size: 10 })).toBe(true);
    expect(isShrinkable({ name: 'screen.png', size: 10 })).toBe(false);
    expect(isShrinkable({ name: 'anim.gif', size: 10_000_000 })).toBe(false);
  });

  it('goes as a smaller copy', async () => {
    const sent = await open();
    await press(t.chat.send);
    expect(sent('pasteFile')).toEqual([['кот.jpg', new Uint8Array([1, 2])]]);
    expect(sent('send')).toEqual([[person.id, { text: '', files: ['smaller'], replyTo: null }]]);
    expect(sent('forgetFiles')).toEqual([[['original']]]);
  });

  it('goes as it is if this is wished', async () => {
    const sent = await open();
    await act(async () => place.querySelector<HTMLInputElement>('.toggle.shrink input')!.click());
    await press(t.chat.send);
    expect(sent('send')).toEqual([[person.id, { text: '', files: ['original'], replyTo: null }]]);
    expect(sent('pasteFile')).toEqual([]);
  });
});
