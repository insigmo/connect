// What makes the app convenient: menus, keys, choosing, passing on, drafts.

import { act } from 'preact/test-utils';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Backend, Group, Message, Overview } from './backend/types';
import { DOUBLE_TAP } from './hold';
import { t } from './i18n';
import { Store } from './store';
import { button, message, person, place, press, settle, show, standIn, write } from './stand-in';

const OLEG = { ...person, id: 'cd'.repeat(32), name: 'Олег', addedAt: 9 };
const GROUP: Group = {
  id: '12'.repeat(32),
  name: 'Поход',
  standing: 'joined',
  role: 'creator',
  invitedBy: [],
  members: [],
  unread: 0,
  last: null,
  addedAt: 5,
  saved: false,
  pinned: null,
  rules: { slowSeconds: 0, maxFileBytes: 0, words: [], welcome: '', banned: [], channels: [] },
};
const own: Message = { ...message, id: '02', position: 2, mine: true, text: 'Моё' };
const picture = (hash: string) => ({ hash, name: `${hash}.png`, size: 10, state: 'present' as const });

const key = (name: string, more: KeyboardEventInit = {}, target: EventTarget = document.activeElement ?? document.body) =>
  act(async () => void target.dispatchEvent(new KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true, ...more })));
const names = () => [...document.querySelectorAll('.card .cover')].map((card) => card.textContent);
const rightClick = (element: Element) =>
  act(async () => void element.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 5, clientY: 5 })));

const withMouse = () => {
  const real = window.matchMedia.bind(window);
  vi.spyOn(window, 'matchMedia').mockImplementation((query) => {
    const found = real(query);
    return query.includes('pointer: fine') ? ({ ...found, matches: true } as MediaQueryList) : found;
  });
};

const open = async (messages: Message[], change: Partial<Backend> = {}, overview: Partial<Overview> = {}) => {
  const stand = standIn({ people: [person, OLEG], groups: [GROUP], ...overview }, messages, change);
  const store = await show(stand.backend);
  await press('Марина');
  return { ...stand, store };
};

afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe('the list of conversations', () => {
  it('keeps pinned conversations above and remembers them', async () => {
    const { backend, sent } = standIn({ people: [person, OLEG], groups: [GROUP] });
    const store = await show(backend);
    expect(names()).toEqual(['Олег', 'Поход', 'Марина']);
    await rightClick(document.querySelectorAll('.card')[2]!);
    await press(t.people.pin);
    expect(names()).toEqual(['Марина', 'Олег', 'Поход']);
    expect(place.textContent).toContain(t.people.isPinned);
    await act(async () => store.saveShelf());
    expect(sent('saveShelf').at(-1)).toEqual([{ pinned: [person.id], muted: [], drafts: {}, emoji: [], verified: [], folders: [] }]);
    // Nothing has changed since.
    store.saveShelf();
    expect(sent('saveShelf')).toHaveLength(1);
  });

  it('does not count muted conversations as news', async () => {
    const shelf = async () => ({ pinned: [], muted: [person.id], drafts: {}, emoji: [], verified: [], folders: [] });
    const { backend } = standIn({ people: [{ ...person, unread: 3 }, { ...OLEG, unread: 2 }] }, [], { shelf });
    await show(backend);
    expect(document.querySelector('.tabs .unread')!.textContent).toContain('2');
    expect(document.querySelectorAll('.card .unread.quiet')).toHaveLength(1);
  });

  it('brings the drafts of the last start back and stores new ones', async () => {
    const shelf = async () => ({ pinned: [], muted: [], drafts: { [person.id]: 'Почти' }, emoji: [], verified: [], folders: [] });
    const { store, sent } = await open([message], { shelf });
    expect(document.querySelector('textarea')!.value).toBe('Почти');
    await write('.compose textarea', 'Почти всё');
    await act(async () => void dispatchEvent(new Event('blur')));
    expect(sent('saveShelf').at(-1)).toMatchObject([{ drafts: { [person.id]: 'Почти всё' } }]);
    // A change of a sent message is no draft.
    await act(async () => store.compose(person.id, { text: 'Моё', editing: { mine: true, id: '02' } }));
    store.saveShelf();
    expect(sent('saveShelf').at(-1)).toMatchObject([{ drafts: {} }]);
    await act(async () => store.compose(person.id, { text: 'x', editing: null }));
    await act(async () => store.forgetTalk(person.id));
    store.saveShelf();
    expect(sent('saveShelf').at(-1)).toMatchObject([{ drafts: {} }]);
  });

  it('shows who is writing until they have written or stopped', async () => {
    const last = { mine: false, text: 'Привет', fileName: null, deleted: false, delivery: 'read' as const, call: null, at: 5 };
    const people = [{ ...person, online: true, last }];
    const { backend, emit } = standIn({}, [], { overview: async () => ({ people: [...people], requests: [], followed: [], groups: [] }) });
    await show(backend);
    const line = () => document.querySelector('.card .last')!.textContent;
    await emit({ type: 'typing', contact: person.id });
    expect(line()).toBe(t.people.typing);
    people[0] = { ...people[0]!, last: { ...last, text: 'Как дела?', at: 6 } };
    await emit({ type: 'conversation', contact: person.id });
    await settle();
    expect(line()).toBe('Как дела?');

    vi.useFakeTimers();
    await emit({ type: 'typing', contact: person.id });
    expect(line()).toBe(t.people.typing);
    await act(async () => void vi.advanceTimersByTime(7000));
    expect(line()).toBe('Как дела?');
  });

  it('opens the first conversation that was found with one key', async () => {
    const { backend } = standIn({ people: [person, OLEG] });
    const store = await show(backend);
    await write('.finder input', 'мар');
    await key('Enter', {}, document.querySelector('.finder input')!);
    expect(store.state.pages).toEqual([{ kind: 'chat', contact: person.id }]);
    expect(store.state.query).toBe('');
  });
});

describe('keys', () => {
  it('go from one conversation to the next and close it', async () => {
    const { store } = await open([message]);
    const page = () => store.state.pages.at(-1);
    await key('ArrowUp', { altKey: true });
    expect(page()).toEqual({ kind: 'group', group: GROUP.id });
    await key('Tab', { ctrlKey: true });
    expect(page()).toEqual({ kind: 'chat', contact: person.id });
    await key('1', { ctrlKey: true, code: 'Digit1' });
    expect(page()).toEqual({ kind: 'chat', contact: OLEG.id });
    const back = vi.spyOn(history, 'back').mockImplementation(() => {});
    await key('Escape');
    expect(back).toHaveBeenCalledOnce();
  });

  it('change the last own message and choose one to answer', async () => {
    withMouse();
    const other = { ...message, id: '03', position: 3, text: 'Второе' };
    const { store } = await open([message, own, other]);
    const field = document.querySelector('textarea')!;
    expect(document.activeElement).toBe(field);
    await key('ArrowUp');
    expect(store.composition(person.id)).toMatchObject({ text: 'Моё', editing: { mine: true, id: '02' } });
    await key('Escape');
    expect(store.composition(person.id)).toMatchObject({ text: '', editing: null });

    await key('ArrowUp', { ctrlKey: true });
    expect(store.composition(person.id).replyTo).toMatchObject({ id: '03' });
    await key('ArrowUp', { ctrlKey: true });
    expect(store.composition(person.id).replyTo).toMatchObject({ id: '02' });
    await key('ArrowDown', { ctrlKey: true });
    await key('ArrowDown', { ctrlKey: true });
    expect(store.composition(person.id).replyTo).toBeNull();
    // With a text the key moves in it.
    await write('textarea', 'Текст');
    await key('ArrowUp');
    expect(store.composition(person.id).editing).toBeNull();
    expect(store.state.pages).toHaveLength(1);
  });

  it('search in the conversation and mark what was found', async () => {
    const texts = [{ ...message, text: 'Чай в пять' }, { ...own, text: 'Чайник' }];
    const found = [...texts].reverse().map((entry) => ({ contact: person.id, message: entry }));
    const { sent } = await open(texts, { search: async () => found });
    await key('f', { ctrlKey: true, code: 'KeyF' });
    await write('.find-bar input', 'чай');
    await vi.waitFor(() => expect(document.querySelector('.find-bar p')!.textContent).toBe(t.search.place(1, 2, false)));
    expect(sent('search').at(-1)).toEqual(['чай', person.id, null]);
    expect([...document.querySelectorAll('mark')].map((mark) => mark.textContent)).toEqual(['Чай', 'Чай']);
    // The highlight comes with an effect, which may run after the count is on the screen.
    await vi.waitFor(() => expect(document.querySelector('.row.found')?.textContent).toContain('Чайник'));
    await key('Enter', {}, document.querySelector('.find-bar input')!);
    await settle();
    expect(document.querySelector('.row.found')!.textContent).toContain('Чай в пять');
    await key('Escape');
    expect(document.querySelector('.find-bar')).toBeNull();
    expect(document.querySelectorAll('mark')).toHaveLength(0);
  });
});

