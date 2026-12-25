import { useState } from 'preact/hooks';
import type { Message, MessageFile, Person } from '../backend/types';
import { fileSize, messageTime, plain } from '../format';
import { t } from '../i18n';
import { split } from '../links';
import { emptyComposition, progressKey, useStore, useValue } from '../store';
import { Confirm, DeliveryMark, Dialog, Icon, IconButton, Name } from '../ui';

const REACTIONS = ['👍', '❤️', '😂', '😮', '😢', '🙏'];

interface MessageRowProps {
  message: Message;
  person: Person;
  isHighlighted: boolean;
  onSelect: () => void;
  onQuote: (position: number) => void;
}

export function MessageRow({ message, person, isHighlighted, onSelect, onQuote }: MessageRowProps) {
  const { mine, deleted, delivery, text, files, reactions, replyTo } = message;
  const isWaiting = mine && !deleted && delivery === 'waiting';
  const author = mine ? t.chat.fromMe : t.chat.from(plain(person.name));
  const place = { 'data-key': (mine ? 'm' : 't') + message.id, 'data-position': message.position };
  if (deleted) {
    return (
      <div class={mine ? 'row me' : 'row'} {...place}>
        <p class="m gone">
          <span class="vh">{author} </span>
          {t.chat.deleted}
        </p>
      </div>
    );
  }
  const classes = ['row', mine && 'me', isHighlighted && 'found'].filter(Boolean).join(' ');
  return (
    <div class={classes} {...place} onContextMenu={(event) => openMenu(event, onSelect)}>
      <div class={isWaiting ? 'm wait' : 'm'}>
        <span class="vh">{author} </span>
        {replyTo && (
          <button
            type="button"
            class="quote"
            title={t.chat.quoteJump}
            disabled={replyTo.position === null}
            onClick={() => replyTo.position !== null && onQuote(replyTo.position)}
          >
            <strong>{replyTo.mine ? t.chat.me : <Name>{person.name}</Name>}</strong>
            <span>{quoteText(replyTo)}</span>
          </button>
        )}
        {files.map((file) => (
          <FileView key={file.hash} file={file} message={message} contact={person.id} />
        ))}
        {text && <TextView text={text} />}
        <Footer message={message} isWaiting={isWaiting} isOnline={person.online} />
      </div>
      <IconButton icon="more" class="plain more" label={t.chat.actions} onClick={onSelect} />
      {reactions.length > 0 && (
        <p class="reactions">
          {reactions.map(({ mine: isMine, reaction }) => {
            const shown = plain(reaction);
            return (
              <span key={String(isMine)} role="img" aria-label={(isMine ? t.chat.myReaction : t.chat.theirReaction)(shown)}>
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

function Footer({ message, isWaiting, isOnline }: { message: Message; isWaiting: boolean; isOnline: boolean }) {
  const { mine, delivery, edited, sentAt, storedAt } = message;
  const state = isWaiting ? (isOnline ? t.chat.sending : t.chat.waiting) : t.chat[delivery];
  return (
    <div class="st">
      {edited && <span>{t.chat.edited}</span>}
      <time>{messageTime(sentAt, storedAt)}</time>
      {mine && (
        <>
          <DeliveryMark delivery={delivery} />
          <span>{state}</span>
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

function FileView({ file, message, contact }: { file: MessageFile; message: Message; contact: string }) {
  const store = useStore();
  const save = useSaveFile();
  const received = useValue((state) => state.progress[progressKey(contact, file.hash)]);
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

  const fetchFile = () => void store.attempt(store.backend.requestFile(contact, message.id, file.hash));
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

interface SheetProps {
  message: Message;
  person: Person;
  canChange: boolean;
  onClose: () => void;
}

export function MessageSheet({ message, person, canChange, onClose }: SheetProps) {
  const store = useStore();
  const [isRemoving, setRemoving] = useState(false);
  const { backend } = store;
  const contact = person.id;
  const reference = { mine: message.mine, id: message.id };
  const own = message.reactions.find((entry) => entry.mine)?.reaction;

  if (isRemoving) {
    return (
      <Confirm
        title={t.chat.removeTitle}
        text={t.chat.removeText}
        action={t.chat.remove}
        onConfirm={() => void store.attempt(backend.remove(contact, message.id))}
        onClose={onClose}
      />
    );
  }

  const then = (run: () => void) => () => {
    onClose();
    run();
  };
  const reply = () => {
    const { text, position } = message;
    const fileName = message.files[0]?.name ?? null;
    store.compose(contact, { replyTo: { ...reference, state: 'known', text, fileName, position }, editing: null });
  };
  const edit = () => {
    // Files that were chosen for a new message would be lost unnoticed.
    void backend.forgetFiles(store.composition(contact).files.map((file) => file.token)).catch(() => {});
    store.compose(contact, { ...emptyComposition, text: message.text, editing: reference });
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
                () => void store.attempt(backend.react(contact, reference, reaction === own ? null : reaction)),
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
            <button type="button" onClick={then(reply)}>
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
                {t.chat.remove}
              </button>
            </li>
          </>
        )}
      </ul>
    </Dialog>
  );
}
