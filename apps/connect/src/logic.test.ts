import { describe, expect, it } from 'vitest';
import type { Message, PageStart } from './backend/types';
import { loadAround, type Loaded, loadNewer, loadNewest, loadOlder, loadUnread, MAX_LOADED, PAGE, reload } from './conversation';
import { dayTitle, fileSize, fingerprint, initial, listTime, messageTime, plain, presence } from './format';
import { ru } from './i18n/ru';
import { marked, split, unstyled, webAddress } from './links';
import { qrCode } from './qr';
import { decode } from './scan';
import { excerpt } from './screens/search';
import { conversations } from './shelf';
import { platformOf } from './platform';
import { isVoice, voiceName, voiceTime } from './voice';

const at = (text: string) => new Date(text).getTime() / 1000;

describe('texts', () => {
  const collect = (value: unknown): string[] => {
    if (typeof value === 'string') return [value];
    if (typeof value === 'function') return collect(value('Имя', 'Имя'));
    return value && typeof value === 'object' ? Object.values(value).flatMap(collect) : [];
  };

  it('never name a relay', () => {
    const texts = collect(ru);
    expect(texts.length).toBeGreaterThan(200);
    expect(texts.filter((text) => /relay|релей|реле/i.test(text))).toEqual([]);
  });

  it('count in Russian', () => {
    expect([1, 2, 5, 21].map(ru.people.unread)).toEqual([
      '1 новое сообщение',
      '2 новых сообщения',
      '5 новых сообщений',
      '21 новое сообщение',
    ]);
  });
});

describe('format', () => {
  it('names days', () => {
    const now = at('2026-03-01T10:00');
    expect(dayTitle(at('2026-03-01T00:01'), now)).toBe('Сегодня');
    expect(dayTitle(at('2026-02-28T23:59'), now)).toBe('Вчера');
    expect(dayTitle(at('2026-02-27T12:00'), now)).toBe('27 февраля');
    expect(dayTitle(at('2025-02-27T12:00'), now)).toContain('2025');
  });

  it('shows the date of a message that arrived on a later day', () => {
    expect(messageTime(at('2026-03-01T09:05'), at('2026-03-01T09:06'))).toBe('09:05');
    expect(messageTime(at('2026-02-28T23:50'), at('2026-03-01T09:06'))).toBe('28 февр., 23:50');
  });

  it('shows a weekday for the last days in a list', () => {
    const now = at('2026-03-05T10:00');
    expect(listTime(at('2026-03-05T09:05'), now)).toBe('09:05');
    expect(listTime(at('2026-03-04T23:59'), now)).toBe('ср');
    expect(listTime(at('2026-02-27T00:01'), now)).toBe('пт');
    // A week ago was the same weekday.
    expect(listTime(at('2026-02-26T12:00'), now)).toBe('26 февр.');
  });

  it('says when somebody was online', () => {
    const now = at('2026-03-05T10:00');
    const seen = (text: string | null) => presence({ online: false, seenAt: text === null ? null : at(text) }, now);
    expect(presence({ online: true, seenAt: 1 }, now)).toBe('в сети');
    expect(seen(null)).toBe('не в сети');
    expect(seen('2026-03-05T09:05')).toBe('был(а) в сети в 09:05');
    expect(seen('2026-03-04T23:05')).toBe('был(а) в сети вчера в 23:05');
    expect(seen('2026-03-01T23:05')).toBe('был(а) в сети 1 мар.');
  });

  it('does not believe a clock that is ahead', () => {
    expect(messageTime(at('2030-01-01T00:00'), at('2026-03-01T09:06'))).toBe('09:06');
  });

  it('shows sizes', () => {
    expect([0, 1023, 1536, 100 * 1024 ** 2, 5 * 1024 ** 5].map(fileSize)).toEqual([
      '0\u00a0Б',
      '1\u00a0023\u00a0Б',
      '1,5\u00a0КБ',
      '100\u00a0МБ',
      '5\u00a0120\u00a0ТБ',
    ]);
  });

  it('removes marks that disguise a file name', () => {
    expect(plain('photo\u202egpj.exe')).toBe('photogpj.exe');
    expect(plain('a\u0000b\nc\u2069')).toBe('abc');
    // Joined emoji stay whole.
    expect(plain('👩‍👧')).toBe('👩‍👧');
  });

  it('takes a whole character as the initial', () => {
    expect(['ира', ' Олег', '👩‍👧 семья', ''].map(initial)).toEqual(['И', 'О', '👩‍👧', '?']);
  });

  it('groups a fingerprint', () => {
    expect(fingerprint('0123456789abcdef0123456789abcdef')).toBe('0123 4567 89ab cdef 0123');
  });
});

