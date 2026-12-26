import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks';
import type { Message, Person } from '../backend/types';
import {
  lastReceived,
  loadAround,
  type Loaded,
  loadNewer,
  loadNewest,
  loadOlder,
  type Read,
  reload,
} from '../conversation';
import { dayTitle, isSameDay, messageTime, nowSeconds, plain } from '../format';
import { errorText, t } from '../i18n';
import { useStore, useValue } from '../store';
import { Face, IconButton } from '../ui';
import { CallRow } from './call';
import { Composer } from './composer';
import { MessageRow, MessageSheet } from './message';

/** Distance in pixels from an end of the list at which more is loaded. */
const NEAR = 400;
/** Closer to the end than this, new messages keep the end visible. */
const AT_END = 60;

/** What stays in place on the screen while messages are added around it. */
type Anchor = { to: 'end' } | { to: 'message'; id: string; top: number } | { to: 'found'; position: number };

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
  const [loaded, setLoaded] = useState<Loaded | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [highlighted, setHighlighted] = useState<number | null>(null);
  const [isAtEnd, setAtEnd] = useState(true);

  const list = useRef<HTMLDivElement>(null);
  const current = useRef<Loaded | null>(null);
  const anchor = useRef<Anchor>({ to: 'end' });
  const work = useRef<Promise<void>>(Promise.resolve());
  const isLoading = useRef(false);

  /** One read after another, each based on the result of the one before. */
  const change = useCallback(
    (step: (read: Read, loaded: Loaded | null) => Promise<Loaded>, keep?: Anchor) => {
      const read: Read = (start, limit) => store.backend.messages(contact, start, limit);
      work.current = work.current.then(async () => {
        try {
          const next = await step(read, current.current);
          anchor.current = keep ?? findAnchor(list.current, current.current);
          current.current = next;
          setLoaded(next);
        } catch (error) {
          store.toast(errorText(error));
        }
      });
      return work.current;
    },
    [contact],
  );

  const showNewest = useCallback(() => change((read) => loadNewest(read), { to: 'end' }), [change]);

  const showMessage = useCallback(
    (position: number) => {
      setHighlighted(position);
      const isLoaded = (now: Loaded | null) => now?.messages.some((message) => message.position === position);
      return change(
        async (read, now) => (now && isLoaded(now) ? { ...now } : await loadAround(read, position)),
        { to: 'found', position },
      );
    },
    [change],
  );

  useEffect(() => {
    void (at === undefined ? showNewest() : showMessage(at));
  }, [at]);

  useEffect(
    () =>
      store.onConversation((changed) => {
        if (changed !== contact) return;
        void change((read, now) => (now ? reload(read, now) : loadNewest(read)));
      }),
    [contact],
  );

  useLayoutEffect(() => {
    if (loaded && list.current) applyAnchor(list.current, anchor.current);
  }, [loaded]);

  // The keyboard of a phone and a long text take room from the list. What was above
  // them stays there.
  useEffect(() => {
    const box = list.current!;
    let height = box.clientHeight;
    const observer = new ResizeObserver(() => {
      const lost = height - box.clientHeight;
      height = box.clientHeight;
      if (lost > 0) box.scrollTop += lost;
    });
    observer.observe(box);
    return () => observer.disconnect();
  }, []);

  const loadMore = async () => {
    const box = list.current;
    const now = current.current;
    if (!box || !now || isLoading.current) return;
    const fromEnd = box.scrollHeight - box.clientHeight - box.scrollTop;
    setAtEnd(fromEnd < AT_END && !now.hasNewer);
    const older = now.hasOlder && box.scrollTop < NEAR;
    const newer = now.hasNewer && fromEnd < NEAR;
    if (!older && !newer) return;
    isLoading.current = true;
    await change((read, latest) => (older ? loadOlder : loadNewer)(read, latest ?? now));
    isLoading.current = false;
  };

  // What is at the end of the visible window counts as read while the user is
  // looking at it.
  const markRead = () => {
    const last = lastReceived(current.current?.messages ?? []);
    const box = list.current;
    if (!last || !box || current.current?.hasNewer || isLocked) return;
    const isSeen = box.scrollHeight - box.clientHeight - box.scrollTop < AT_END;
    const unread = store.person(contact)?.unread ?? 0;
    if (unread > 0 && isSeen && document.hasFocus() && !document.hidden) {
      void store.backend.markRead(contact, last.position).catch(() => {});
    }
  };
  useEffect(() => {
    markRead();
    addEventListener('focus', markRead);
    return () => removeEventListener('focus', markRead);
  }, [loaded, isAtEnd, person.unread, isLocked]);

  const messages = loaded?.messages ?? [];
  const chosen = messages.find((message) => message.id === selected && !message.deleted);
  const last = messages.at(-1);
  const isWaiting = !loaded?.hasNewer && last?.mine && !last.deleted && last.delivery === 'waiting' && !person.online;

  return (
    <div class="chat">
      <Head person={person} />
      <div
        class="scroll"
        ref={list}
        tabIndex={0}
        role="log"
        aria-label={t.chat.log(name)}
        onScroll={() => {
          void loadMore();
          markRead();
        }}
      >
        <div class="log">
          {loaded && !loaded.hasOlder && <p class="note first">{t.chat.first}</p>}
          {messages.map((message, index) => (
            <Row
              key={(message.mine ? 'm' : 't') + message.id}
              message={message}
              previous={messages[index - 1]}
              person={person}
              isHighlighted={message.position === highlighted}
              onSelect={() => setSelected(message.id)}
              onQuote={(position) => void showMessage(position)}
            />
          ))}
          {isWaiting && <p class="note">{t.chat.waitNote(name)}</p>}
        </div>
      </div>
      {!isAtEnd && (
        <div class="to-newest">
          <IconButton
            icon="down"
            class=""
            label={t.chat.toNewest}
            onClick={() => {
              setHighlighted(null);
              void showNewest();
            }}
          />
        </div>
      )}
      {person.blocked ? (
        <div class="stopped">
          <p>{t.chat.blocked}</p>
          <button type="button" class="link" onClick={() => void store.attempt(store.backend.unblockContact(contact))}>
            {t.chat.unblock}
          </button>
        </div>
      ) : isLocked ? (
        <div class="stopped">
          <p>{t.chat.locked}</p>
        </div>
      ) : (
        <Composer key={contact} contact={contact} name={name} onSent={() => void showNewest()} />
      )}
      {chosen && (
        <MessageSheet
          message={chosen}
          person={person}
          canChange={!person.blocked && !isLocked}
          onClose={() => setSelected(null)}
        />
      )}
    </div>
  );
}

