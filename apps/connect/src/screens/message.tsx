import type { ComponentChildren } from 'preact';
import { useState } from 'preact/hooks';
import type { Message, MessageFile, Quote } from '../backend/types';
import { clock, messageTime, plain } from '../format';
import { t } from '../i18n';
import { useHold } from '../hold';
import { marked, type Piece, split, unstyled } from '../links';
import { DIGITS, readPoll, summary } from '../poll';
import { Menu, MenuItem, type Point, pointOf } from '../menu';
import { emptyComposition, type Store, useStore } from '../store';
import { authorName, type Talk } from '../talk';
import { Confirm, DeliveryMark, Dialog, Face, Icon, IconButton, Name } from '../ui';
import { isVoice } from '../voice';
import { Files, isPicture, useSaveFile, isSticker } from './file';
import { canForward } from './forward';
import { PollView } from './poll';

const REACTIONS = ['👍', '❤️', '😂', '😮', '😢', '🙏'];
/** What two quick taps give. */
const QUICK = REACTIONS[0]!;

interface MessageRowProps {
  message: Message;
  talk: Talk;
  /** The other person. In a group every message names its author. */
  name: string;
  isOnline: boolean;
  /** Whether a swipe begins an answer. */
  canReply: boolean;
  /** Stands right below another message of the same author. */
  follows: boolean;
  /** No other message of the same author stands right below. */
  isLast: boolean;
  isHighlighted: boolean;
  /** Words to mark in the text. */
  query: string;
  /** Nothing while the user is not choosing messages. */
  isChosen: boolean | null;
  onMenu: (at: Point) => void;
  onChoose: () => void;
  onQuote: (position: number) => void;
  onOpen: (file: MessageFile) => void;
}

export function MessageRow(props: MessageRowProps) {
  const { message, talk, name, isOnline, canReply, follows, isLast, isHighlighted, query, isChosen } = props;
  const { onMenu, onChoose, onQuote, onOpen } = props;
  const store = useStore();
  const { mine, deleted, hidden, delivery, text, files, reactions, replyTo } = message;
  // What the rules hold back can be looked at all the same.
  const [isShown, setShown] = useState(false);
  const held = !deleted && !hidden && !isShown ? message.withheld : null;
  const poll = deleted || hidden ? null : readPoll(text);
  // Votes are counted in the poll itself.
  const others = poll ? reactions.filter((entry) => !DIGITS.includes(entry.reaction)) : reactions;
  const hold = useHold(onMenu, {
    onSwipe: canReply ? () => answer(store, talk, message) : undefined,
    // It would take the place of the vote.
    onDoubleTap: canReply && !poll ? () => react(store, talk, message, QUICK) : undefined,
  });
  // Nobody else may be in the group yet.
  const isWaiting = mine && !deleted && delivery === 'waiting' && message.recipients !== 0;
  const sender = message.author ? authorName(message.author) : plain(name);
  const author = mine ? t.chat.fromMe : t.chat.from(sender);
  const place = { 'data-key': keyOf(message), 'data-position': message.position };
  const face = talk.isGroup && !mine && isLast && message.author && <AuthorFace id={message.author.id} name={sender} talk={talk} />;
  if (deleted || hidden || held) {
    return (
      <div class={mine ? 'row me' : talk.isGroup ? 'row by' : 'row'} {...place}>
        {face}
        <p class="m gone">
          <span class="vh">{author} </span>
          {hidden ? t.group.hidden : held ? t.rules.held[held] : t.chat.deleted}{' '}
          {held && (
            <button type="button" class="link" onClick={() => setShown(true)}>
              {t.rules.show}
            </button>
          )}
        </p>
      </div>
    );
  }
  // The time then stands on the picture.
  const isBare = !text && files.length > 0 && files.every((file) => file.state === 'present' && isPicture(file.name));
  const classes = ['row', mine && 'me', talk.isGroup && !mine && 'by', follows && 'follows', isHighlighted && 'found'];
  const isAlone = isBare && files.length === 1 && isSticker(files[0]!.name);
  const bubble = ['m', isWaiting && 'wait', isBare && 'bare', isAlone && 'sticker'];
  return (
    <div class={classes.filter(Boolean).join(' ')} {...place} onContextMenu={(event) => openMenu(event, onMenu)}>
      {face}
      <span class="answer-sign" aria-hidden="true">
        <Icon name="reply" />
      </span>
      <div class={bubble.filter(Boolean).join(' ')} {...hold}>
        {talk.isGroup && !mine ? (
          <p class={follows ? 'author vh' : 'author'}>
            <bdi>{sender}</bdi>
          </p>
        ) : (
          <span class="vh">{author} </span>
        )}
        {message.channel && !talk.channel && (
          <p class="channel">
            <bdi>#{plain(message.channel)}</bdi>
          </p>
        )}
        {replyTo && (
          <button
            type="button"
            class="quote"
            title={t.chat.quoteJump}
            disabled={replyTo.position === null}
            onClick={() => replyTo.position !== null && onQuote(replyTo.position)}
          >
            <strong>{replyTo.mine ? t.chat.me : <Name>{replyTo.author ? authorName(replyTo.author) : talk.isGroup ? '' : name}</Name>}</strong>
            <span>{quoteText(replyTo)}</span>
          </button>
        )}
        <Files message={message} talk={talk} onOpen={onOpen} />
        {poll ? (
          <PollView poll={poll} message={message} onVote={canReply ? (reaction) => react(store, talk, message, reaction) : undefined} />
        ) : (
          text && <TextView text={text} query={query} />
        )}
        <Footer message={message} isWaiting={isWaiting} isOnline={isOnline} />
      </div>
      <IconButton
        icon="more"
        class="plain more"
        label={t.chat.actions}
        onClick={(event: MouseEvent) => onMenu(pointOf(event))}
      />
      {others.length > 0 && (
        <p class="reactions">
          {others.map(({ mine: isMine, reaction, author: from }) => {
            const shown = plain(reaction);
            const label = isMine
              ? t.chat.myReaction(shown)
              : from
                ? t.group.reactionOf(authorName(from), shown)
                : t.chat.theirReaction(shown);
            return (
              <span key={from?.id ?? String(isMine)} role="img" aria-label={label} title={from ? label : undefined}>
                {shown}
              </span>
            );
          })}
        </p>
      )}
      {isChosen !== null && (
        <button type="button" class="pick" role="checkbox" aria-checked={isChosen} aria-label={t.chat.chooseThis} onClick={onChoose}>
          <Icon name="check" />
        </button>
      )}
    </div>
  );
}

