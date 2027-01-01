// Search among the messages of some days.

import { act } from 'preact/test-utils';
import { describe, expect, it } from 'vitest';
import { midnight } from './screens/search';
import { person, settle, show, standIn, write } from './stand-in';

describe('search of a period', () => {
  it('takes the last day with it', () => {
    expect(midnight('2027-01-01')).toBe(new Date(2027, 0, 1).getTime() / 1000);
    expect(midnight('2026-12-31', 1)).toBe(midnight('2027-01-01'));
    expect(midnight('')).toBeNull();
  });

  it('asks for the chosen days without a word', async () => {
    const { backend, sent } = standIn({ people: [person] }, [], { search: async () => [] });
    const store = await show(backend);
    await act(async () => store.open({ kind: 'search', contact: null }));
    await write('.period input[type="date"]', '2027-01-01');
    await act(async () => void (await new Promise((resolve) => setTimeout(resolve, 250))));
    await settle();

    expect(sent('search')).toEqual([['', null, null, { since: midnight('2027-01-01'), until: null }]]);
  });
});
