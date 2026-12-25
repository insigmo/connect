// Which part of a long conversation is on the screen.

import type { Message, PageStart } from './backend/types';

export const PAGE = 50;
/** No more messages than this are kept, so that a long scroll stays fast. */
export const MAX_LOADED = 400;
const LARGEST_PAGE = 200;

export interface Loaded {
  /** Oldest first, without gaps. */
  messages: Message[];
  hasOlder: boolean;
  hasNewer: boolean;
}

export type Read = (start: PageStart, limit: number) => Promise<Message[]>;

export async function loadNewest(read: Read): Promise<Loaded> {
  const messages = await read({ from: 'newest' }, PAGE);
  return { messages, hasOlder: messages.length === PAGE, hasNewer: false };
}

export async function loadOlder(read: Read, loaded: Loaded): Promise<Loaded> {
  const [first] = loaded.messages;
  if (!first) return loaded;
  const page = await read({ from: 'before', position: first.position }, PAGE);
  const messages = [...page, ...loaded.messages];
  return {
    messages: messages.slice(0, MAX_LOADED),
    hasOlder: page.length === PAGE,
    hasNewer: loaded.hasNewer || messages.length > MAX_LOADED,
  };
}

export async function loadNewer(read: Read, loaded: Loaded): Promise<Loaded> {
  const last = loaded.messages.at(-1);
  if (!last) return loaded;
  const page = await read({ from: 'after', position: last.position }, PAGE);
  const messages = [...loaded.messages, ...page];
  return {
    messages: messages.slice(-MAX_LOADED),
    hasOlder: loaded.hasOlder || messages.length > MAX_LOADED,
    hasNewer: page.length === PAGE,
  };
}

/** The part around a message, to show something that was searched for. */
export async function loadAround(read: Read, position: number): Promise<Loaded> {
  const [older, newer] = await Promise.all([
    // `before` leaves out the message at its position.
    read({ from: 'before', position: position + 1 }, PAGE),
    read({ from: 'after', position }, PAGE),
  ]);
  return {
    messages: [...older, ...newer],
    hasOlder: older.length === PAGE,
    hasNewer: newer.length === PAGE,
  };
}

/** Reads the same part again after a change, with what was added at the end. */
export async function reload(read: Read, loaded: Loaded): Promise<Loaded> {
  const [first] = loaded.messages;
  const last = loaded.messages.at(-1);
  if (!first || !last) return loadNewest(read);
  const messages: Message[] = [];
  let position = first.position - 1;
  for (;;) {
    const page = await read({ from: 'after', position }, LARGEST_PAGE);
    messages.push(...page);
    const end = page.at(-1);
    if (!end || page.length < LARGEST_PAGE) break;
    if (loaded.hasNewer && end.position >= last.position) break;
    position = end.position;
  }
  if (loaded.hasNewer) {
    return { ...loaded, messages: messages.filter((message) => message.position <= last.position) };
  }
  return {
    messages: messages.slice(-MAX_LOADED),
    hasOlder: loaded.hasOlder || messages.length > MAX_LOADED,
    hasNewer: false,
  };
}

/** The contact's newest message. Up to it everything counts as read. */
export const lastReceived = (messages: Message[]) => messages.findLast((message) => !message.mine) ?? null;