/** Names a message within its conversation. */
export const keyOf = ({ mine, id }: { mine: boolean; id: string }) => (mine ? 'm' : 't') + id;

/** Leads to the person, or to the list of members if they are no contact. */
function AuthorFace({ id, name, talk }: { id: string; name: string; talk: Talk }) {
  const store = useStore();
  const open = () =>
    store.push(store.person(id) ? { kind: 'person', contact: id } : { kind: 'groupInfo', group: talk.key.replace('group:', '') });
  return (
    <button type="button" class="who-wrote" aria-label={t.chat.person(name)} title={name} onClick={open}>
      <Face id={id} name={name} />
    </button>
  );
}

/** The menu key, a right click or a long press, but not on selected text. */
function openMenu(event: MouseEvent, onMenu: (at: Point) => void) {
  const isLink = event.target instanceof Element && event.target.closest('.link-in-text');
  if (isLink || !getSelection()?.isCollapsed) return;
  event.preventDefault();
  onMenu(pointOf(event));
}

export const quoteText = (quote: { state: string; text: string; fileName: string | null }) => {
  if (quote.state === 'deleted') return t.chat.deleted;
  if (quote.state === 'unknown') return t.chat.unknownQuote;
  return plain(unstyled(summary(quote.text)) || (quote.fileName ? t.people.file(quote.fileName) : ''));
};

interface FooterProps {
  message: Message;
  isWaiting: boolean;
  isOnline: boolean;
}

