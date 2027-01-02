// Passing messages on to other conversations.

import { useState } from 'preact/hooks';
import type { Backend, Message } from '../backend/types';
import { plain } from '../format';
import { t } from '../i18n';
import { conversations, type Entry, isGroup, keyOf, pageOf, toggle } from '../shelf';
import { useStore, useValue } from '../store';
import { type Talk, talkOf } from '../talk';
import { Dialog, Face, Icon } from '../ui';
import { groupName } from './groups';
import { SearchField } from './people';

/** Whether there is anything to pass on. A file has to be on this device. */
export const canForward = ({ text, files, call, deleted, hidden }: Message) =>
  !call && !deleted && !hidden && (text !== '' || files.some((file) => file.state === 'present'));

async function pass(backend: Backend, messages: Message[], talk: Talk) {
  for (const { text, files } of messages) {
    const tokens: string[] = [];
    try {
      for (const { hash, name, state } of files) {
        if (state === 'present') tokens.push((await backend.pickStored(hash, name)).token);
      }
      await talk.send({ text, files: tokens, replyTo: null });
    } catch (error) {
      void backend.forgetFiles(tokens).catch(() => {});
      throw error;
    }
  }
}

const nameOf = (entry: Entry) => (isGroup(entry) ? groupName(entry) : plain(entry.name));

interface ForwardProps {
  /** In the order in which they were written. */
  messages: Message[];
  onClose: () => void;
  onDone: () => void;
}

export function ForwardDialog({ messages, onClose, onDone }: ForwardProps) {
  const store = useStore();
  const { backend } = store;
  const overview = useValue((state) => state.overview);
  const pinned = useValue((state) => state.shelf.pinned);
  const [query, setQuery] = useState('');
  const [chosen, setChosen] = useState<string[]>([]);
  const [isRunning, setRunning] = useState(false);
  const all = conversations(overview, pinned).filter((entry) => !isGroup(entry) || entry.standing === 'joined');
  const wanted = query.trim().toLocaleLowerCase(t.locale);
  const shown = all.filter((entry) => nameOf(entry).toLocaleLowerCase(t.locale).includes(wanted));

  const isMissing = messages.some(({ files }) => files.some((file) => file.state !== 'present'));

  const send = async () => {
    setRunning(true);
    for (const key of chosen) {
      if (!(await store.attempt(pass(backend, messages, talkOf(backend, key))))) return setRunning(false);
    }
    onDone();
    const [first, ...others] = all.filter((entry) => chosen.includes(keyOf(entry)));
    if (first && others.length === 0) store.open(pageOf(first));
    store.toast(t.forward.done(chosen.length));
  };
  return (
    <Dialog title={t.forward.title(messages.length)} onClose={onClose}>
      {all.length > 6 && <SearchField label={t.people.contacts} value={query} onChange={setQuery} />}
      <ul class="choose">
        {shown.map((entry) => {
          const key = keyOf(entry);
          return (
            <li key={key}>
              <label>
                <Face id={entry.id} name={nameOf(entry)} />
                <span>
                  <bdi>{nameOf(entry)}</bdi>
                  {isGroup(entry) && !entry.saved && <small>{t.group.count(entry.members.length)}</small>}
                </span>
                <input type="checkbox" checked={chosen.includes(key)} onChange={() => setChosen(toggle(chosen, key))} />
              </label>
            </li>
          );
        })}
      </ul>
      {shown.length === 0 && <p class="hint">{t.search.nothing}</p>}
      <div class="last-row">
        <p class="hint">
          {t.forward.text}
          {isMissing && ` ${t.forward.missing}`}
        </p>
        <button type="button" class="big go" disabled={chosen.length === 0 || isRunning} onClick={() => void send()}>
          <Icon name="forward" />
          {t.forward.send}
        </button>
      </div>
    </Dialog>
  );
}
