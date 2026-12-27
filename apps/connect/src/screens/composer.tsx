import { useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks';
import { fileSize, plain } from '../format';
import { t } from '../i18n';
import { emptyComposition, useStore, useValue } from '../store';
import { authorName, type Talk } from '../talk';
import { IconButton } from '../ui';
import { quoteText } from './message';

/** On a touch keyboard Enter begins a new line, as people expect there. */
const hasKeyboard = () => matchMedia('(pointer: fine)').matches;

export function Composer({ talk, name, onSent }: { talk: Talk; name: string; onSent: () => void }) {
  const store = useStore();
  const { backend } = store;
  const { key } = talk;
  const composition = useValue((state) => state.compositions[key]) ?? emptyComposition;
  const { text, files, replyTo, editing } = composition;
  const [isSending, setSending] = useState(false);
  const input = useRef<HTMLTextAreaElement>(null);
  const canSend = (text.trim() !== '' || files.length > 0) && !isSending;

  // Grows with the text up to the height that the style sheet allows.
  useLayoutEffect(() => {
    const field = input.current!;
    field.style.height = 'auto';
    field.style.height = `${field.scrollHeight + 3}px`;
  }, [text]);

  useEffect(() => {
    if (replyTo || editing) input.current?.focus();
  }, [replyTo?.id, editing?.id]);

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

  return (
    <form
      class="compose"
      onSubmit={(event) => {
        event.preventDefault();
        void send();
      }}
    >
      {editing && (
        <div class="about">
          <p>{t.chat.editing}</p>
          <IconButton icon="close" label={t.chat.cancelEdit} onClick={() => store.compose(key, emptyComposition)} />
        </div>
      )}
      {replyTo && (
        <div class="about">
          <p>
            <strong>{t.chat.replying(replyTo.mine ? t.chat.me : replyTo.author ? authorName(replyTo.author) : name)}</strong>
            <span>{quoteText(replyTo)}</span>
          </p>
          <IconButton icon="close" label={t.chat.cancelReply} onClick={() => store.compose(key, { replyTo: null })} />
        </div>
      )}
      {files.length > 0 && (
        <ul class="picked">
          {files.map((file) => (
            <li key={file.token}>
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
          placeholder={t.chat.placeholder}
          aria-label={t.chat.placeholder}
          value={text}
          onInput={(event) => store.compose(key, { text: event.currentTarget.value })}
          onKeyDown={(event) => {
            if (event.key === 'Escape' && (editing || replyTo)) {
              store.compose(key, editing ? emptyComposition : { replyTo: null });
            }
            // While letters are composed, Enter belongs to the input method.
            if (event.key !== 'Enter' || event.shiftKey || event.isComposing || !hasKeyboard()) return;
            event.preventDefault();
            void send();
          }}
        />
        <IconButton icon="send" class={canSend ? 'go' : 'quiet'} type="submit" label={t.chat.send} disabled={!canSend} />
      </div>
    </form>
  );
}