function Footer({ message, isWaiting, isOnline }: FooterProps) {
  const { mine, delivery, edited, sentAt, storedAt, received, recipients } = message;
  const inGroup = recipients ? t.group.received(received ?? 0, recipients) : t.group.nobodyYet;
  const state = recipients !== undefined ? inGroup : isWaiting ? (isOnline ? t.chat.sending : t.chat.waiting) : t.chat[delivery];
  // The mark says the same, except how many people of a group have the message.
  const hasWords = recipients !== undefined;
  return (
    <div class="st">
      {edited && <span>{t.chat.edited}</span>}
      <time>{messageTime(sentAt, storedAt)}</time>
      {mine && (
        <>
          <DeliveryMark delivery={delivery} />
          <span class={hasWords ? undefined : 'vh'}>{state}</span>
        </>
      )}
    </div>
  );
}

/** Links become buttons: nothing opens before the user has seen the address. */
function TextView({ text, query }: { text: string; query: string }) {
  const store = useStore();
  const [link, setLink] = useState<string | null>(null);
  const show = (part: string) =>
    query ? marked(part, query).map((piece, index) => (piece.isMarked ? <mark key={index}>{piece.text}</mark> : piece.text)) : part;
  const draw = (pieces: Piece[]): ComponentChildren =>
    pieces.map((piece, index) => {
      switch (piece.kind) {
        case 'text':
          return show(piece.text);
        case 'bold':
          return <strong key={index}>{draw(piece.pieces)}</strong>;
        case 'italic':
          return <em key={index}>{draw(piece.pieces)}</em>;
        case 'code':
          return (
            <code key={index} class={piece.isBlock ? 'block' : undefined} dir="ltr">
              {show(piece.text)}
            </code>
          );
        default:
          return (
            <button
              key={index}
              type="button"
              class="link-in-text"
              onClick={() => (piece.kind === 'invite' ? store.push({ kind: 'add', link: piece.url }) : setLink(piece.url))}
            >
              {show(piece.text)}
            </button>
          );
      }
    });
  return (
    <p class="text" dir="auto">
      {draw(split(text))}
      {link && <LinkDialog url={link} onClose={() => setLink(null)} />}
    </p>
  );
}

function LinkDialog({ url, onClose }: { url: string; onClose: () => void }) {
  const store = useStore();
  return (
    <Dialog title={t.link.title} onClose={onClose}>
      <p>{t.link.text}</p>
      <p class="url" dir="ltr">
        {url}
      </p>
      <div class="two">
        <button
          type="button"
          class="big quiet"
          onClick={() => {
            onClose();
            void store.copy(url);
          }}
        >
          {t.link.copy}
        </button>
        <button
          type="button"
          class="big go"
          onClick={() => {
            onClose();
            void store.attempt(store.backend.openLink(url));
          }}
        >
          {t.link.open}
        </button>
      </div>
    </Dialog>
  );
}

/** Begins an answer to the message. */
export function answer(store: Store, talk: Talk, message: Message) {
  const { mine, id, text, position } = message;
  const fileName = message.files[0]?.name ?? null;
  const quote = { mine, id, state: 'known' as const, text, fileName, position, author: message.author ?? null };
  store.compose(talk.key, { replyTo: quote, editing: null });
}

/** Begins a change of the user's own message. */
export function edit(store: Store, talk: Talk, message: Message) {
  // Files that were chosen for a new message would be lost unnoticed.
  void store.backend.forgetFiles(store.composition(talk.key).files.map((file) => file.token)).catch(() => {});
  store.compose(talk.key, { ...emptyComposition, text: message.text, editing: { mine: message.mine, id: message.id } });
}

/** Gives a reaction, or takes back the same one. */
function react(store: Store, talk: Talk, message: Message, reaction: string) {
  const own = message.reactions.find((entry) => entry.mine)?.reaction;
  const reference = { mine: message.mine, id: message.id };
  void store.attempt(talk.react(reference, reaction === own ? null : reaction));
}

/** Several messages as one text. It says who wrote what, as one message alone does not need. */
export function transcript(messages: Message[], name: string): string {
  const written = messages.filter((message) => message.text);
  if (written.length === 1) return written[0]!.text;
  const author = ({ mine, author: from }: Message) => (mine ? t.chat.me : from ? authorName(from) : name);
  return written.map((message) => `${author(message)}, ${clock(message.sentAt)}\n${message.text}`).join('\n\n');
}

interface MessageMenuProps {
  message: Message;
  talk: Talk;
  at: Point;
  canChange: boolean;
  /** What is pinned in this conversation. */
  pinned: Quote | null;
  onRecipients?: ((message: Message) => void) | undefined;
  onForward: () => void;
  onChoose: () => void;
  onRemove: () => void;
  onClose: () => void;
}

