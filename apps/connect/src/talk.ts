// What the screens of a conversation need, whether it is with one person or in a group.

import type { Author, Backend, Draft, MessageRef } from './backend/types';
import type { Read } from './conversation';
import { plain } from './format';
import { t } from './i18n';

export interface Talk {
  /** Names the conversation among all others. */
  key: string;
  isGroup: boolean;
  messages: Read;
  send(draft: Draft): Promise<void>;
  edit(message: string, text: string): Promise<void>;
  remove(message: string): Promise<void>;
  react(message: MessageRef, reaction: string | null): Promise<void>;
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
  markRead: (through) => backend.markRead(contact, through),
  requestFile: (message, hash) => backend.requestFile(contact, message, hash),
});

export const groupKey = (group: string) => `group:${group}`;

export const talkIn = (backend: Backend, group: string): Talk => ({
  key: groupKey(group),
  isGroup: true,
  messages: (start, limit) => backend.groupMessages(group, start, limit),
  send: (draft) => backend.sendToGroup(group, draft),
  edit: (message, text) => backend.editInGroup(group, message, text),
  remove: (message) => backend.deleteInGroup(group, message),
  react: (message, reaction) => backend.reactInGroup(group, message.id, reaction),
  markRead: (through) => backend.markGroupRead(group, through),
  requestFile: (message, hash) => backend.requestGroupFile(group, message, hash),
});

/** A name for somebody in a group, who may not have told one. */
export const authorName = (author: Author) => plain(author.name ?? '') || t.group.someone;
