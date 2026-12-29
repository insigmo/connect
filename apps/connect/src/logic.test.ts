import { describe, expect, it } from 'vitest';
import type { Message, PageStart } from './backend/types';
import { loadAround, type Loaded, loadNewer, loadNewest, loadOlder, MAX_LOADED, PAGE, reload } from './conversation';
import { dayTitle, fileSize, fingerprint, initial, messageTime, plain } from './format';
import { ru } from './i18n/ru';
import { split, webAddress } from './links';
import { qrCode } from './qr';
import { decode } from './scan';
import { excerpt } from './screens/search';
import { inOrder } from './screens/people';
import { platformOf } from './platform';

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
  const links = (text: string) => split(text).flatMap((piece) => (piece.kind === 'text' ? [] : [piece.url]));

  it('keep all of the text', () => {
    for (const text of ['', 'просто', 'см. https://a.example/x, и http://b.example!', 'https://', 'connect://invite/AgX']) {
      expect(split(text).map((piece) => piece.text).join('')).toBe(text);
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
  it('show the latest conversation first and nobody who is blocked', () => {
    const person = (id: string, addedAt: number, last: number | null, blocked = false) => ({
      id,
      name: id,
      blocked,
      online: false,
      unread: 0,
      addedAt,
      last: last === null ? null : { mine: false, text: '', fileName: null, deleted: false, delivery: 'read' as const, call: null, at: last },
    });
    const people = [person('old', 1, 5), person('new', 9, null), person('active', 1, 12), person('blocked', 1, 20, true)];
    expect(inOrder(people).map((entry) => entry.id)).toEqual(['active', 'new', 'old']);
  });

  it('show the part of a message that was searched for', () => {
    const text = `${'слово '.repeat(40)}Чайник стоит`;
    expect(excerpt(text, 'чайник')).toMatch(/^….*Чайник стоит$/);
    expect(excerpt('Чайник', 'чай')).toBe('Чайник');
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