export function MessageMenu(props: MessageMenuProps) {
  const { message, talk, at, canChange, pinned, onRecipients, onForward, onChoose, onRemove, onClose } = props;
  const isPinned = pinned !== null && pinned.id === message.id && pinned.mine === message.mine;
  const store = useStore();
  const isLocked = store.state.status.phase === 'ready' && store.state.status.locked;
  const own = message.reactions.find((entry) => entry.mine)?.reaction;
  const save = useSaveFile();
  const pictured = message.files.find((file) => file.state === 'present' && isPicture(file.name));
  // Other files have a button of their own.
  const voice = message.files.find((file) => file.state === 'present' && isVoice(file.name));
  const then = (run: () => void) => () => {
    onClose();
    run();
  };
  return (
    <Menu label={t.chat.actions} at={at} onClose={onClose}>
      {/* A reaction would take the place of the vote. */}
      {canChange && !readPoll(message.text) && (
        <div class="react">
          {REACTIONS.map((reaction) => (
            <button
              key={reaction}
              type="button"
              aria-pressed={reaction === own}
              aria-label={(reaction === own ? t.chat.unreact : t.chat.react)(reaction)}
              onClick={then(() => react(store, talk, message, reaction))}
            >
              {reaction}
            </button>
          ))}
        </div>
      )}
      <ul class="menu">
        {canChange && (
          <MenuItem icon="reply" onClick={then(() => answer(store, talk, message))}>
            {t.chat.reply}
          </MenuItem>
        )}
        {canChange && !message.call && (
          <MenuItem
            icon={isPinned ? 'unpin' : 'pin'}
            onClick={then(() => void store.attempt(talk.pin(isPinned ? null : { mine: message.mine, id: message.id })))}
          >
            {isPinned ? t.chat.unpin : t.chat.pin}
          </MenuItem>
        )}
        {canChange && message.mine && (
          <MenuItem icon="edit" onClick={then(() => edit(store, talk, message))}>
            {t.chat.edit}
          </MenuItem>
        )}
        {message.text && (
          <MenuItem icon="copy" onClick={then(() => void store.copy(message.text))}>
            {t.chat.copyText}
          </MenuItem>
        )}
        {pictured && (
          <MenuItem
            icon="smile"
            onClick={then(() => void store.attempt(store.backend.addSticker(pictured.hash).then(() => store.toast(t.stickers.saved))))}
          >
            {t.stickers.save}
          </MenuItem>
        )}
        {voice && (
          <MenuItem icon="download" onClick={then(() => void save(voice))}>
            {t.voice.save}
          </MenuItem>
        )}
        {canForward(message) && !isLocked && (
          <MenuItem icon="forward" onClick={then(onForward)}>
            {t.chat.forward}
          </MenuItem>
        )}
        {message.mine && message.recipients !== undefined && onRecipients && (
          <MenuItem icon="people" onClick={then(() => onRecipients(message))}>
            {t.group.recipients}
          </MenuItem>
        )}
        <MenuItem icon="choose" onClick={then(onChoose)}>
          {t.chat.select}
        </MenuItem>
        {canChange && message.mine && (
          <MenuItem icon="trash" isGrave onClick={then(onRemove)}>
            {talk.isGroup ? t.group.removeMessage : t.chat.remove}
          </MenuItem>
        )}
      </ul>
    </Menu>
  );
}

interface RemoveDialogProps {
  messages: Message[];
  talk: Talk;
  onDone: () => void;
  onClose: () => void;
}

export function RemoveDialog({ messages, talk, onDone, onClose }: RemoveDialogProps) {
  const store = useStore();
  const remove = async () => {
    onDone();
    for (const { id } of messages) if (!(await store.attempt(talk.remove(id)))) return;
  };
  return (
    <Confirm
      title={(talk.isGroup ? t.group.removeMessageTitle : t.chat.removeTitle)(messages.length)}
      text={talk.isGroup ? t.group.removeMessageText : t.chat.removeText}
      action={talk.isGroup ? t.group.removeMessage : t.chat.remove}
      onConfirm={() => void remove()}
      onClose={onClose}
    />
  );
}