describe('links', () => {
  const links = (text: string) => split(text).flatMap((piece) => ('url' in piece ? [piece.url] : []));

  it('keep all of the text', () => {
    for (const text of ['', 'просто', 'см. https://a.example/x, и http://b.example!', 'https://', 'connect://invite/AgX']) {
      expect(split(text).map((piece) => ('text' in piece ? piece.text : '')).join('')).toBe(text);
    }
  });

  it('end before punctuation', () => {
    expect(links('(см. https://a.example/x).')).toEqual(['https://a.example/x']);
    expect(links('https://a.example/wiki/Ель_(дерево)')[0]).toMatch(/\)$/);
    expect(links('«https://a.example/»…')).toEqual(['https://a.example/']);
  });

  it('are only web addresses and invites', () => {
    expect(links('javascript:alert(1) file:///c:/x data:text/html,x connect://other/x ftp://a.example')).toEqual([]);
    expect(split('connect://invite/AgX')[0]).toMatchObject({ kind: 'invite' });
  });

  it('leave words to mark as the search finds them', () => {
    const found = (text: string, query: string) => marked(text, query).filter((part) => part.isMarked).map((part) => part.text);
    expect(found('Чай, чайник и незачай', 'чай')).toEqual(['Чай', 'чай']);
    expect(found('a+b (c)', 'b c')).toEqual(['b', 'c']);
    expect(found('.*', '.*')).toEqual([]);
    expect(marked('Чай и кофе', 'кофе').map((part) => part.text).join('')).toBe('Чай и кофе');
  });

  it('do not hide where they lead', () => {
    expect(webAddress('https://bank.example@evil.example/')).toBeNull();
    // The first letter is Cyrillic.
    expect(webAddress('https://аpple.example/')).toMatch(/^https:\/\/xn--/);
  });
});

