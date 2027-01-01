// Everything that a conversation holds besides words.

import { act } from 'preact/test-utils';
import { describe, expect, it } from 'vitest';
import type { Message } from './backend/types';
import { t } from './i18n';
import { itemsOf } from './screens/media';
import { message, person, place, press, settle, show, standIn } from './stand-in';

const file = (name: string, state: 'present' | 'wanted') => ({ hash: name, name, size: 10, state });
const holding: Message = {
  ...message,
  text: 'смотри **https://example.org/a** и https://example.org/b.',
  files: [file('кот.png', 'present'), file('пёс.jpg', 'wanted'), file('план.pdf', 'present')],
};

describe('what a conversation holds', () => {
  it('is sorted into photos, files and links', () => {
    const names = (tab: 'photos' | 'files' | 'links') => itemsOf([holding], tab).map((item) => item.file?.name ?? item.link);
    expect(names('photos')).toEqual(['кот.png']);
    // A picture that is not here yet cannot be shown, but it is a file.
    expect(names('files')).toEqual(['пёс.jpg', 'план.pdf']);
    expect(names('links')).toEqual(['https://example.org/a', 'https://example.org/b']);
    expect(itemsOf([{ ...holding, deleted: true }], 'files')).toEqual([]);
  });

  it('is shown on a page of its own, reached from the person', async () => {
    const others = { safetyNumber: async () => null };
    const { backend } = standIn({ people: [person] }, [holding], others);
    const store = await show(backend);
    await act(async () => store.open({ kind: 'person', contact: person.id }));
    await settle();

    await press(t.media.title);
    expect(place.querySelectorAll('.photos img')).toHaveLength(1);
    await press(t.media.files);
    expect(place.textContent).toContain('план.pdf');
  });
});
