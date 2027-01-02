import { useEffect, useMemo, useRef } from 'preact/hooks';
import type { Message, Person } from '../backend/types';
import { nowSeconds, plain, presence } from '../format';
import { t } from '../i18n';
import { hasKeyboard } from '../platform';
import { useStore, useValue } from '../store';
import { talkWith } from '../talk';
import { Face, IconButton } from '../ui';
import { Thread } from './thread';

export function Chat({ contact, at }: { contact: string; at?: number | undefined }) {
  const store = useStore();
  const person = useValue((state) => state.overview?.people.find((entry) => entry.id === contact));
  // The contact may be removed while the conversation is open.
  useEffect(() => {
    if (!person) store.closePages();
  }, [!person]);
  return person ? <Conversation person={person} at={at} /> : null;
}

function Conversation({ person, at }: { person: Person; at: number | undefined }) {
  const store = useStore();
  const contact = person.id;
  const name = plain(person.name);
  const isLocked = useValue((state) => state.status.phase === 'ready' && state.status.locked);
  const talk = useMemo(() => talkWith(store.backend, contact), [contact]);
  // Another conversation begins without a search.
  useEffect(() => () => store.set({ isFinding: false }), []);
  const isWaiting = (last: Message) => last.delivery === 'waiting' && !person.online;
  let stopped = null;
  if (person.blocked) {
    stopped = (
      <div class="stopped">
        <p>{t.chat.blocked}</p>
        <button type="button" class="link" onClick={() => void store.attempt(store.backend.unblockContact(contact))}>
          {t.chat.unblock}
        </button>
      </div>
    );
  } else if (isLocked) {
    stopped = (
      <div class="stopped">
        <p>{t.chat.locked}</p>
      </div>
    );
  }
  return (
    <Thread
      talk={talk}
      name={name}
      isOnline={person.online}
      unread={person.unread}
      at={at}
      head={<Head person={person} />}
      pinned={person.pinned}
      first={t.chat.first}
      note={(last) => (isWaiting(last) ? t.chat.waitNote(name) : null)}
      canRead={!isLocked}
      stopped={stopped}
    />
  );
}

function Head({ person }: { person: Person }) {
  const store = useStore();
  const heading = useRef<HTMLHeadingElement>(null);
  const name = plain(person.name);
  const canCall = useValue((state) => state.calls !== 'unavailable') && !person.blocked;
  const isTyping = useValue((state) => state.typing.includes(person.id));
  const call = canCall && person.online ? 'plain ready' : 'plain';
  // On a computer the field to write has the focus, see `Composer`.
  useEffect(() => {
    if (!hasKeyboard()) heading.current?.focus({ preventScroll: true });
  }, [person.id]);
  return (
    <div class="chead">
      {store.solo === null && <IconButton icon="back" class="plain back" label={t.common.back} onClick={() => store.back()} />}
      <div class="whom">
        <Face id={person.id} name={name} />
        <div class="who">
          <h1 ref={heading} tabIndex={-1}>
            {store.solo === null ? (
              <button
                type="button"
                title={t.chat.person(name)}
                onClick={() => store.push({ kind: 'person', contact: person.id })}
              >
                <bdi>{name}</bdi>
              </button>
            ) : (
              <bdi>{name}</bdi>
            )}
          </h1>
          {isTyping ? (
            <p class="typing" role="status">
              {t.people.typing}
            </p>
          ) : (
            <p class={person.online ? 'on' : ''} role="status">
              {presence(person, nowSeconds())}
            </p>
          )}
        </div>
      </div>
      <IconButton icon="search" class="plain find" label={t.chat.search} onClick={() => store.set({ isFinding: true })} />
      {/* A call is shown by the main window, so it begins there. */}
      {store.solo === null && (
        <>
          <IconButton
            icon="video"
            class={call}
            label={t.chat.video}
            disabled={person.blocked}
            onClick={() => void store.startCall(person.id, true)}
          />
          <IconButton
            icon="phone"
            class={call}
            label={t.chat.call}
            disabled={person.blocked}
            onClick={() => void store.startCall(person.id, false)}
          />
        </>
      )}
    </div>
  );
}
