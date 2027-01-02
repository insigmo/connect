// The screens of groups on top of a stand-in for the Rust side.

import { act } from 'preact/test-utils';
import { describe, expect, it } from 'vitest';
import type { Backend, Group, Member, Message } from './backend/types';
import { t } from './i18n';
import { button, message, person, press, settle, show, standIn, write } from './stand-in';

const HOSTILE = '<img src=x onerror="window.pwned=1">';

const member = (id: string, name: string | null, more: Partial<Member> = {}): Member => ({
  id: id.repeat(32),
  name,
  mine: false,
  role: 'member',
  joined: true,
  waiting: false,
  blocked: false,
  contact: false,
  split: false,
  ...more,
});
const me = member('cd', 'Ира', { mine: true, role: 'creator' });
const marina = member('ab', 'Марина', { contact: true, role: 'admin' });
const vera = member('ef', 'Вера');
const group: Group = {
  id: '12'.repeat(32),
  name: 'Поход',
  standing: 'joined',
  role: 'creator',
  invitedBy: [],
  members: [me, marina, vera, member('77', null, { joined: false })],
  unread: 0,
  last: null,
  addedAt: 2,
  saved: false,
  pinned: null,
  rules: { slowSeconds: 0, maxFileBytes: 0, words: [], welcome: '', banned: [], channels: [] },
};
const from = (author: Member, change: Partial<Message> = {}): Message => ({
  ...message,
  id: '0a'.repeat(32),
  mine: author.mine,
  author: { id: author.id, name: author.name },
  hidden: false,
  received: author.mine ? 1 : 0,
  recipients: author.mine ? 3 : 0,
  ...change,
});

const open = async (messages: Message[], change: Partial<Backend> = {}, shown: Partial<Group> = {}) => {
  const stand = standIn({ people: [person], groups: [{ ...group, ...shown }] }, messages, change);
  const store = await show(stand.backend);
  await press('Поход');
  return { ...stand, store };
};
const openInfo = async (change: Partial<Backend> = {}, shown: Partial<Group> = {}) => {
  const stand = await open([], change, shown);
  await press(t.group.membersOf('Поход'));
  return stand;
};

