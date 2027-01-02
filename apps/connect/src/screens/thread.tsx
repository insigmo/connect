// The messages of a conversation, whoever takes part, and the field to write.

import type { ComponentChildren } from 'preact';
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks';
import type { Message, Quote } from '../backend/types';
import { loadAround, type Loaded, loadNewer, loadNewest, loadOlder, loadUnread, type Read, reload } from '../conversation';
import { dayTitle, isSameDay, messageTime, nowSeconds } from '../format';
import { errorText, t } from '../i18n';
import { type Point, useCloser } from '../menu';
import { hasKeyboard } from '../platform';
import { toggle } from '../shelf';
import { useStore, useValue } from '../store';
import type { Talk } from '../talk';
import { Icon, IconButton, Unread } from '../ui';
import { isVoice, type Sound } from '../voice';
import { CallRow } from './call';
import { Composer } from './composer';
import { soundOf } from './file';
import { FindBar } from './find';
import { canForward, ForwardDialog } from './forward';
import { answer, edit, keyOf, MessageMenu, MessageRow, RemoveDialog, transcript, quoteText } from './message';
import { picturesOf, type Shown, Viewer } from './viewer';

/** Distance in pixels from an end of the list at which more is loaded. */
const NEAR = 400;
/** Closer to the end than this, new messages keep the end visible. */
const AT_END = 60;
/** What stays visible above the first new message, in pixels. */
const ABOVE_NEWS = 56;

/** Messages of one author within so many seconds stand together. */
const TOGETHER = 300;

/** What stays in place on the screen while messages are added around it. */
type Anchor =
  | { to: 'end' }
  | { to: 'message'; id: string; top: number }
  | { to: 'found'; position: number }
  | { to: 'news' };

interface ThreadProps {
  talk: Talk;
  /** The other person, or the group. */
  name: string;
  isOnline: boolean;
  /** Messages that the user has not read. */
  unread: number;
  at: number | undefined;
  head: ComponentChildren;
  /** The message that everyone in the conversation sees pinned. */
  pinned: Quote | null;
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
  const isDragging = useValue((state) => state.isDragging);
  // Groups have no search yet.
  const isFinding = useValue((state) => state.isFinding) && !talk.isGroup;
  const [loaded, setLoaded] = useState<Loaded | null>(null);
  const [menu, setMenu] = useState<{ key: string; at: Point } | null>(null);
  const [chosen, setChosen] = useState<string[] | null>(null);
  const [forwarded, setForwarded] = useState<Message[] | null>(null);
  const [removed, setRemoved] = useState<Message[] | null>(null);
  const [shown, setShown] = useState<Shown | null>(null);
  const [query, setQuery] = useState('');
  const [highlighted, setHighlighted] = useState<number | null>(null);
  /** The first message that was new when the conversation was opened. */
  const [news, setNews] = useState<number | null>(null);
  const [isAtEnd, setAtEnd] = useState(true);

  const list = useRef<HTMLDivElement>(null);
  const log = useRef<HTMLDivElement>(null);
  const current = useRef<Loaded | null>(null);
  const anchor = useRef<Anchor>({ to: 'end' });
  /** What the user looked at last, and how the list was then. */
  const seen = useRef<{ anchor: Anchor; top: number; height: number }>({ anchor: { to: 'end' }, top: 0, height: 0 });
  const work = useRef<Promise<void>>(Promise.resolve());
  const isLoading = useRef(false);
  const readUpTo = useRef(0);
  /** Where the user came from, to go back there. */
  const jumps = useRef<number[]>([]);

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

  const showNewest = useCallback(() => {
    jumps.current = [];
    return change((read) => loadNewest(read), { to: 'end' });
  }, [change]);

