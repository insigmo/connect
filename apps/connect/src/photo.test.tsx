// The picture that somebody shows of themselves.

import { act } from 'preact/test-utils';
import { describe, expect, it } from 'vitest';
import { t } from './i18n';
import { person, place, press, settle, show, standIn } from './stand-in';

describe('a profile picture', () => {
  it('stands in place of the letter, and one can be taken away', async () => {
    const mine = { id: 'cd'.repeat(32), name: 'Ира', downloadLimit: 0, photo: 'photo-me-1', about: '' };
    let settings = { ...mine, notices: 'full' as const, version: '1', publicRelays: true } as const;
    const others = {
      settings: async () => ({ ...settings, privacy: { readReceipts: true, typing: true }, protection: { password: false, panic: false } }),
      setPhoto: async (jpeg: Uint8Array) => {
        settings = { ...settings, photo: jpeg.length > 0 ? 'photo-me-2' : null } as unknown as typeof settings;
      },
    };
    const { backend, sent } = standIn({ people: [{ ...person, photo: 'photo-she-1' }] }, [], others);
    const store = await show(backend);
    expect(place.querySelector('.face img')!.getAttribute('src')).toBe('picture:photo-she-1');

    await act(async () => store.open({ kind: 'settings', section: 'profile' }));
    await settle();
    await press(t.me.removePhoto);
    expect(sent('setPhoto')).toEqual([[new Uint8Array()]]);
    expect(place.textContent).not.toContain(t.me.removePhoto);
  });
});