describe('a conversation', () => {
  it('shows where the new messages begin until the user writes', async () => {
    const texts = [message, own, { ...message, id: '03', position: 3 }, { ...message, id: '04', position: 4 }];
    await open(texts, {}, { people: [{ ...person, unread: 2 }] });
    expect(document.querySelector('.news')!.nextElementSibling!.getAttribute('data-position')).toBe('3');
    await write('textarea', 'Да');
    await press(t.chat.send);
    expect(document.querySelector('.news')).toBeNull();
  });

  it('tells an online contact about typing, but not with every letter', async () => {
    const { sent } = await open([message], {}, { people: [{ ...person, online: true }] });
    await write('textarea', 'П');
    await write('textarea', 'Пр');
    expect(sent('tellTyping')).toEqual([[person.id]]);
  });

  it('chooses several messages, copies and removes them', async () => {
    const writeText = vi.fn(async () => {});
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    const second = { ...own, id: '03', position: 3, text: 'Ещё' };
    const { sent } = await open([message, own, second]);
    await rightClick(document.querySelectorAll('.row')[1]!);
    await press(t.chat.select);
    const pick = async (index: number) => {
      await act(async () => document.querySelectorAll<HTMLElement>('.pick')[index]!.click());
    };
    await pick(0);
    expect(place.textContent).toContain(t.chat.chosen(2));
    // What somebody else has written cannot be removed.
    expect(button(t.chat.removeChosen).disabled).toBe(true);
    await press(t.chat.copyChosen);
    const [copied] = writeText.mock.lastCall as unknown as [string];
    expect(copied).toMatch(/^Марина, \d\d:\d\d\nПривет\n\nВы, \d\d:\d\d\nМоё$/);
    expect(document.querySelector('.pick')).toBeNull();

    await rightClick(document.querySelectorAll('.row')[1]!);
    await press(t.chat.select);
    await pick(2);
    await press(t.chat.removeChosen);
    expect(place.textContent).toContain(t.chat.removeTitle(2));
    expect(sent('remove')).toEqual([]);
    await press(t.chat.remove);
    expect(sent('remove')).toEqual([[person.id, '02'], [person.id, '03']]);
  });

  it('passes a message with its file on to another conversation', async () => {
    const missing = { ...picture('b'), state: 'tooLarge' as const };
    const { sent, store } = await open([{ ...message, files: [picture('a'), missing] }], {
      pickStored: async (hash, name) => ({ token: `token of ${hash}`, name, size: 1 }),
    });
    await press(t.chat.actions);
    await press(t.chat.forward);
    expect(place.textContent).toContain(t.forward.missing);
    expect(button(t.forward.send).disabled).toBe(true);
    await act(async () => document.querySelectorAll<HTMLInputElement>('.choose input')[1]!.click());
    await press(t.forward.send);
    expect(sent('pickStored')).toEqual([['a', 'a.png']]);
    expect(sent('sendToGroup')).toEqual([[GROUP.id, { text: 'Привет', files: ['token of a'], replyTo: null }]]);
    expect(store.state.pages).toEqual([{ kind: 'group', group: GROUP.id }]);
  });

  it('attaches what is pasted and gives a screenshot a name', async () => {
    const { store, sent } = await open([message], {
      pasteFile: async (name, content) => ({ token: name, name, size: content.length }),
    });
    const files = [new File(['1234'], 'image.png'), new File(['1'], 'Смета.txt')];
    const pasteWith = async (text: string) => {
      const clipboardData = { files, getData: () => text };
      const event = Object.assign(new Event('paste', { bubbles: true, cancelable: true }), { clipboardData });
      await act(async () => void document.querySelector('textarea')!.dispatchEvent(event));
      return event;
    };
    // A table from an office program: the text is meant, not its picture.
    expect((await pasteWith('1\t2')).defaultPrevented).toBe(false);
    const paste = await pasteWith('');
    await vi.waitFor(() => expect(store.composition(person.id).files).toHaveLength(2));
    expect(paste.defaultPrevented).toBe(true);
    const [screenshot, estimate] = sent('pasteFile') as [string, Uint8Array][];
    expect(screenshot![0]).toMatch(/^Снимок \d\d-\d\d-\d\d\.png$/);
    expect([screenshot![1].length, estimate![0]]).toEqual([4, 'Смета.txt']);
    // The picture is shown before it is sent.
    expect(document.querySelectorAll('.picked img')).toHaveLength(1);
  });

  it('shows one picture after another', async () => {
    const texts = [{ ...message, text: '', files: [picture('a'), picture('b')] }, { ...own, files: [picture('c')] }];
    await open(texts);
    expect(document.querySelector('.album')!.children).toHaveLength(2);
    await press(t.file.openPicture('b.png'));
    const shown = () => document.querySelector('.viewer .canvas img')!.getAttribute('src');
    expect(shown()).toBe('picture:b');
    await press(t.file.next);
    expect(shown()).toBe('picture:c');
    expect(() => button(t.file.next)).toThrow();
    await key('ArrowLeft', {}, document.querySelector('.viewer')!);
    expect(shown()).toBe('picture:b');
    await press(t.common.close);
    expect(document.querySelector('.viewer')).toBeNull();
  });

  it('inserts emoji where the user writes and remembers them', async () => {
    const { store } = await open([message]);
    await write('textarea', 'Ура!');
    document.querySelector('textarea')!.setSelectionRange(3, 3);
    await press(t.emoji.title);
    await press(t.emoji.insert('🎉'));
    expect(store.composition(person.id).text).toBe('Ура🎉!');
    expect(store.state.shelf.emoji).toEqual(['🎉']);
    await act(async () => expect(store.closeLast()).toBe(true));
    expect(document.querySelector('.emoji')).toBeNull();
  });

  it('answers with two clicks beside a text and likes with two taps', async () => {
    withMouse();
    const { store, sent } = await open([message]);
    const click = (element: Element) => act(async () => void element.dispatchEvent(new MouseEvent('dblclick', { bubbles: true })));
    // There it selects a word.
    await click(document.querySelector('.m .text')!);
    expect(store.composition(person.id).replyTo).toBeNull();
    await click(document.querySelector('.m .st')!);
    expect(store.composition(person.id).replyTo).toMatchObject({ id: '01' });

    const touch = (type: string) => {
      const point = { clientX: 5, clientY: 5 };
      const event = Object.assign(new Event(type, { bubbles: true, cancelable: true }), {
        touches: type === 'touchend' ? [] : [point],
        changedTouches: [point],
      });
      return act(async () => void document.querySelector('.m .text')!.dispatchEvent(event));
    };
    const tap = async () => {
      await touch('touchstart');
      await touch('touchend');
    };
    vi.useFakeTimers();
    await tap();
    vi.advanceTimersByTime(DOUBLE_TAP + 1);
    await tap();
    expect(sent('react')).toEqual([]);
    await tap();
    expect(sent('react')).toEqual([[person.id, { mine: false, id: '01' }, '👍']]);
  });

  it('comes back to where a quote was pressed', async () => {
    const reply = { mine: false, id: '01', state: 'known' as const, text: 'Привет', fileName: null, position: 1 };
    await open([message, { ...own, replyTo: reply }]);
    await press(/^Марина\s*Привет$/);
    expect(document.querySelector('.row.found')!.getAttribute('data-position')).toBe('1');
    await press(t.chat.toNewest);
    expect(document.querySelector('.row.found')!.getAttribute('data-position')).toBe('2');
  });
});

