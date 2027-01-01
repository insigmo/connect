// A conversation saved as a file.

import { act } from 'preact/test-utils';
import { describe, expect, it } from 'vitest';
import { t } from './i18n';
import { person, press, settle, show, standIn, write } from './stand-in';

describe('saving a conversation', () => {
  it('asks for a password, which may stay empty', async () => {
    const others = { exportChat: async () => true, safetyNumber: async () => null };
    const { backend, sent } = standIn({ people: [person] }, [], others);
    const store = await show(backend);
    await act(async () => store.open({ kind: 'person', contact: person.id }));
    await settle();

    await press(t.exports.chat);
    await press(t.exports.save);
    await press(t.exports.chat);
    await write('dialog input[type="password"]', 'correct horse');
    await press(t.exports.save);

    expect(sent('exportChat')).toEqual([
      [person.id, person.name, null],
      [person.id, person.name, 'correct horse'],
    ]);
    expect(store.state.toast?.text).toBe(t.exports.saved);
  });
});
