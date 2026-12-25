import { t } from './i18n';

const time = new Intl.DateTimeFormat(t.locale, { hour: '2-digit', minute: '2-digit' });
const shortDate = new Intl.DateTimeFormat(t.locale, { day: 'numeric', month: 'short' });
const longDate = new Intl.DateTimeFormat(t.locale, { day: 'numeric', month: 'long' });
const longDateWithYear = new Intl.DateTimeFormat(t.locale, { day: 'numeric', month: 'long', year: 'numeric' });

const date = (seconds: number) => new Date(seconds * 1000);

export const nowSeconds = () => Math.floor(Date.now() / 1000);

export const isSameDay = (a: number, b: number) => date(a).toDateString() === date(b).toDateString();

export const clock = (seconds: number) => time.format(date(seconds));

export const dateAndTime = (seconds: number) => `${longDate.format(date(seconds))}, ${clock(seconds)}`;

/** Heading above the messages of one day. */
export function dayTitle(seconds: number, now: number): string {
  if (isSameDay(seconds, now)) return t.chat.today;
  const yesterday = date(now);
  yesterday.setDate(yesterday.getDate() - 1);
  if (date(seconds).toDateString() === yesterday.toDateString()) return t.chat.yesterday;
  const isThisYear = date(seconds).getFullYear() === date(now).getFullYear();
  return (isThisYear ? longDate : longDateWithYear).format(date(seconds));
}

/** The time in a list: today's as a clock, others as a date. */
export const listTime = (seconds: number, now: number) =>
  isSameDay(seconds, now) ? clock(seconds) : shortDate.format(date(seconds));

/**
 * When a message was written. It stands under the day on which it arrived, so a
 * message of another day shows its date. The author's clock is not trusted with
 * the future.
 */
export function messageTime(sentAt: number, storedAt: number): string {
  if (sentAt > storedAt + 300) return clock(storedAt);
  return isSameDay(sentAt, storedAt) ? clock(sentAt) : `${shortDate.format(date(sentAt))}, ${clock(sentAt)}`;
}

export function fileSize(bytes: number): string {
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < t.file.units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const digits = unit > 0 && value < 10 ? 1 : 0;
  const number = new Intl.NumberFormat(t.locale, { maximumFractionDigits: digits }).format(value);
  return `${number}\u00a0${t.file.units[unit]}`;
}

/**
 * Text from another person in a place where it must not change how the text
 * around it reads: without control characters and marks that reverse the writing
 * direction, which can make `exe.gpj` look like `jpg.exe`.
 */
export const plain = (text: string) => text.replace(/[\p{Cc}\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]/gu, '');

/** First letter of a name for the picture of a person without one. */
export function initial(name: string): string {
  const [first] = new Intl.Segmenter(t.locale).segment(plain(name).trim());
  return first?.segment.toLocaleUpperCase(t.locale) ?? '?';
}

/** The first 80 bits of a profile id, in groups that can be read aloud. */
export const fingerprint = (id: string) => (id.slice(0, 20).match(/.{1,4}/g) ?? []).join(' ');
