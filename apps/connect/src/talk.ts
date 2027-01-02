// What the screens of a conversation need, whether it is with one person or in a group.

import type { Author, Backend, Draft, MessageRef } from './backend/types';
import type { Read } from './conversation';
import { plain } from './format';
import { t } from './i18n';

export interface Talk {
  /** Names the conversation among all others. */
  key: string;
  isGroup: boolean;
  /** The channel of a group that is shown alone. */
  channel?: string | null;
  messages: Read;
  send(draft: Draft): Promise<void>;
  edit(message: string, text: string): Promise<void>;
  remove(message: string): Promise<void>;
  react(message: MessageRef, reaction: string | null): Promise<void>;
  /** Pins a message for everyone in the conversation, or takes the pin away. */
  pin(message: MessageRef | null): Promise<void>;
  markRead(through: number): Promise<void>;
  requestFile(message: string, hash: string): Promise<void>;
}

export const talkWith = (backend: Backend, contact: string): Talk => ({
  key: contact,
  isGroup: false,
  messages: (start, limit) => backend.messages(contact, start, limit),
  send: (draft) => backend.send(contact, draft),
  edit: (message, text) => backend.edit(contact, message, text),
  remove: (message) => backend.remove(contact, message),
  react: (message, reaction) => backend.react(contact, message, reaction),
  pin: (message) => backend.pinMessage(contact, message),
  markRead: (through) => backend.markRead(contact, through),
  requestFile: (message, hash) => backend.requestFile(contact, message, hash),
});

const GROUP = 'group:';

export const groupKey = (group: string) => GROUP + group;

/** With a channel named: what was written in it, and what is written goes there. */
export const talkIn = (backend: Backend, group: string, channel: string | null = null): Talk => ({
  key: groupKey(group),
  isGroup: true,
  channel,
  messages: (start, limit) => backend.groupMessages(group, start, limit, channel),
  send: (draft) => backend.sendToGroup(group, channel ? { ...draft, channel } : draft),
  edit: (message, text) => backend.editInGroup(group, message, text),
  remove: (message) => backend.deleteInGroup(group, message),
  react: (message, reaction) => backend.reactInGroup(group, message.id, reaction),
  pin: (message) => backend.pinInGroup(group, message?.id ?? null),
  // A channel shows a part: the rest stays unread.
  markRead: (through) => (channel ? Promise.resolve() : backend.markGroupRead(group, through)),
  requestFile: (message, hash) => backend.requestGroupFile(group, message, hash),
});

/** The conversation that a key names. */
export const talkOf = (backend: Backend, key: string): Talk =>
  key.startsWith(GROUP) ? talkIn(backend, key.slice(GROUP.length)) : talkWith(backend, key);

/** A name for somebody in a group, who may not have told one. */
export const authorName = (author: Author) => plain(author.name ?? '') || t.group.someone;