  const showNews = useCallback(
    () =>
      change(
        async (read) => {
          const { loaded: found, first } = await loadUnread(read, unread);
          setNews(first);
          return found;
        },
        { to: 'news' },
      ),
    [change],
  );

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
    void (at !== undefined ? showMessage(at) : unread > 0 ? showNews() : showNewest());
  }, [at]);

  // The same message may be shown again.
  useEffect(() => {
    if (highlighted === null) return;
    const timer = setTimeout(() => setHighlighted(null), 2500);
    return () => clearTimeout(timer);
  }, [highlighted]);

  useEffect(
    () =>
      store.onConversation((changed) => {
        if (changed !== talk.key) return;
        void change((read, now) => (now ? reload(read, now) : loadNewest(read)));
      }),
    [talk.key],
  );

  const rememberPlace = () => {
    const box = list.current;
    if (box) seen.current = { anchor: findAnchor(box, current.current), top: box.scrollTop, height: box.scrollHeight };
  };

  /**
   * A picture gets its size only once it has been read, and a text its lines anew when the
   * window changes. The user has scrolled by the difference of `scrollTop`; whatever else
   * has moved goes back to its place.
   */
  const keepPlace = () => {
    const box = list.current;
    if (!box) return;
    const { anchor: last, top, height } = seen.current;
    if (box.scrollHeight !== height) {
      const row = last.to === 'message' && rowOf(box, last.id);
      if (row) box.scrollTop += row.getBoundingClientRect().top - (last.top - (box.scrollTop - top));
      else if (last.to === 'end') box.scrollTop = box.scrollHeight;
    }
    rememberPlace();
  };

  useLayoutEffect(() => {
    if (!loaded || !list.current) return;
    applyAnchor(list.current, anchor.current);
    rememberPlace();
  }, [loaded]);

  // The keyboard of a phone and a long text take room from the list. What was above
  // them stays there.
  useEffect(() => {
    const box = list.current!;
    let height = box.clientHeight;
    const observer = new ResizeObserver(() => {
      const lost = height - box.clientHeight;
      height = box.clientHeight;
      if (lost > 0) {
        box.scrollTop += lost;
        rememberPlace();
      } else keepPlace();
    });
    observer.observe(box);
    observer.observe(log.current!);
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

  // What the user has seen counts as read, while they are looking at it.
  const markRead = () => {
    const box = list.current;
    if (!box || !canRead || store.unreadIn(talk.key) === 0) return;
    if (!store.state.isVisible || !document.hasFocus() || document.hidden) return;
    const position = lastSeen(box);
    if (position <= readUpTo.current) return;
    readUpTo.current = position;
    void talk.markRead(position).catch(() => {});
  };
  useEffect(() => {
    markRead();
    addEventListener('focus', markRead);
    return () => removeEventListener('focus', markRead);
  }, [loaded, isAtEnd, unread, canRead, isVisible]);

  /** The voice messages of a conversation, each with its place among all messages. */
  const sounds = useMemo(
    () =>
      (loaded?.messages ?? []).flatMap((message, index) => {
        const voices = message.files.filter((file) => file.state === 'present' && isVoice(file.name));
        return message.deleted || message.hidden ? [] : voices.map((file) => ({ index, sound: soundOf(message, file) }));
      }),
    [loaded],
  );
  useEffect(() => {
    // Those that follow one another are heard one after the other.
    store.player.next = (key: string): Sound | null => {
      const at = sounds.findIndex(({ sound }) => sound.key === key);
      const [now, next] = [sounds[at], sounds[at + 1]];
      return now && next && next.index - now.index <= 1 ? next.sound : null;
    };
    const gone = (loaded?.messages ?? []).filter((message) => message.deleted || message.hidden);
    if (gone.some((message) => store.state.playing?.key.startsWith(`${keyOf(message)}:`))) store.player.stop();
  }, [sounds]);
  useEffect(
    () => () => {
      store.player.next = () => null;
      store.player.stop();
    },
    [],
  );

  const messages = loaded?.messages ?? [];
  const isUsable = (message: Message) => !message.deleted && !message.hidden && !message.call;
  const byKey = (key: string) => messages.find((message) => keyOf(message) === key && isUsable(message));
  const inMenu = menu && byKey(menu.key);
  const marked = messages.filter((message) => chosen?.includes(keyOf(message)) && isUsable(message));
  const last = messages.at(-1);
  const note = !loaded?.hasNewer && last?.mine && !last.deleted ? props.note?.(last) : null;
  const pictures = useMemo(() => (shown ? picturesOf(messages) : []), [shown, loaded]);

  const stopChoosing = () => setChosen(null);
  useCloser(chosen !== null, stopChoosing);
  const stopFinding = () => {
    store.set({ isFinding: false });
    setQuery('');
    setHighlighted(null);
  };

  /** The next message to answer, further up or down. */
  const stepReply = (by: -1 | 1) => {
    const all = messages.filter(isUsable);
    const { replyTo } = store.composition(talk.key);
    const index = replyTo ? all.findIndex((message) => keyOf(message) === keyOf(replyTo)) : all.length;
    const next = all[index + by];
    if (next) {
      answer(store, talk, next);
      rowOf(list.current!, keyOf(next))?.scrollIntoView({ block: 'nearest' });
    } else if (by > 0) store.compose(talk.key, { replyTo: null });
  };
  const editLast = () => {
    const own = messages.findLast((message) => message.mine && isUsable(message) && message.text);
    if (own) edit(store, talk, own);
  };

  /** Two clicks next to a text answer the message. On the text they select a word. */
  const doubleClick = (event: MouseEvent) => {
    const target = event.target as Element;
    if (props.stopped || chosen || !hasKeyboard() || target.closest('.text, button, .file, .voice')) return;
    const rows = [...list.current!.querySelectorAll<HTMLElement>('.row[data-key]')];
    const row = rows.find((entry) => {
      const { top, bottom } = entry.getBoundingClientRect();
      return event.clientY >= top && event.clientY <= bottom;
    });
    const message = row && byKey(row.dataset.key!);
    if (!message) return;
    getSelection()?.removeAllRanges();
    answer(store, talk, message);
  };

  return (
    <div
      class="chat"
      onPaste={(event) => {
        const files = [...(event.clipboardData?.files ?? [])];
        // Office programs add a picture of the text that was copied. The text is meant.
        const isText = event.clipboardData?.getData('text/plain').trim() !== '';
        if (props.stopped || files.length === 0 || isText) return;
        event.preventDefault();
        void store.paste(talk.key, files);
      }}
    >
      {chosen ? (
        <ChosenBar
          count={marked.length}
          canCopy={marked.some((message) => message.text)}
          canForward={marked.length > 0 && marked.every(canForward)}
          canRemove={!props.stopped && marked.length > 0 && marked.every((message) => message.mine)}
          onCopy={() => {
            stopChoosing();
            void store.copy(transcript(marked, name));
          }}
          onForward={() => setForwarded(marked)}
          onRemove={() => setRemoved(marked)}
          onClose={stopChoosing}
        />
      ) : isFinding ? (
        <FindBar contact={talk.key} onFound={(position) => void showMessage(position)} onQuery={setQuery} onClose={stopFinding} />
      ) : (
        props.head
      )}
      {props.pinned && (
        <div class="pinned-bar">
          <Icon name="pin" />
          <button
            type="button"
            onClick={() => {
              const position = props.pinned!.position;
              if (position === null) return;
              setAtEnd(false);
              void showMessage(position);
            }}
          >
            <strong>{t.chat.pinned}</strong>
            <span>{quoteText(props.pinned)}</span>
          </button>
          {!props.stopped && (
            <IconButton icon="close" class="plain" label={t.chat.unpin} onClick={() => void store.attempt(talk.pin(null))} />
          )}
        </div>
      )}
      <div
        class="scroll"
        ref={list}
        tabIndex={store.scrollStop}
        role="log"
        aria-label={t.chat.log(name)}
        onDblClick={doubleClick}
        onScroll={() => {
          keepPlace();
          void loadMore();
          markRead();
        }}
      >
        <div class={chosen ? 'log choosing' : 'log'} ref={log}>
          {loaded && !loaded.hasOlder && <p class="note first">{props.first}</p>}
          {messages.map((message, index) => (
            <Row
              key={keyOf(message)}
              message={message}
              previous={messages[index - 1]}
              next={messages[index + 1]}
              isNews={message.position === news}
              talk={talk}
              name={name}
              isOnline={isOnline}
              canReply={!props.stopped && !chosen}
              isHighlighted={message.position === highlighted}
              query={isFinding ? query : ''}
              isChosen={chosen && chosen.includes(keyOf(message))}
              onMenu={(point) => setMenu({ key: keyOf(message), at: point })}
              onChoose={() => setChosen((known) => toggle(known ?? [], keyOf(message)))}
              onQuote={(position) => {
                jumps.current.push(message.position);
                setAtEnd(false);
                void showMessage(position);
              }}
              onOpen={(file) => setShown({ message, file })}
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
              const back = jumps.current.pop();
              if (back !== undefined) return void showMessage(back);
              setHighlighted(null);
              void showNewest();
            }}
          />
          <Unread count={unread} />
        </div>
      )}
      {props.stopped ?? (
        <Composer
          key={talk.key}
          talk={talk}
          name={name}
          onEditLast={editLast}
          onStepReply={stepReply}
          onSent={() => {
            setNews(null);
            void showNewest();
          }}
        />
      )}
      {isDragging && !props.stopped && (
        <div class="drop">
          <p>{t.chat.drop}</p>
        </div>
      )}
      {menu && inMenu && (
        <MessageMenu
          message={inMenu}
          talk={talk}
          at={menu.at}
          canChange={!props.stopped}
          pinned={props.pinned}
          onRecipients={props.onRecipients}
          onForward={() => setForwarded([inMenu])}
          onChoose={() => setChosen([menu.key])}
          onRemove={() => setRemoved([inMenu])}
          onClose={() => setMenu(null)}
        />
      )}
      {shown && (
        <Viewer
          pictures={pictures}
          start={shown}
          onForward={
            store.state.status.phase === 'ready' && !store.state.status.locked
              ? (message) => {
                  setShown(null);
                  setForwarded([message]);
                }
              : undefined
          }
          onClose={() => setShown(null)}
        />
      )}
      {forwarded && (
        <ForwardDialog
          messages={forwarded}
          onClose={() => setForwarded(null)}
          onDone={() => {
            setForwarded(null);
            stopChoosing();
          }}
        />
      )}
      {removed && <RemoveDialog messages={removed} talk={talk} onDone={stopChoosing} onClose={() => setRemoved(null)} />}
    </div>
  );
}