describe('groups', () => {
  it('shows who wrote what, as text', async () => {
    const reply = from(me, {
      id: '0b'.repeat(32),
      position: 2,
      replyTo: {
        mine: false,
        id: '0a'.repeat(32),
        state: 'known',
        text: HOSTILE,
        fileName: null,
        position: 1,
        author: { id: vera.id, name: HOSTILE },
      },
    });
    const { sent } = await open([
      from({ ...vera, name: HOSTILE }, { reactions: [{ mine: false, reaction: '👍', author: { id: marina.id, name: 'Марина' } }] }),
      reply,
    ]);
    expect(document.querySelectorAll('img')).toHaveLength(0);
    expect(document.querySelector('.m .author')!.textContent).toBe(HOSTILE);
    expect(document.querySelector('.quote strong')!.textContent).toBe(HOSTILE);
    expect(document.querySelector('.reactions span')!.getAttribute('aria-label')).toBe(t.group.reactionOf('Марина', '👍'));
    expect(document.querySelector('.me .st')!.textContent).toContain(t.group.received(1, 3));
    expect(sent('groupMessages')[0]![0]).toBe(group.id);
  });

  it('writes, answers and deletes in the group and not to a person', async () => {
    const { sent } = await open([from(me)]);
    await write('textarea', ' Привет ');
    await press(t.chat.send);
    expect(sent('sendToGroup')).toEqual([[group.id, { text: 'Привет', files: [], replyTo: null }]]);
    await press(t.chat.actions);
    await press(t.chat.reply);
    await write('textarea', 'Да');
    await press(t.chat.send);
    const { replyTo } = sent('sendToGroup')[1]![1] as { replyTo: unknown };
    expect(replyTo).toEqual({ mine: true, id: '0a'.repeat(32) });
    await press(t.chat.actions);
    await press(t.group.removeMessage);
    await press(t.group.removeMessage);
    expect(sent('deleteInGroup')).toEqual([[group.id, '0a'.repeat(32)]]);
    expect([...sent('send'), ...sent('remove')]).toEqual([]);
  });

  it('says who has not received a message', async () => {
    const { sent } = await open([from(me)], {
      groupRecipients: async () => [
        { id: marina.id, name: 'Марина', received: true },
        { id: vera.id, name: 'Вера', received: false },
      ],
    });
    await press(t.chat.actions);
    await press(t.group.recipients);
    expect(sent('groupRecipients')).toEqual([[group.id, '0a'.repeat(32)]]);
    const parts = [...document.querySelectorAll('dialog section')].map((part) => part.textContent);
    expect(parts[0]).toContain(t.group.notReceived);
    expect(parts[0]).toContain('Вера');
    expect(parts[1]).toContain('Марина');
  });

  it('leaves out what a blocked member writes', async () => {
    await open([from(vera, { hidden: true, text: '' })]);
    expect(document.querySelector('.m')!.textContent).toContain(t.group.hidden);
    expect(() => button(t.chat.actions)).toThrow();
  });

  it('asks before joining and says what others will see', async () => {
    const invited: Group = { ...group, standing: 'invited', role: 'member', invitedBy: [{ id: marina.id, name: 'Марина' }] };
    const { backend, sent } = standIn({ groups: [invited] });
    await show(backend);
    await press(/Поход/);
    const text = document.querySelector('dialog')!.textContent!;
    expect(text).toContain(t.group.invitedBy('Марина'));
    expect(text).toContain(t.group.joinEffect);
    expect(sent('joinGroup')).toEqual([]);
    await press(t.group.join);
    expect(sent('joinGroup')).toEqual([[group.id]]);
  });

  it('makes a group of chosen people', async () => {
    const { backend, sent } = standIn({ people: [person] }, [], { createGroup: async () => group.id });
    await show(backend);
    await press(t.people.newChat);
    await press(t.group.create);
    expect(button(t.group.createNow).disabled).toBe(true);
    await write('.pad .field', 'Поход');
    await act(async () => document.querySelector<HTMLInputElement>('.choose input')!.click());
    await settle();
    await act(async () => void document.querySelector('form.pad')!.dispatchEvent(new Event('submit', { cancelable: true })));
    await settle();
    expect(sent('createGroup')).toEqual([['Поход', [person.id]]]);
  });

  it('offers only what the role allows', async () => {
    const { sent } = await openInfo({}, { role: 'admin' });
    await press(/Вера/);
    expect(document.querySelector('dialog')!.textContent).toContain(t.group.strangerText);
    expect(() => button(t.group.appoint)).toThrow();
    await press(t.group.expel);
    await press(t.group.expel);
    expect(sent('removeFromGroup')).toEqual([[group.id, vera.id]]);
    // Another administrator.
    await press(/Марина администратор/);
    expect(() => button(t.group.expel)).toThrow();
  });

  it('lets the creator appoint, and anybody block a stranger', async () => {
    const { sent } = await openInfo();
    await press(/Вера/);
    await press(t.group.appoint);
    expect(sent('setGroupAdmin')).toEqual([[group.id, vera.id, true]]);
    await press(/Вера/);
    await press(t.person.block);
    expect(document.querySelector('dialog')!.textContent).toContain(t.group.blockText);
    await press(t.person.block);
    expect(sent('setMemberBlocked')).toEqual([[vera.id, true]]);
    expect(document.querySelector('.members')!.textContent).toContain(t.group.someone);
  });

  it('shows what has not arrived yet', async () => {
    await openInfo({ groupGaps: async () => [{ id: vera.id, name: 'Вера', count: 2 }] });
    expect(document.body.textContent).toContain(t.group.missingFrom('Вера', 2));
  });

  it('can only be read and deleted after leaving', async () => {
    const { sent } = await openInfo({}, { standing: 'gone', role: null, members: [marina] });
    expect(() => button(t.group.leave)).toThrow();
    await press(t.group.remove);
    await act(async () => document.querySelector<HTMLElement>('dialog .strong')!.click());
    expect(sent('deleteGroup')).toEqual([[group.id]]);
    await act(async () => history.back());
    await settle();
    expect(document.querySelector('textarea')).toBeNull();
  });

  it('follows changes and marks as read', async () => {
    const texts = [from(vera)];
    document.hasFocus = () => true;
    const { emit, sent } = await open(texts, {}, { unread: 1 });
    expect(sent('markGroupRead')).toEqual([[group.id, 1]]);
    texts.push(from(marina, { id: '0c'.repeat(32), position: 2, text: 'Новое' }));
    await emit({ type: 'group', group: group.id });
    await settle();
    expect(document.querySelectorAll('.m')).toHaveLength(2);
  });
});