describe('a long conversation', () => {
  const message = (position: number): Message => ({
    id: String(position),
    mine: false,
    position,
    text: '',
    sentAt: 0,
    storedAt: 0,
    edited: false,
    deleted: false,
    delivery: 'delivered',
    replyTo: null,
    reactions: [],
    files: [],
    call: null,
  });
  /** Positions have gaps, because all conversations share them. */
  const stored = (count: number) => Array.from({ length: count }, (_, index) => message((index + 1) * 3));
  const reader = (all: Message[]) => async (start: PageStart, limit: number) => {
    if (start.from === 'newest') return all.slice(-limit);
    if (start.from === 'before') return all.filter((entry) => entry.position < start.position).slice(-limit);
    return all.filter((entry) => entry.position > start.position).slice(0, limit);
  };
  const positions = (loaded: Loaded) => loaded.messages.map((entry) => entry.position);
  const isGapless = (loaded: Loaded) => positions(loaded).every((place, index, all) => index === 0 || place === all[index - 1]! + 3);

  it('opens at the end and loads up to the beginning', async () => {
    const read = reader(stored(120));
    let loaded = await loadNewest(read);
    expect(loaded.messages).toHaveLength(PAGE);
    expect(loaded).toMatchObject({ hasOlder: true, hasNewer: false });
    while (loaded.hasOlder) loaded = await loadOlder(read, loaded);
    expect(positions(loaded)).toEqual(positions({ messages: stored(120) } as Loaded));
  });

  it('keeps a limited part and finds the way back', async () => {
    const read = reader(stored(1000));
    let loaded = await loadNewest(read);
    while (loaded.hasOlder) {
      loaded = await loadOlder(read, loaded);
      expect(loaded.messages.length).toBeLessThanOrEqual(MAX_LOADED);
      expect(isGapless(loaded)).toBe(true);
    }
    expect(positions(loaded)[0]).toBe(3);
    expect(loaded.hasNewer).toBe(true);
    while (loaded.hasNewer) loaded = await loadNewer(read, loaded);
    expect(positions(loaded).at(-1)).toBe(3000);
    expect(isGapless(loaded)).toBe(true);
  });

  it.each([1, 49, 50, 130])('opens at the first of %i new messages', async (unread) => {
    const { loaded, first } = await loadUnread(reader(stored(300)), unread);
    expect(first).toBe((300 - unread + 1) * 3);
    // Something stands above it.
    expect(positions(loaded)[0]).toBeLessThan(first!);
    expect(isGapless(loaded)).toBe(true);
    expect(loaded.hasNewer).toBe(false);
  });

  it('does not count own messages and answered calls as new', async () => {
    const all = stored(20);
    all[17] = { ...all[17]!, mine: true };
    all[18] = { ...all[18]!, call: { video: false, outcome: 'answered', duration: 5 } };
    expect((await loadUnread(reader(all), 2)).first).toBe(17 * 3);
    // More than there are.
    expect((await loadUnread(reader(all), 90)).first).toBe(3);
  });

  it('shows a found message with what surrounds it', async () => {
    const loaded = await loadAround(reader(stored(1000)), 1500);
    expect(positions(loaded)).toContain(1500);
    expect(isGapless(loaded)).toBe(true);
    expect(loaded).toMatchObject({ hasOlder: true, hasNewer: true });
  });

  it('adds new messages after a change', async () => {
    const all = stored(260);
    let loaded = await loadNewest(reader(all));
    for (let step = 0; step < 4; step += 1) loaded = await loadOlder(reader(all), loaded);
    all.push(message(9000));
    const after = await reload(reader(all), loaded);
    expect(positions(after)).toEqual([...positions(loaded), 9000]);
  });

  it('does not jump to the end after a change while older messages are shown', async () => {
    const all = stored(1000);
    const loaded = await loadAround(reader(all), 1500);
    all.push(message(9000));
    const after = await reload(reader(all), loaded);
    expect(positions(after)).toEqual(positions(loaded));
    expect(after.hasNewer).toBe(true);
  });

  it('shows the first message of an empty conversation', async () => {
    const empty = await loadNewest(reader([]));
    const after = await reload(reader([message(3)]), empty);
    expect(positions(after)).toEqual([3]);
  });
});

describe('the QR code', () => {
  const pixels = (text: string, scale: number) => {
    const { size, path } = qrCode(text);
    const width = size * scale;
    const data = new Uint8ClampedArray(width * width * 4).fill(255);
    for (const [, x, y, length] of path.matchAll(/M(\d+) (\d+)h(\d+)/g)) {
      for (let row = Number(y) * scale; row < (Number(y) + 1) * scale; row += 1) {
        const start = (row * width + Number(x) * scale) * 4;
        for (let index = start; index < start + Number(length) * scale * 4; index += 1) {
          if (index % 4 !== 3) data[index] = 20;
        }
      }
    }
    return { data, width, height: width };
  };

  it.each([1, 200, 640])('is read back with a link of %i characters', (length) => {
    const link = `connect://invite/${'aZ09-_'.repeat(107).slice(0, length)}`;
    expect(decode(pixels(link, 4))).toBe(link);
  });

  it('is not found in an empty picture', () => {
    expect(decode({ data: new Uint8ClampedArray(100 * 100 * 4).fill(255), width: 100, height: 100 })).toBeNull();
  });
});