interface ChosenBarProps {
  count: number;
  canCopy: boolean;
  canForward: boolean;
  canRemove: boolean;
  onCopy: () => void;
  onForward: () => void;
  onRemove: () => void;
  onClose: () => void;
}

/** Takes the place of the heading while messages are chosen. */
const ChosenBar = (props: ChosenBarProps) => (
  <div class="chead chosen-bar">
    <IconButton icon="close" label={t.chat.stopChoosing} onClick={props.onClose} />
    <p role="status">{t.chat.chosen(props.count)}</p>
    <IconButton icon="copy" label={t.chat.copyChosen} disabled={!props.canCopy} onClick={props.onCopy} />
    <IconButton icon="forward" label={t.chat.forwardChosen} disabled={!props.canForward} onClick={props.onForward} />
    <IconButton icon="trash" label={t.chat.removeChosen} disabled={!props.canRemove} onClick={props.onRemove} />
  </div>
);

interface RowProps extends Omit<Parameters<typeof MessageRow>[0], 'follows' | 'isLast'> {
  previous: Message | undefined;
  next: Message | undefined;
  isNews: boolean;
}

const follows = (message: Message, previous: Message) =>
  !previous.call &&
  !message.call &&
  previous.reactions.length === 0 &&
  previous.mine === message.mine &&
  previous.author?.id === message.author?.id &&
  message.storedAt - previous.storedAt < TOGETHER &&
  isSameDay(previous.storedAt, message.storedAt);

