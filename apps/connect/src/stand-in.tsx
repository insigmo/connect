// A small stand-in for the Rust side, on top of which the tests draw the real screens.

import { render } from 'preact';
import { act } from 'preact/test-utils';
import { afterEach } from 'vitest';
import { App } from './app';
import type { AppEvent, Backend, Call, Message, Overview, Person } from './backend/types';
import { setStore, Store } from './store';

export const person: Person = {
  id: 'ab'.repeat(32),
  name: 'Марина',
  blocked: false,
  quantumSafe: false,
  online: false,
  seenAt: null,
  unread: 0,
  addedAt: 1,
  photo: null,
  about: '',
  pinned: null,
  last: null,
};
export const message: Message = {
  id: '01',
  mine: false,
  position: 1,
  text: 'Привет',
  sentAt: 1000,
  storedAt: 1000,
  edited: false,
  deleted: false,
  delivery: 'delivered',
  replyTo: null,
  reactions: [],
  files: [],
  call: null,
};
export const call: Call = {
  id: '0a'.repeat(16),
  contact: person.id,
  outgoing: false,
  video: true,
  phase: 'incoming',
  end: null,
  own: { muted: false, camera: false },
  peer: { muted: false, camera: true },
  canVideo: true,
  direct: null,
  interrupted: false,
  recording: false,
  peerRecording: false,
  canRecord: true,
  answeredAt: null,
};

export function standIn(overview: Partial<Overview>, messages: Message[] = [], change: Partial<Backend> = {}) {
  const calls: unknown[][] = [];
  let handler: (event: AppEvent) => void = () => {};
  const known: Partial<Backend> = {
    listen: async (given) => void (handler = given),
    status: async () => ({ phase: 'ready', locked: false }),
    settings: async () => ({ id: 'cd'.repeat(32), name: 'Ира', downloadLimit: 0, notices: 'full', privacy: { readReceipts: true, typing: true }, protection: { password: false, panic: false }, version: '1', publicRelays: true, photo: null, about: '' }),
    network: async () => 'reachable',
    overview: async () => ({ people: [], requests: [], followed: [], groups: [], ...overview }),
    messages: async () => messages,
    groupMessages: async () => messages,
    groupRecipients: async () => [],
    groupGaps: async () => [],
    takeOpenedInvite: async () => null,
    takeOpenedTalk: async () => null,
    noticeAccess: async () => ({ allowed: true, awake: true }),
    pictureUrl: (id) => `picture:${id}`,
    shelf: async () => ({ pinned: [], muted: [], drafts: {}, emoji: [], verified: [], folders: [] }),
    calls: async () => 'available',
    scheduled: async () => [],
    stickers: async () => [],
    call: async () => null,
    callQuality: async () => ({ height: 720, delay: 126 }),
    callHistory: async () => [],
    canRecord: async () => false,
    isPhone: () => false,
    backup: async () => ({ available: true, hasPhrase: false, folder: null, last: null }),
    outgoingMove: async () => null,
    arrival: async () => null,
    ...change,
  };
  const backend = new Proxy(known, {
    get: (target, name: keyof Backend) => (...args: unknown[]) => {
      calls.push([name, ...args]);
      const found = target[name] as ((...args: unknown[]) => unknown) | undefined;
      return found ? found(...args) : Promise.resolve();
    },
  }) as Backend;
  const sent = (name: keyof Backend) => calls.filter((call) => call[0] === name).map((call) => call.slice(1));
  return { backend, sent, emit: (event: AppEvent) => act(async () => handler(event)) };
}

export let place: HTMLElement;

export async function show(backend: Backend) {
  // The test page has no dialogs.
  HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
    this.setAttribute('open', '');
  };
  place = document.createElement('div');
  document.body.append(place);
  const store = new Store(backend);
  setStore(store);
  await act(async () => {
    render(<App />, place);
    await store.start();
  });
  return store;
}

afterEach(() => {
  // A test of a plain function has drawn nothing.
  if (place) render(null, place);
  place?.remove();
  localStorage.clear();
});

export const settle = () => act(async () => void (await new Promise((resolve) => setTimeout(resolve, 0))));

export function button(name: string | RegExp) {
  const all = [...document.querySelectorAll('button')];
  const nameOf = (entry: HTMLElement) => entry.getAttribute('aria-label') ?? entry.textContent?.trim() ?? '';
  const found = all.filter((entry) => (typeof name === 'string' ? nameOf(entry) === name : name.test(nameOf(entry))));
  if (found.length !== 1) throw new Error(`${found.length} buttons named ${name}: ${all.map(nameOf).join(' | ')}`);
  return found[0]!;
}

export async function press(name: string | RegExp) {
  await act(async () => button(name).click());
  await settle();
}

export async function write(field: string, value: string) {
  const input = document.querySelector<HTMLInputElement>(field)!;
  await act(async () => {
    input.value = value;
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}