describe('lists', () => {
  it('show pinned conversations first, then the latest, and nobody who is blocked', () => {
    const person = (id: string, addedAt: number, last: number | null, blocked = false) => ({
      id,
      name: id,
      blocked,
      quantumSafe: false,
      online: false,
      seenAt: null,
      unread: 0,
      addedAt,
      photo: null,
      about: '',
      pinned: null,
      last: last === null ? null : { mine: false, text: '', fileName: null, deleted: false, delivery: 'read' as const, call: null, at: last },
    });
    const people = [person('old', 1, 5), person('new', 9, null), person('active', 1, 12), person('blocked', 1, 20, true)];
    const order = (pinned: string[]) =>
      conversations({ people, groups: [], requests: [], followed: [] }, pinned).map((entry) => entry.id);
    expect(order([])).toEqual(['active', 'new', 'old']);
    expect(order(['old', 'gone', 'new'])).toEqual(['old', 'new', 'active']);
  });

  it('show the part of a message that was searched for', () => {
    const text = `${'слово '.repeat(40)}Чайник стоит`;
    expect(excerpt(text, 'чайник')).toMatch(/^….*Чайник стоит$/);
    expect(excerpt('Чайник', 'чай')).toBe('Чайник');
  });
});

describe('a voice message', () => {
  it('is known by its name, which tells when it was recorded', () => {
    expect(voiceName(new Date(2026, 11, 31, 8, 5, 7))).toBe('voice-20261231-080507.ogg');
    expect(isVoice(voiceName(new Date()))).toBe(true);
    const others = ['voice-1.ogg', 'my voice-20261231-184507.ogg', 'voice-20261231-184507.ogg.exe', 'voice-20261231-184507.mp3'];
    expect(others.filter(isVoice)).toEqual([]);
  });

  it('shows how long it is', () => {
    expect([0, 59.9, 75, 3600].map(voiceTime)).toEqual(['0:00', '0:59', '1:15', '60:00']);
  });
});

describe('the platform', () => {
  it.each([
    ['Mozilla/5.0 (Linux; Android 16; Pixel 9 Pro XL) AppleWebKit/537.36 Mobile Safari/537.36', 5, 'android'],
    ['Mozilla/5.0 (iPhone; CPU iPhone OS 18_7 like Mac OS X) AppleWebKit/605.1.15', 5, 'ios'],
    ['Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15', 5, 'ios'],
    ['Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15', 0, 'computer'],
    ['Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Edg/143.0', 10, 'computer'],
  ])('is known from %s with %i touch points', (agent, touchPoints, platform) => {
    expect(platformOf(agent, touchPoints)).toBe(platform);
  });
});

describe('the style of a text', () => {
  const text = (words: string) => ({ kind: 'text', text: words });

  it('is read from its signs, also inside one another', () => {
    expect(split('a **very __good__** day')).toEqual([
      text('a '),
      { kind: 'bold', pieces: [text('very '), { kind: 'italic', pieces: [text('good')] }] },
      text(' day'),
    ]);
    expect(split('run `a **b**` now')).toEqual([
      text('run '),
      { kind: 'code', text: 'a **b**', isBlock: false },
      text(' now'),
    ]);
    expect(split('```\nfirst\nsecond\n```')).toEqual([{ kind: 'code', text: 'first\nsecond', isBlock: true }]);
  });

  it('leaves alone what only looks like it', () => {
    for (const words of ['2 ** 3 ** 4', 'a_name__like__this', '**not closed', '** spaced **', 'one ` alone']) {
      expect(split(words)).toEqual([text(words)]);
    }
    const address = 'https://a.example/__init__/**x**';
    expect(split(address)).toEqual([{ kind: 'web', text: address, url: address }]);
  });

  it('keeps links inside it', () => {
    expect(split('**see https://a.example/x.**')).toEqual([
      {
        kind: 'bold',
        pieces: [text('see '), { kind: 'web', text: 'https://a.example/x', url: 'https://a.example/x' }, text('.')],
      },
    ]);
  });

  it('is left out of a line that shows none', () => {
    expect(unstyled('**Important**: `ls` and __soon__ https://a.example/')).toBe('Important: ls and soon https://a.example/');
  });
});
