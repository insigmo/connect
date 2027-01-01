// The order of the conversations, and what the user has decided about each of them.

import type { Folder, Group, Overview, Person, Shelf } from './backend/types';
import type { Page } from './store';
import { groupKey } from './talk';

export const emptyShelf: Shelf = { pinned: [], muted: [], drafts: {}, emoji: [], verified: [], folders: [] };

/** How many emoji are remembered. */
const EMOJI = 24;

export type Entry = Person | Group;

export const isGroup = (entry: Entry): entry is Group => 'members' in entry;

export const keyOf = (entry: Entry) => (isGroup(entry) ? groupKey(entry.id) : entry.id);

export const pageOf = (entry: Entry): Page =>
  isGroup(entry) ? { kind: 'group', group: entry.id } : { kind: 'chat', contact: entry.id };

/** Names the conversation that a page shows. */
export const keyOfPage = (page: Page | undefined) =>
  page?.kind === 'chat' ? page.contact : page?.kind === 'group' ? groupKey(page.group) : null;

const time = (entry: Entry) => entry.last?.at ?? entry.addedAt;

/** Pinned conversations in the order in which they were pinned, then the latest first. */
export function inOrder<T extends Entry>(entries: T[], pinned: string[]): T[] {
  const rank = (entry: T) => {
    const index = pinned.indexOf(keyOf(entry));
    return index < 0 ? pinned.length : index;
  };
  return [...entries].sort((a, b) => rank(a) - rank(b) || time(b) - time(a));
}

/** Everybody in the list. Blocked people are in the settings, invitations stand apart. */
export function conversations(overview: Overview | null, pinned: string[]): Entry[] {
  const people = (overview?.people ?? []).filter((person) => !person.blocked);
  const groups = (overview?.groups ?? []).filter((group) => group.standing !== 'invited');
  return inOrder([...people, ...groups], pinned);
}

/** The unread messages that call for attention: those of muted conversations do not. */
export const unreadTotal = (overview: Overview | null, shelf: Shelf) =>
  conversations(overview, shelf.pinned)
    .filter((entry) => !shelf.muted.includes(keyOf(entry)))
    .reduce((sum, entry) => sum + entry.unread, 0);

/** What the list of conversations is narrowed down to: a folder has its name after the colon. */
export type View = 'all' | 'online' | `folder:${string}`;

export function inView(entries: Entry[], view: View, folders: Folder[]): Entry[] {
  if (view === 'all') return entries;
  if (view === 'online') return entries.filter((entry) => !isGroup(entry) && entry.online);
  const talks = folders.find((folder) => `folder:${folder.name}` === view)?.talks ?? [];
  return entries.filter((entry) => talks.includes(keyOf(entry)));
}

/** A folder that is new begins with the conversation for which it was made. */
export function withFolder(folders: Folder[], name: string, talk: string): Folder[] {
  if (!folders.some((folder) => folder.name === name)) return [...folders, { name, talks: [talk] }];
  return folders.map((folder) => (folder.name === name ? { name, talks: toggle(folder.talks, talk) } : folder));
}

/** Adds what is missing at the end, or takes it out. */
export const toggle = (list: string[], entry: string) =>
  list.includes(entry) ? list.filter((other) => other !== entry) : [...list, entry];

export const withEmoji = (list: string[], emoji: string) =>
  [emoji, ...list.filter((other) => other !== emoji)].slice(0, EMOJI);

export function without(shelf: Shelf, talk: string): Shelf {
  const { [talk]: _, ...drafts } = shelf.drafts;
  const others = (list: string[]) => list.filter((other) => other !== talk);
  const folders = shelf.folders.map(({ name, talks }) => ({ name, talks: others(talks) }));
  return { ...shelf, pinned: others(shelf.pinned), muted: others(shelf.muted), drafts, verified: others(shelf.verified), folders };
}
