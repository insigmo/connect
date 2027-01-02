// A poll is a message with numbered options, and a vote is a reaction.

import { describe, expect, it } from 'vitest';
import type { Group, Message } from './backend/types';
import { t } from './i18n';
import { composePoll, readPoll, summary } from './poll';
import { button, message, person, press, show, standIn, write } from './stand-in';

const GROUP: Group = {
  id: '12'.repeat(32),
  name: 'Поход',
  standing: 'joined',
  role: 'member',
  invitedBy: [],
  members: [],
  unread: 0,
  last: null,
  addedAt: 5,
  saved: false,
  pinned: null,
  rules: { slowSeconds: 0, maxFileBytes: 0, words: [], welcome: '', banned: [], channels: [] },
};
const TEXT = '📊 Куда?\n1️⃣ Лес\n2️⃣ Озеро';

describe('the text of a poll', () => {
  it('is written and read back', () => {
    expect(composePoll(' Куда? ', ['Лес', '  ', 'Озеро\u202e'])).toBe(TEXT);
    expect(readPoll(TEXT)).toEqual({ question: 'Куда?', options: ['Лес', 'Озеро'] });
    expect(summary(TEXT)).toBe('📊 Куда?');
  });

  it('needs a question and two options', () => {
    expect(composePoll('', ['Лес', 'Озеро'])).toBeNull();
    expect(composePoll('Куда?', ['Лес', ''])).toBeNull();
  });

  it('is not seen in other messages', () => {
    for (const other of ['Привет', '📊 отчёт готов', '📊 a\n1️⃣ b', '📊 a\n2️⃣ b\n1️⃣ c', '📊 a\n1️⃣ b\n2️⃣ c\nеще']) {
      expect(readPoll(other), other).toBeNull();
      expect(summary(other)).toBe(other);
    }
  });
});

const open = async (messages: Message[]) => {
  const stand = standIn({ groups: [GROUP] }, [], { groupMessages: async () => messages });
  await show(stand.backend);
  await press('Поход');
  return stand;
};

describe('a poll in a group', () => {
  it('counts the votes and gives one with a reaction', async () => {
    const reactions = [
      { mine: false, reaction: '2️⃣', author: { id: person.id, name: 'Марина' } },
      { mine: true, reaction: '1️⃣' },
    ];
    const { sent } = await open([{ ...message, author: { id: person.id, name: 'Марина' }, text: TEXT, reactions }]);
    const options = [...document.querySelectorAll<HTMLButtonElement>('.poll button')];
    expect(options.map((option) => option.textContent)).toEqual(['Лес1', 'Озеро1']);
    expect(options.map((option) => option.getAttribute('aria-pressed'))).toEqual(['true', 'false']);
    expect(document.querySelector('.poll .meta')!.textContent).toBe(t.poll.votes(2));
    // The votes are not shown a second time as reactions.
    expect(document.querySelector('.reactions')).toBeNull();
    options[1]!.click();
    options[0]!.click();
    const reference = { mine: false, id: message.id };
    // The second press on the own choice takes the vote back.
    expect(sent('reactInGroup')).toEqual([
      [GROUP.id, reference.id, '2️⃣'],
      [GROUP.id, reference.id, null],
    ]);
  });

  it('is made in a dialog', async () => {
    const { sent } = await open([]);
    await press(t.poll.create);
    const [question, first, second] = document.querySelectorAll('.new-poll input');
    await write('.new-poll label input', 'Куда?');
    expect(question).toBeDefined();
    for (const [field, value] of [
      [first, 'Лес'],
      [second, 'Озеро'],
    ] as const) {
      await write(`.new-poll input[aria-label="${field!.getAttribute('aria-label')}"]`, value);
    }
    await press(t.poll.send);
    expect(sent('sendToGroup')).toEqual([[GROUP.id, { text: TEXT, files: [], replyTo: null }]]);
    expect(button(t.poll.create)).toBeDefined();
  });
});
