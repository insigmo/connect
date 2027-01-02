// Keys that work wherever the user is. The page of the settings lists them.

import { useEffect } from 'preact/hooks';
import { conversations, keyOf, keyOfPage, pageOf } from './shelf';
import { ACTIONS, chordOf } from './shortcuts';
import { type Store, useStore } from './store';

const isTyping = (target: EventTarget | null) =>
  target instanceof HTMLElement && (target.matches('input, textarea, select') || target.isContentEditable);

/** Opens the conversation `by` places further down in the list. */
function step(store: Store, by: number) {
  const { overview, shelf, pages } = store.state;
  const entries = conversations(overview, shelf.pinned);
  if (entries.length === 0) return;
  const index = entries.findIndex((entry) => keyOf(entry) === keyOfPage(pages[0]));
  const next = index < 0 ? (by > 0 ? 0 : entries.length - 1) : (index + by + entries.length) % entries.length;
  store.open(pageOf(entries[next]!));
}

function focusSearch(store: Store) {
  if (store.state.tab !== 'people') store.set({ tab: 'people' });
  // In a narrow window the list is behind the page.
  if (!matchMedia('(min-width: 820px)').matches) store.closePages();
  setTimeout(() => document.querySelector<HTMLInputElement>('.side .finder input')?.focus());
}

/** Returns whether the key means something here. */
function press(store: Store, event: KeyboardEvent): boolean {
  const { key, altKey, shiftKey } = event;
  const isCommand = event.ctrlKey || event.metaKey;
  if (key === 'Escape') return store.closeLast();
  // The combinations that the user can choose come first.
  const chord = chordOf(event);
  const action = chord && ACTIONS.find((one) => store.state.shortcuts[one] === chord);
  // A window of one conversation has no list to move in.
  if (store.solo !== null && action !== 'lock' && event.code !== 'KeyF') return false;
  if (action === 'next' || action === 'previous') {
    step(store, action === 'next' ? 1 : -1);
    return true;
  }
  if (action === 'search') {
    focusSearch(store);
    return true;
  }
  if (action === 'lock' && store.state.settings?.protection.password) {
    void store.lock();
    return true;
  }
  if (!isCommand || altKey) return false;
  if (key === 'Tab' || key === 'PageDown' || key === 'PageUp') {
    step(store, key === 'PageUp' || shiftKey ? -1 : 1);
    return true;
  }
  if (event.code === 'KeyF' && store.state.pages.at(-1)?.kind === 'chat') {
    store.set({ isFinding: true });
    return true;
  }
  if (event.code === 'KeyF') {
    focusSearch(store);
    return true;
  }
  const number = /^Digit([1-9])$/.exec(event.code)?.[1];
  const entry = number && conversations(store.state.overview, store.state.shelf.pinned)[Number(number) - 1];
  if (!entry) return false;
  store.open(pageOf(entry));
  return true;
}

export function useKeys() {
  const store = useStore();
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      // A dialog has keys of its own, and the input method comes before everything.
      if (event.defaultPrevented || event.isComposing || document.querySelector('dialog[open]')) return;
      if (press(store, event)) return event.preventDefault();
      // Whoever begins to write means the open conversation.
      const isLetter = event.key.length === 1 && event.key !== ' ' && !event.ctrlKey && !event.metaKey && !event.altKey;
      if (isLetter && !isTyping(event.target)) document.querySelector<HTMLElement>('.compose textarea')?.focus();
    };
    addEventListener('keydown', onKey);
    return () => removeEventListener('keydown', onKey);
  }, [store]);
}
