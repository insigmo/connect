// Sound, video and text without leaving the app.

import { act } from 'preact/test-utils';
import { describe, expect, it } from 'vitest';
import { t } from './i18n';
import { message, person, press, settle, show, standIn } from './stand-in';

const file = (name: string) => ({ hash: name, name, size: 10, state: 'present' as const });

describe('a file in a conversation', () => {
  it('is played or read where it stands', async () => {
    const received = { ...message, text: '', files: [file('песня.mp3'), file('заметки.txt'), file('план.pdf')] };
    const others = { readText: async () => '<b>не разметка</b>' };
    const { backend, sent } = standIn({ people: [person] }, [received], others);
    const store = await show(backend);
    await act(async () => store.open({ kind: 'chat', contact: person.id }));
    await settle();
    expect(document.querySelector('audio')).toBeNull();

    await press(t.file.play);
    expect(document.querySelector('audio')!.getAttribute('src')).toBe('picture:песня.mp3');
    await press(t.file.read);
    expect(document.querySelector('.plain-text')!.textContent).toBe('<b>не разметка</b>');
    expect(sent('readText')).toEqual([['заметки.txt']]);
  });
});