describe('group rules', () => {
  const rules = { slowSeconds: 60, maxFileBytes: 5 * 1024 * 1024, words: ['реклама'], welcome: HOSTILE, banned: [], channels: [] };

  it('shows a member what is asked of them and lets only an administrator change it', async () => {
    await openInfo({}, { rules, role: 'member' });
    const text = document.querySelector('.pad')!.textContent!;
    expect(text).toContain(HOSTILE);
    expect(text).toContain(t.rules.slowIs(t.rules.pause(60)));
    expect(text).toContain(t.rules.fileIs(t.rules.megabytes(5)));
    expect(text).not.toContain(t.rules.edit);
    expect(document.querySelectorAll('img')).toHaveLength(0);
  });

  it('hands over the changed rules', async () => {
    const { sent } = await openInfo({}, { rules });
    await press(t.rules.edit);
    await write('dialog textarea', ' казино \n\nставки');
    await act(async () => {
      const pause = document.querySelector<HTMLSelectElement>('dialog select')!;
      pause.value = '0';
      pause.dispatchEvent(new Event('change', { bubbles: true }));
    });
    await press(t.common.save);
    expect(sent('setGroupRules')).toEqual([[group.id, { ...rules, slowSeconds: 0, words: ['казино', 'ставки'], banned: [] }]]);
  });

  it('removes somebody and keeps them out', async () => {
    const { sent } = await openInfo({}, { rules });
    await press(/Вера/);
    await press(t.rules.ban);
    await press(t.rules.ban);
    expect(sent('setGroupRules')).toEqual([[group.id, { ...rules, banned: [vera.id] }]]);
    expect(sent('removeFromGroup')).toEqual([[group.id, vera.id]]);
  });

  it('holds a message back until it is asked for', async () => {
    await open([from(vera, { text: 'купите слона', withheld: 'word' })]);
    expect(document.querySelector('.m.gone')!.textContent).toContain(t.rules.held.word);
    expect(document.body.textContent).not.toContain('купите слона');
    await press(t.rules.show);
    expect(document.body.textContent).toContain('купите слона');
  });
});

describe('group log', () => {
  it('tells who did what, as text', async () => {
    const by = (id: string, name: string) => ({ id, name });
    const { sent } = await openInfo({
      groupHistory: async () => [
        { by: by(marina.id, 'Марина'), mine: false, at: 20, kind: 'removed', who: by(vera.id, HOSTILE), name: null },
        { by: by(me.id, 'Ира'), mine: true, at: 10, kind: 'renamed', who: null, name: 'Поход' },
      ],
    });
    await press(t.log.title);
    const lines = [...document.querySelectorAll('dialog li bdi')].map((line) => line.textContent);
    expect(lines).toEqual([t.log.removed('Марина', HOSTILE), t.log.renamed(t.chat.me, 'Поход')]);
    expect(document.querySelectorAll('img')).toHaveLength(0);
    expect(sent('groupHistory')).toEqual([[group.id]]);
  });
});

describe('channels', () => {
  const rules = { ...group.rules, channels: ['Еда', HOSTILE] };

  it('shows one channel and writes into it', async () => {
    const { sent } = await open([from(vera, { text: 'суп', channel: 'Еда' })], {}, { rules });
    expect(document.querySelector('.m .channel')!.textContent).toBe('#Еда');
    expect(document.querySelectorAll('img')).toHaveLength(0);
    await press('Еда');
    expect(sent('groupMessages').at(-1)![3]).toBe('Еда');
    expect(document.querySelector('.m .channel')).toBeNull();
    await write('textarea', 'каша');
    await press(t.chat.send);
    expect(sent('sendToGroup')).toEqual([[group.id, { text: 'каша', files: [], replyTo: null, channel: 'Еда' }]]);
    await press(t.rules.everything);
    expect(sent('groupMessages').at(-1)![3]).toBeNull();
  });
});

