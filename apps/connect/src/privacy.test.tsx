// What contacts are told about the user, and how the user makes sure who they are.

import { act } from 'preact/test-utils';
import { describe, expect, it } from 'vitest';
import { t } from './i18n';
import { person, place, press, settle, show, standIn } from './stand-in';

const NUMBER = '30417 22985 61304 88210 04795 51267 93021 47768 10593 66402 29871 75130';

const openPerson = async (safetyNumber: () => Promise<string | null>) => {
  const stand = standIn({ people: [person] }, [], { safetyNumber });
  const store = await show(stand.backend);
  await act(async () => store.open({ kind: 'person', contact: person.id }));
  await settle();
  return { ...stand, store };
};

describe('the safety number', () => {
  it('is marked as compared and remembered', async () => {
    const { store, sent } = await openPerson(async () => NUMBER);
    expect(place.querySelectorAll('.safety li')).toHaveLength(12);
    expect(place.textContent).not.toContain(t.safety.verified);

    await press(t.safety.mark);

    expect(place.textContent).toContain(t.safety.verified);
    await act(async () => store.saveShelf());
    expect(sent('saveShelf').at(-1)).toMatchObject([{ verified: [person.id] }]);
  });

  it('is not offered before the contact has proven the second key', async () => {
    await openPerson(async () => null);
    expect(place.querySelector('.safety')).toBeNull();
    expect(place.textContent).toContain(t.safety.unknown);
  });
});

describe('the privacy settings', () => {
  it('stops telling what was read', async () => {
    const { backend, sent } = standIn({});
    await show(backend);
    await press(t.tabs.me);
    await press(new RegExp(`^${t.me.sections.privacy}`));

    const [readReceipts] = place.querySelectorAll<HTMLInputElement>('.toggle input');
    await act(async () => readReceipts!.click());
    await settle();

    expect(sent('setPrivacy')).toEqual([[{ readReceipts: false, typing: true }]]);
    expect(readReceipts!.checked).toBe(false);
  });
});

describe('emptying a conversation', () => {
  it('asks first, and then keeps the person', async () => {
    const others = { clearChat: async () => {}, safetyNumber: async () => null };
    const { backend, sent } = standIn({ people: [person] }, [], others);
    const store = await show(backend);
    await act(async () => store.push({ kind: 'person', contact: person.id }));

    await press(t.person.clear);
    expect(sent('clearChat')).toEqual([]);
    expect(place.textContent).toContain(t.person.clearText);
    // The button of the page and that of the question have one name.
    const named = [...document.querySelectorAll('button')].filter((entry) => entry.textContent?.trim() === t.person.clear);
    await act(async () => named.at(-1)!.click());
    await settle();

    expect(sent('clearChat')).toEqual([[person.id]]);
    expect(store.state.toast?.text).toBe(t.person.cleared);
  });
});
