// A message that is to leave later.

import { act } from 'preact/test-utils';
import { describe, expect, it } from 'vitest';
import { t } from './i18n';
import { localTime } from './screens/later';
import { person, press, settle, show, standIn, write } from './stand-in';

describe('sending later', () => {
  it('shows the time of this device in the field', () => {
    const noon = new Date(2027, 0, 1, 12, 30).getTime() / 1000;
    expect(localTime(noon)).toBe('2027-01-01T12:30');
  });

  it('is asked for by holding the button, and clears the field', async () => {
    const { backend, sent } = standIn({ people: [person] }, [], { schedule: async () => {} });
    const store = await show(backend);
    await act(async () => store.open({ kind: 'chat', contact: person.id }));
    await settle();
    await write('.compose textarea', 'с днём рождения');

    const send = document.querySelector('.compose button[type="submit"]')!;
    await act(async () => void send.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })));
    await write('dialog input[type="datetime-local"]', '2099-01-01T00:00');
    await press(t.later.plan);

    const at = new Date(2099, 0, 1).getTime() / 1000;
    expect(sent('schedule')).toEqual([[person.id, 'с днём рождения', at, 'never']]);
    expect(sent('send')).toEqual([]);
    expect(document.querySelector<HTMLTextAreaElement>('.compose textarea')!.value).toBe('');
  });
});
