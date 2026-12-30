import { useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks';
import { fileSize, plain } from '../format';
import { t } from '../i18n';
import { useCloser } from '../menu';
import { hasKeyboard } from '../platform';
import { emptyComposition, useStore, useValue } from '../store';
import { authorName, type Talk } from '../talk';
import { Icon, IconButton } from '../ui';
import { EmojiPanel } from './emoji';
import { isPicture } from './file';
import { quoteText } from './message';

interface ComposerProps {
  talk: Talk;
  name: string;
  onSent: () => void;
  /** The key up in an empty field. */
  onEditLast: () => void;
  /** Chooses another message to answer. */
  onStepReply: (by: -1 | 1) => void;
}

export function Composer({ talk, name, onSent, onEditLast, onStepReply }: ComposerProps) {
  const store = useStore();
  const { backend } = store;
  const { key } = talk;
  const composition = useValue((state) => state.compositions[key]) ?? emptyComposition;
  const { text, files, replyTo, editing } = composition;
  const [isSending, setSending] = useState(false);
  const [hasEmoji, setEmoji] = useState(false);
  const input = useRef<HTMLTextAreaElement>(null);
  const canSend = (text.trim() !== '' || files.length > 0) && !isSending;

  // Grows with the text up to the height that the style sheet allows.
  useLayoutEffect(() => {
    const field = input.current!;
    field.style.height = 'auto';
    // The outline is not part of what scrolls.
    field.style.height = `${field.scrollHeight + field.offsetHeight - field.clientHeight}px`;
    // A part of a pixel must not give a line of its own a scroll bar.
    field.style.overflowY = field.scrollHeight > field.clientHeight + 2 ? 'auto' : 'hidden';
  }, [text]);

  // Whoever opens a conversation on a computer can write at once. On a phone the
  // keyboard would cover the messages.
  useEffect(() => {
    if (hasKeyboard()) input.current?.focus({ preventScroll: true });
  }, []);
  useEffect(() => {
    if (replyTo || editing) input.current?.focus();
  }, [replyTo?.id, editing?.id]);

  const stop = () => store.compose(key, editing ? emptyComposition : { replyTo: null });
  useCloser(editing !== null || replyTo !== null, stop);

  const send = async () => {
    if (!canSend) return;
    setSending(true);
    const command = editing
      ? talk.edit(editing.id, text.trim())
      : talk.send({
          text: text.trim(),
          files: files.map((file) => file.token),
          replyTo: replyTo && { mine: replyTo.mine, id: replyTo.id },
        });
    const isDone = await store.attempt(command);
    setSending(false);
    if (!isDone) return;
    // What was written while the command ran must not be lost.
    const latest = store.composition(key);
    const isUnchanged = latest.text === text && latest.files === files;
    store.compose(key, isUnchanged ? emptyComposition : { replyTo: null, editing: null });
    input.current?.focus();
    if (!editing) onSent();
  };

  const attach = async () => {
    await store.attempt(backend.pickFiles().then((picked) => picked.length > 0 && store.addFiles(key, picked)));
    input.current?.focus();
  };

  const removeFile = (token: string) => {
    void backend.forgetFiles([token]).catch(() => {});
    store.compose(key, { files: files.filter((file) => file.token !== token) });
  };

  const insert = (emoji: string) => {
    const field = input.current!;
    field.focus();
    // In the field itself, so that the caret stays behind it.
    field.setRangeText(emoji, field.selectionStart, field.selectionEnd, 'end');
    store.typed(key, field.value);
  };

  const onKeyDown = (event: KeyboardEvent) => {
    // While letters are composed, every key belongs to the input method.
    if (event.isComposing) return;
    const isCommand = event.ctrlKey || event.metaKey;
    const isVertical = event.key === 'ArrowUp' || event.key === 'ArrowDown';
    if (isVertical && isCommand && !editing && !event.altKey && !event.shiftKey) {
      event.preventDefault();
      onStepReply(event.key === 'ArrowUp' ? -1 : 1);
    } else if (event.key === 'ArrowUp' && !isCommand && !event.altKey && !text && files.length === 0 && !replyTo && !editing) {
      event.preventDefault();
      onEditLast();
    } else if (event.key === 'Enter' && !event.shiftKey && hasKeyboard()) {
      // On a touch keyboard it begins a new line, as people expect there.
      event.preventDefault();
      void send();
    }
  };

  return (
    <form
      class="compose"
      onSubmit={(event) => {
        event.preventDefault();
        void send();
      }}
    >
      {hasEmoji && <EmojiPanel onChoose={insert} onClose={() => setEmoji(false)} />}
      {editing && (
        <div class="about">
          <Icon name="edit" />
          <p>
            <strong>{t.chat.editing}</strong>
          </p>
          <IconButton icon="close" label={t.chat.cancelEdit} onClick={stop} />
        </div>
      )}
      {replyTo && (
        <div class="about">
          <Icon name="reply" />
          <p>
            <strong>{t.chat.replying(replyTo.mine ? t.chat.me : replyTo.author ? authorName(replyTo.author) : name)}</strong>
            <span>{quoteText(replyTo)}</span>
          </p>
          <IconButton icon="close" label={t.chat.cancelReply} onClick={stop} />
        </div>
      )}
      {files.length > 0 && (
        <ul class="picked">
          {files.map((file) => (
            <li key={file.token}>
              {isPicture(file.name) ? <img src={backend.pictureUrl(file.token)} alt="" /> : <Icon name="file" />}
              <span>
                <bdi>{plain(file.name)}</bdi> <small>{fileSize(file.size)}</small>
              </span>
              <IconButton icon="close" label={t.chat.removeFile(plain(file.name))} onClick={() => removeFile(file.token)} />
            </li>
          ))}
        </ul>
      )}
      <div class="send">
        {!editing && <IconButton icon="attach" label={t.chat.attach} onClick={() => void attach()} />}
        <textarea
          ref={input}
          rows={1}
          placeholder={files.length > 0 ? t.chat.caption : t.chat.placeholder}
          aria-label={t.chat.placeholderTo(name)}
          value={text}
          onInput={(event) => store.typed(key, event.currentTarget.value)}
          onKeyDown={onKeyDown}
        />
        {/* A phone has them on its keyboard. */}
        {!backend.isPhone() && (
          <IconButton
            icon="smile"
            class="plain smile"
            label={t.emoji.title}
            aria-expanded={hasEmoji}
            onClick={() => setEmoji(!hasEmoji)}
          />
        )}
        <IconButton
          icon={editing ? 'check' : 'send'}
          class={canSend ? 'go' : 'quiet'}
          type="submit"
          label={editing ? t.chat.saveEdit : t.chat.send}
          disabled={!canSend}
        />
      </div>
    </form>
  );
}