function Head({ person }: { person: Person }) {
  const store = useStore();
  const heading = useRef<HTMLHeadingElement>(null);
  const name = plain(person.name);
  const canCall = useValue((state) => state.calls !== 'unavailable') && !person.blocked;
  useEffect(() => heading.current?.focus({ preventScroll: true }), [person.id]);
  return (
    <div class="chead">
      <IconButton icon="back" class="plain back" label={t.common.back} onClick={() => store.back()} />
      <Face id={person.id} name={name} />
      <div class="who">
        <h1 ref={heading} tabIndex={-1}>
          <button
            type="button"
            title={t.chat.person(name)}
            onClick={() => store.push({ kind: 'person', contact: person.id })}
          >
            <bdi>{name}</bdi>
          </button>
        </h1>
        <p class={person.online ? 'on' : ''} role="status">
          {person.online ? t.people.online : t.people.offline}
        </p>
      </div>
      <IconButton icon="search" label={t.chat.search} onClick={() => store.push({ kind: 'search', contact: person.id })} />
      <IconButton
        icon="video"
        label={t.chat.video}
        disabled={person.blocked}
        onClick={() => void store.startCall(person.id, true)}
      />
      <IconButton
        icon="phone"
        class={canCall && person.online ? 'go' : 'off'}
        label={t.chat.call}
        disabled={person.blocked}
        onClick={() => void store.startCall(person.id, false)}
      />
    </div>
  );
}

interface RowProps {
  message: Message;
  previous: Message | undefined;
  person: Person;
  isHighlighted: boolean;
  onSelect: () => void;
  onQuote: (position: number) => void;
}

const Row = ({ previous, ...rest }: RowProps) => {
  const { storedAt, sentAt, call, mine, id, position } = rest.message;
  const isNewDay = !previous || !isSameDay(previous.storedAt, storedAt);
  return (
    <>
      {isNewDay && <p class="day">{dayTitle(storedAt, nowSeconds())}</p>}
      {call ? (
        <p class={rest.isHighlighted ? 'event found' : 'event'} data-key={(mine ? 'm' : 't') + id} data-position={position}>
          <CallRow call={call} mine={mine} />
          <time>{messageTime(sentAt, storedAt)}</time>
        </p>
      ) : (
        <MessageRow {...rest} />
      )}
    </>
  );
};

const rowOf = (box: HTMLElement, key: string) => box.querySelector<HTMLElement>(`[data-key="${CSS.escape(key)}"]`);

function findAnchor(box: HTMLElement | null, loaded: Loaded | null): Anchor {
  if (!box || !loaded) return { to: 'end' };
  if (!loaded.hasNewer && box.scrollHeight - box.clientHeight - box.scrollTop < AT_END) return { to: 'end' };
  const top = box.getBoundingClientRect().top;
  for (const row of box.querySelectorAll<HTMLElement>('[data-key]')) {
    const place = row.getBoundingClientRect();
    if (place.bottom > top) return { to: 'message', id: row.dataset.key!, top: place.top };
  }
  return { to: 'end' };
}

function applyAnchor(box: HTMLElement, anchor: Anchor) {
  if (anchor.to === 'end') {
    box.scrollTop = box.scrollHeight;
  } else if (anchor.to === 'message') {
    const row = rowOf(box, anchor.id);
    if (row) box.scrollTop += row.getBoundingClientRect().top - anchor.top;
  } else {
    box.querySelector(`[data-position="${anchor.position}"]`)?.scrollIntoView({ block: 'center' });
  }
}