describe('saved messages', () => {
  it('wait for the list to be read, also while it is being read already', async () => {
    const empty = await standIn({}).backend.overview();
    const answers: ((overview: Overview) => void)[] = [];
    const overview = () => new Promise<Overview>((resolve) => void answers.push(resolve));
    const store = new Store(standIn({}, [], { overview }).backend);
    void store.refresh();
    let isDone = false;
    const second = store.refresh().then(() => void (isDone = true));
    answers[0]!(empty);
    await settle();
    expect(isDone).toBe(false);
    answers[1]!(empty);
    await second;
    expect(isDone).toBe(true);
  });

  it('are made when first opened and look like a chat with oneself', async () => {
    const groups: Group[] = [];
    const savedMessages = async () => {
      groups.push({ ...GROUP, saved: true });
      return GROUP.id;
    };
    const { backend } = standIn({ people: [person], groups }, [], { savedMessages });
    await show(backend);
    await press(t.people.newChat);
    await press(t.saved.title);
    expect(document.querySelector('.chead')!.textContent).toContain(t.saved.text);
    expect(names()).toContain(t.saved.title);
    // No page about members, and no way to add any.
    expect(document.querySelector(`.chead [aria-label="${t.group.title}"]`)).toBeNull();
  });
});

describe('a pinned message and sending without sound', () => {
  const pin = { mine: false, id: message.id, state: 'known' as const, text: 'Встреча в восемь', fileName: null, position: 1 };

  it('pins from the menu of a message', async () => {
    const { sent } = await open([message]);
    expect(document.querySelector('.pinned-bar')).toBeNull();
    await rightClick(document.querySelector('.row .m')!);
    await press(t.chat.pin);
    expect(sent('pinMessage')).toEqual([[person.id, { mine: false, id: message.id }]]);
  });

  it('shows what is pinned above the conversation and takes it away', async () => {
    const { sent } = await open([message], {}, { people: [{ ...person, pinned: pin }] });
    expect(document.querySelector('.pinned-bar')!.textContent).toContain('Встреча в восемь');
    await press(t.chat.unpin);
    // The same from the menu of the message.
    await rightClick(document.querySelector('.row .m')!);
    const items = [...document.querySelectorAll<HTMLButtonElement>('.menu button')];
    await act(async () => items.find((item) => item.textContent === t.chat.unpin)!.click());
    expect(sent('pinMessage')).toEqual([
      [person.id, null],
      [person.id, null],
    ]);
  });

  it('sends without sound from the dialog behind the button', async () => {
    const { sent } = await open([message]);
    await write('.send textarea', 'тихо');
    await rightClick(document.querySelector('.holds')!);
    await press(t.later.quiet);
    expect(sent('send')).toEqual([[person.id, { text: 'тихо', files: [], replyTo: null, quiet: true }]]);
  });
});
