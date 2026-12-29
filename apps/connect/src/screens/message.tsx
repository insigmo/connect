import { useState } from 'preact/hooks';
import type { Message, MessageFile } from '../backend/types';
import { fileSize, messageTime, plain } from '../format';
import { t } from '../i18n';
import { useHold } from '../hold';
import { split } from '../links';
import { emptyComposition, progressKey, type Store, useStore, useValue } from '../store';
import { authorName, type Talk } from '../talk';
import { Confirm, DeliveryMark, Dialog, Icon, IconButton, Name } from '../ui';

const REACTIONS = ['👍', '❤️', '😂', '😮', '😢', '🙏'];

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
  isHighlighted: boolean;
  onSelect: () => void;
  onQuote: (position: number) => void;
}

export function MessageRow(props: MessageRowProps) {
  const { message, talk, name, isOnline, canReply, follows, isHighlighted, onSelect, onQuote } = props;
  const store = useStore();
  const hold = useHold(onSelect, canReply ? () => answer(store, talk, message) : undefined);
  const { mine, deleted, hidden, delivery, text, files, reactions, replyTo } = message;
  // Nobody else may be in the group yet.
  const isWaiting = mine && !deleted && delivery === 'waiting' && message.recipients !== 0;
  const sender = message.author ? authorName(message.author) : plain(name);
  const author = mine ? t.chat.fromMe : t.chat.from(sender);
  const place = { 'data-key': (mine ? 'm' : 't') + message.id, 'data-position': message.position };
  if (deleted || hidden) {
    return (
      <div class={mine ? 'row me' : 'row'} {...place}>
        <p class="m gone">
          <span class="vh">{author} </span>
          {hidden ? t.group.hidden : t.chat.deleted}
        </p>
      </div>
    );
  }
  const classes = ['row', mine && 'me', follows && 'follows', isHighlighted && 'found'].filter(Boolean).join(' ');
  return (
    <div class={classes} {...place} onContextMenu={(event) => openMenu(event, onSelect)}>
      <div class={isWaiting ? 'm wait' : 'm'} {...hold}>
        {talk.isGroup && !mine ? (
          <p class={follows ? 'author vh' : 'author'}>
            <bdi>{sender}</bdi>
          </p>
        ) : (
          <span class="vh">{author} </span>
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
        {files.map((file) => (
          <FileView key={file.hash} file={file} message={message} talk={talk} />
        ))}
        {text && <TextView text={text} />}
        <Footer message={message} isWaiting={isWaiting} isOnline={isOnline} />
      </div>
      <IconButton icon="more" class="plain more" label={t.chat.actions} onClick={onSelect} />
      {reactions.length > 0 && (
        <p class="reactions">
          {reactions.map(({ mine: isMine, reaction, author: from }) => {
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
    </div>
  );
}

/** The menu key, a right click or a long press, but not on a link or selected text. */
function openMenu(event: MouseEvent, onSelect: () => void) {
  const isLink = event.target instanceof Element && event.target.closest('.link-in-text');
  if (isLink || !getSelection()?.isCollapsed) return;
  event.preventDefault();
  onSelect();
}

export const quoteText = (quote: { state: string; text: string; fileName: string | null }) => {
  if (quote.state === 'deleted') return t.chat.deleted;
  if (quote.state === 'unknown') return t.chat.unknownQuote;
  return plain(quote.text || (quote.fileName ? t.people.file(quote.fileName) : ''));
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
function TextView({ text }: { text: string }) {
  const store = useStore();
  const [link, setLink] = useState<string | null>(null);
  return (
    <p class="text" dir="auto">
      {split(text).map((piece, index) =>
        piece.kind === 'text' ? (
          piece.text
        ) : (
          <button
            key={index}
            type="button"
            class="link-in-text"
            onClick={() => (piece.kind === 'invite' ? store.push({ kind: 'add', link: piece.url }) : setLink(piece.url))}
          >
            {piece.text}
          </button>
        ),
      )}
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

/** Formats that every webview shows without running anything. The Rust side checks the content. */
const isPicture = (name: string) => /\.(png|jpe?g|gif|webp)$/i.test(name);

export function useSaveFile() {
  const store = useStore();
  return async (file: MessageFile) => {
    await store.attempt(
      store.backend.saveFile(file.hash, file.name).then((saved) => {
        if (!saved) return;
        const { token } = saved;
        if (token === null) return store.toast(t.file.saved);
        const run = () => void store.attempt(store.backend.showSaved(token));
        store.toast(t.file.saved, { label: t.file.show, run });
      }),
    );
  };
}

function FileView({ file, message, talk }: { file: MessageFile; message: Message; talk: Talk }) {
  const store = useStore();
  const save = useSaveFile();
  const received = useValue((state) => state.progress[progressKey(talk.key, file.hash)]);
  const [isBroken, setBroken] = useState(false);
  const [isOpen, setOpen] = useState(false);
  const name = plain(file.name);

  if (file.state === 'present' && isPicture(file.name) && !isBroken) {
    const picture = <img src={store.backend.pictureUrl(file.hash)} alt={name} onError={() => setBroken(true)} />;
    return (
      <>
        <button type="button" class="picture" aria-label={t.file.openPicture(name)} onClick={() => setOpen(true)}>
          {picture}
        </button>
        {isOpen && (
          <Dialog wide title={<bdi>{name}</bdi>} onClose={() => setOpen(false)}>
            <div class="picture-large">{picture}</div>
            <button type="button" class="big go" aria-label={t.file.save(name)} onClick={() => void save(file)}>
              <Icon name="download" />
              {t.common.save}
            </button>
          </Dialog>
        )}
      </>
    );
  }

  const fetchFile = () => void store.attempt(talk.requestFile(message.id, file.hash));
  const isLoading = file.state === 'wanted' && received !== undefined;
  const note = {
    present: null,
    wanted: isLoading ? `${Math.floor((received / Math.max(file.size, 1)) * 100)}%` : t.file.waiting,
    tooLarge: t.file.tooLarge,
    unavailable: t.file.unavailable,
  }[file.state];
  return (
    <div class="file">
      {file.state === 'present' ? (
        <IconButton icon="download" class="" label={t.file.save(name)} onClick={() => void save(file)} />
      ) : file.state === 'wanted' ? (
        <span class="sq">
          <Icon name="file" />
        </span>
      ) : (
        <IconButton
          icon="download"
          class=""
          label={(file.state === 'tooLarge' ? t.file.download : t.file.retry)(name)}
          onClick={fetchFile}
        />
      )}
      <div>
        <p class="file-name">
          <bdi>{name}</bdi>
        </p>
        <p class="file-note">
          {fileSize(file.size)}
          {note && `, ${note}`}
        </p>
        {isLoading && <progress max={file.size} value={received} aria-label={name} />}
      </div>
    </div>
  );
}

/** Begins an answer to the message. */
function answer(store: Store, talk: Talk, message: Message) {
  const { mine, id, text, position } = message;
  const fileName = message.files[0]?.name ?? null;
  const quote = { mine, id, state: 'known' as const, text, fileName, position, author: message.author ?? null };
  store.compose(talk.key, { replyTo: quote, editing: null });
}

interface SheetProps {
  message: Message;
  talk: Talk;
  canChange: boolean;
  onRecipients?: ((message: Message) => void) | undefined;
  onClose: () => void;
}

export function MessageSheet({ message, talk, canChange, onRecipients, onClose }: SheetProps) {
  const store = useStore();
  const [isRemoving, setRemoving] = useState(false);
  const { backend } = store;
  const { key } = talk;
  const reference = { mine: message.mine, id: message.id };
  const own = message.reactions.find((entry) => entry.mine)?.reaction;
  const remove = talk.isGroup ? t.group.removeMessage : t.chat.remove;

  if (isRemoving) {
    return (
      <Confirm
        title={talk.isGroup ? t.group.removeMessageTitle : t.chat.removeTitle}
        text={talk.isGroup ? t.group.removeMessageText : t.chat.removeText}
        action={remove}
        onConfirm={() => void store.attempt(talk.remove(message.id))}
        onClose={onClose}
      />
    );
  }

  const then = (run: () => void) => () => {
    onClose();
    run();
  };
  const edit = () => {
    // Files that were chosen for a new message would be lost unnoticed.
    void backend.forgetFiles(store.composition(key).files.map((file) => file.token)).catch(() => {});
    store.compose(key, { ...emptyComposition, text: message.text, editing: reference });
  };
  return (
    <Dialog title={t.chat.actions} onClose={onClose}>
      {canChange && (
        <div class="react">
          {REACTIONS.map((reaction) => (
            <button
              key={reaction}
              type="button"
              aria-pressed={reaction === own}
              aria-label={(reaction === own ? t.chat.unreact : t.chat.react)(reaction)}
              onClick={then(
                () => void store.attempt(talk.react(reference, reaction === own ? null : reaction)),
              )}
            >
              {reaction}
            </button>
          ))}
        </div>
      )}
      <ul class="menu">
        {canChange && (
          <li>
            <button type="button" onClick={then(() => answer(store, talk, message))}>
              <Icon name="reply" />
              {t.chat.reply}
            </button>
          </li>
        )}
        {message.text && (
          <li>
            <button type="button" onClick={then(() => void store.copy(message.text))}>
              <Icon name="copy" />
              {t.chat.copyText}
            </button>
          </li>
        )}
        {message.mine && message.recipients !== undefined && onRecipients && (
          <li>
            <button type="button" onClick={then(() => onRecipients(message))}>
              <Icon name="people" />
              {t.group.recipients}
            </button>
          </li>
        )}
        {canChange && message.mine && (
          <>
            <li>
              <button type="button" onClick={then(edit)}>
                <Icon name="edit" />
                {t.chat.edit}
              </button>
            </li>
            <li>
              <button type="button" onClick={() => setRemoving(true)}>
                <Icon name="trash" />
                {remove}
              </button>
            </li>
          </>
        )}
      </ul>
    </Dialog>
  );
}
