// The messages of a conversation, whoever takes part, and the field to write.

import type { ComponentChildren } from 'preact';
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks';
import type { Message } from '../backend/types';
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
import { dayTitle, isSameDay, messageTime, nowSeconds } from '../format';
import { errorText, t } from '../i18n';
import { useStore, useValue } from '../store';
import type { Talk } from '../talk';
import { IconButton, Unread } from '../ui';
import { CallRow } from './call';
import { Composer } from './composer';
import { MessageRow, MessageSheet } from './message';

/** Distance in pixels from an end of the list at which more is loaded. */
const NEAR = 400;
/** Closer to the end than this, new messages keep the end visible. */
const AT_END = 60;

/** Messages of one author within so many seconds stand together. */
const TOGETHER = 300;

/** What stays in place on the screen while messages are added around it. */
type Anchor = { to: 'end' } | { to: 'message'; id: string; top: number } | { to: 'found'; position: number };

interface ThreadProps {
  talk: Talk;
  /** The other person, or the group. */
  name: string;
  isOnline: boolean;
  /** Messages that the user has not read. */
  unread: number;
  at: number | undefined;
  head: ComponentChildren;
  /** Stands above the first message. */
  first: string;
  /** Stands below the last message. */
  note?: ((last: Message) => string | null) | undefined;
  /** Takes the place of the field to write. */
  stopped: ComponentChildren;
  /** Whether a look at the messages counts as reading them. */
  canRead: boolean;
  onRecipients?: ((message: Message) => void) | undefined;
}

export function Thread(props: ThreadProps) {
  const { talk, name, isOnline, unread, at, canRead } = props;
  const store = useStore();
  const isVisible = useValue((state) => state.isVisible);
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
      work.current = work.current.then(async () => {
        try {
          const next = await step(talk.messages, current.current);
          anchor.current = keep ?? findAnchor(list.current, current.current);
          current.current = next;
          setLoaded(next);
        } catch (error) {
          store.toast(errorText(error));
        }
      });
      return work.current;
    },
    [talk.key],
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
        if (changed !== talk.key) return;
        void change((read, now) => (now ? reload(read, now) : loadNewest(read)));
      }),
    [talk.key],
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
    if (!last || !box || current.current?.hasNewer || !canRead || !store.state.isVisible) return;
    const isSeen = box.scrollHeight - box.clientHeight - box.scrollTop < AT_END;
    if (store.unreadIn(talk.key) > 0 && isSeen && document.hasFocus() && !document.hidden) {
      void talk.markRead(last.position).catch(() => {});
    }
  };
  useEffect(() => {
    markRead();
    addEventListener('focus', markRead);
    return () => removeEventListener('focus', markRead);
  }, [loaded, isAtEnd, unread, canRead, isVisible]);

  const messages = loaded?.messages ?? [];
  const chosen = messages.find((message) => message.id === selected && !message.deleted && !message.hidden);
  const last = messages.at(-1);
  const note = !loaded?.hasNewer && last?.mine && !last.deleted ? props.note?.(last) : null;

  return (
    <div class="chat">
      {props.head}
      <div
        class="scroll"
        ref={list}
        tabIndex={store.scrollStop}
        role="log"
        aria-label={t.chat.log(name)}
        onScroll={() => {
          void loadMore();
          markRead();
        }}
      >
        <div class="log">
          {loaded && !loaded.hasOlder && <p class="note first">{props.first}</p>}
          {messages.map((message, index) => (
            <Row
              key={(message.mine ? 'm' : 't') + message.id}
              message={message}
              previous={messages[index - 1]}
              talk={talk}
              name={name}
              isOnline={isOnline}
              canReply={!props.stopped}
              isHighlighted={message.position === highlighted}
              onSelect={() => setSelected(message.id)}
              onQuote={(position) => void showMessage(position)}
            />
          ))}
          {note && <p class="note">{note}</p>}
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
          <Unread count={unread} />
        </div>
      )}
      {props.stopped ?? <Composer key={talk.key} talk={talk} name={name} onSent={() => void showNewest()} />}
      {chosen && (
        <MessageSheet
          message={chosen}
          talk={talk}
          canChange={!props.stopped}
          onRecipients={props.onRecipients}
          onClose={() => setSelected(null)}
        />
      )}
    </div>
  );
}

interface RowProps {
  message: Message;
  previous: Message | undefined;
  talk: Talk;
  name: string;
  isOnline: boolean;
  canReply: boolean;
  isHighlighted: boolean;
  onSelect: () => void;
  onQuote: (position: number) => void;
}

const follows = (message: Message, previous: Message) =>
  !previous.call &&
  previous.reactions.length === 0 &&
  previous.mine === message.mine &&
  previous.author?.id === message.author?.id &&
  message.storedAt - previous.storedAt < TOGETHER;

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
        <MessageRow {...rest} follows={!isNewDay && follows(rest.message, previous)} />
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