const Row = ({ previous, next, isNews, ...rest }: RowProps) => {
  const { storedAt, sentAt, call, mine, position } = rest.message;
  const isNewDay = !previous || !isSameDay(previous.storedAt, storedAt);
  return (
    <>
      {isNewDay && <p class="day">{dayTitle(storedAt, nowSeconds())}</p>}
      {isNews && <p class="news">{t.chat.news}</p>}
      {call ? (
        <p class={rest.isHighlighted ? 'event found' : 'event'} data-key={keyOf(rest.message)} data-position={position}>
          <CallRow call={call} mine={mine} />
          <time>{messageTime(sentAt, storedAt)}</time>
        </p>
      ) : (
        <MessageRow
          {...rest}
          follows={!isNews && previous !== undefined && follows(rest.message, previous)}
          isLast={next === undefined || !follows(next, rest.message)}
        />
      )}
    </>
  );
};

const rowOf = (box: HTMLElement, key: string) => box.querySelector<HTMLElement>(`[data-key="${CSS.escape(key)}"]`);

/** The position of the last message whose beginning can be seen. */
function lastSeen(box: HTMLElement): number {
  const bottom = box.getBoundingClientRect().bottom;
  const rows = [...box.querySelectorAll<HTMLElement>('[data-position]:not(.me)')];
  const row = rows.findLast((entry) => {
    const { top, height } = entry.getBoundingClientRect();
    return top + Math.min(height, AT_END) <= bottom;
  });
  return Number(row?.dataset.position ?? 0);
}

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
  } else if (anchor.to === 'news') {
    const line = box.querySelector('.news');
    if (line) box.scrollTop += line.getBoundingClientRect().top - box.getBoundingClientRect().top - ABOVE_NEWS;
    else box.scrollTop = box.scrollHeight;
  } else {
    box.querySelector(`[data-position="${anchor.position}"]`)?.scrollIntoView({ block: 'center' });
  }
}
