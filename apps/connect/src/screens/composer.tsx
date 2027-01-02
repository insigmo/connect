import { useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks';
import type { PickedFile } from '../backend/types';
import { fileSize, plain } from '../format';
import { t } from '../i18n';
import { useHold } from '../hold';
import { useCloser } from '../menu';
import { hasKeyboard } from '../platform';
import { emptyComposition, useStore, useValue } from '../store';
import { authorName, groupKey, type Talk } from '../talk';
import { Icon, IconButton } from '../ui';
import { isVoice } from '../voice';
import { EmojiPanel } from './emoji';
import { isPicture } from './file';
import { LaterDialog } from './later';
import { PollDialog } from './poll';
import { quoteText } from './message';
import { RecordButton, RecordingPanel, VoiceBar } from './voice';
import { isJpeg, isShrinkable, lighter } from '../photo';

interface ComposerProps {
  talk: Talk;
  name: string;
  onSent: () => void;
  /** The key up in an empty field. */
  onEditLast: () => void;
  /** Chooses another message to answer. */
  onStepReply: (by: -1 | 1) => void;
}

const SHRINK_KEY = 'shrink';

export function Composer({ talk, name, onSent, onEditLast, onStepReply }: ComposerProps) {
  const store = useStore();
  const { backend } = store;
  const { key } = talk;
  const composition = useValue((state) => state.compositions[key]) ?? emptyComposition;
  const { text, files, replyTo, editing } = composition;
  const [isSending, setSending] = useState(false);
  const [hasEmoji, setEmoji] = useState(false);
  const [isPlanning, setPlanning] = useState(false);
  // Kept as it was left, as the speed of voice messages is.
  const [isShrinking, setShrinking] = useState(() => localStorage.getItem(SHRINK_KEY) !== '0');
  const input = useRef<HTMLTextAreaElement>(null);
  const members = useValue((state) => (talk.isGroup ? state.overview?.groups.find((group) => groupKey(group.id) === key)?.members : undefined));
  const isSaved = useValue((state) => talk.isGroup && state.overview?.groups.find((group) => groupKey(group.id) === key)?.saved === true);
  const [isPolling, setPolling] = useState(false);
  // Read from the field itself: every letter that is typed draws the composer again.
  const caret = input.current?.selectionStart ?? text.length;
  const called = /(^|\s)@([^\s@]*)$/u.exec(text.slice(0, caret));
  const begun = called?.[2]?.toLocaleLowerCase(t.locale);
  const named =
    begun === undefined
      ? []
      : (members ?? []).flatMap((member) => {
          const name = member.mine || member.name === null ? '' : plain(member.name);
          const fits = name.toLocaleLowerCase(t.locale).startsWith(begun) && name.toLocaleLowerCase(t.locale) !== begun;
          return name && fits ? [{ id: member.id, name }] : [];
        });
  const mention = (name: string) => {
    const field = input.current!;
    field.focus();
    field.setRangeText(`@${name} `, caret - begun!.length - 1, caret, 'end');
    store.typed(key, field.value);
  };
  const isEmpty = text.trim() === '' && files.length === 0;
  const canSend = !isEmpty && !isSending;
  const canRecord = useValue((state) => state.canRecord);
  const isRecording = useValue((state) => state.recording?.talk === key);

  // Grows with the text up to the height that the style sheet allows.
  useLayoutEffect(() => {
    const field = input.current;
    if (!field) return;
    field.style.height = 'auto';
    // The outline is not part of what scrolls.
    field.style.height = `${field.scrollHeight + field.offsetHeight - field.clientHeight}px`;
    // A part of a pixel must not give a line of its own a scroll bar.
    field.style.overflowY = field.scrollHeight > field.clientHeight + 2 ? 'auto' : 'hidden';
  }, [text, isRecording]);

  // Whoever opens a conversation on a computer can write at once. On a phone the
  // keyboard would cover the messages.
  useEffect(() => {
    if (hasKeyboard()) input.current?.focus({ preventScroll: true });
  }, [isRecording]);
  // Somebody who goes to another conversation has not meant to throw it away.
  useEffect(() => () => void (store.state.recording?.talk === key && store.keepRecording()), []);
  useEffect(() => {
    if (replyTo || editing) input.current?.focus();
  }, [replyTo?.id, editing?.id]);

  const stop = () => store.compose(key, editing ? emptyComposition : { replyTo: null });
  useCloser(editing !== null || replyTo !== null, stop);

  // Files are only held until the app closes, so they cannot wait for a later time.
  const canPlan = !editing && !replyTo && files.length === 0 && text.trim() !== '';
  // The same dialog also sends without a sound.
  const canHold = !editing && canSend;
  const plan = () => canHold && setPlanning(true);
  const hold = useHold(plan);

  /** What stands for the file when it is sent: a smaller copy of a picture, if wished. */
  const prepared = async (file: PickedFile): Promise<string> => {
    if (!isShrinking || !isShrinkable(file)) return file.token;
    // A file that only has the name of a picture goes as it is.
    const content = await backend.pictureContent(file.token).catch(() => null);
    const smaller = content && (await lighter(new Blob([content])));
    if (!smaller || (!isJpeg(file.name) && smaller.length >= file.size)) return file.token;
    return (await backend.pasteFile(file.name.replace(/\.\w+$/, '.jpg'), smaller)).token;
  };
  const sendWithFiles = async (quiet: boolean) => {
    const tokens: string[] = [];
    const originals = files.map((file) => file.token);
    try {
      for (const file of files) tokens.push(await prepared(file));
      const answered = replyTo && { mine: replyTo.mine, id: replyTo.id };
      await talk.send({ text: text.trim(), files: tokens, replyTo: answered, ...(quiet && { quiet }) });
    } catch (error) {
      // The copies are made again the next time.
      const copies = tokens.filter((token) => !originals.includes(token));
      if (copies.length > 0) void backend.forgetFiles(copies).catch(() => {});
      throw error;
    }
    const replaced = originals.filter((token) => !tokens.includes(token));
    if (replaced.length > 0) void backend.forgetFiles(replaced).catch(() => {});
  };

  const send = async (quiet = false) => {
    if (!canSend) return;
    setSending(true);
    const isDone = await store.attempt(editing ? talk.edit(editing.id, text.trim()) : sendWithFiles(quiet));
    setSending(false);
    if (!isDone) return;
    stopHearing();
    // What was written while the command ran must not be lost.
    const latest = store.composition(key);
    const isUnchanged = latest.text === text && latest.files === files;
    store.compose(key, isUnchanged ? emptyComposition : { replyTo: null, editing: null });
    input.current?.focus();
    if (!editing) onSent();
  };

  const sendRecording = async () => {
    const file = await store.finishRecording();
    if (!file) return;
    const answered = store.composition(key).replyTo;
    const draft = { text: '', files: [file.token], replyTo: answered && { mine: answered.mine, id: answered.id } };
    // After a failure it waits with the other files.
    if (!(await store.attempt(talk.send(draft)))) return store.addFiles(key, [file]);
    store.compose(key, { replyTo: null });
    onSent();
  };

  /** A sticker goes at once, and alone. What is being written stays. */
  const sendSticker = async (sticker: string) => {
    setEmoji(false);
    const answered = replyTo && { mine: replyTo.mine, id: replyTo.id };
    const isDone = await store.attempt(
      backend.pickSticker(sticker).then(async (file) => {
        try {
          await talk.send({ text: '', files: [file.token], replyTo: answered });
        } catch (error) {
          void backend.forgetFiles([file.token]).catch(() => {});
          throw error;
        }
      }),
    );
    if (!isDone) return;
    store.compose(key, { replyTo: null });
    onSent();
  };

  const attach = async () => {
    await store.attempt(backend.pickFiles().then((picked) => picked.length > 0 && store.addFiles(key, picked)));
    input.current?.focus();
  };

  /** A file that waits here has buttons of its own, which are about to go. */
  const stopHearing = () => files.some((file) => file.token === store.state.playing?.key) && store.player.stop();

  const removeFile = (token: string) => {
    if (store.state.playing?.key === token) store.player.stop();
    void backend.forgetFiles([token]).catch(() => {});
    store.compose(key, { files: files.filter((file) => file.token !== token) });
  };

  const fileRow = (file: PickedFile) => (
    <>
      {isPicture(file.name) ? <img src={backend.pictureUrl(file.token)} alt="" /> : <Icon name="file" />}
      <span>
        <bdi>{plain(file.name)}</bdi> <small>{fileSize(file.size)}</small>
      </span>
    </>
  );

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
    } else if (event.key === 'Tab' && !event.shiftKey && named[0]) {
      event.preventDefault();
      mention(named[0].name);
    } else if (event.key === 'Enter' && !event.shiftKey && hasKeyboard()) {
      // On a touch keyboard it begins a new line, as people expect there.
      event.preventDefault();
      void send();
    }
  };

  return (
    <>
      <form
        class="compose"
        onSubmit={(event) => {
          event.preventDefault();
          void send();
        }}
      >
        {hasEmoji && <EmojiPanel stickersOnly={backend.isPhone()} onChoose={insert} onSticker={(name) => void sendSticker(name)} onClose={() => setEmoji(false)} />}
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
                {isVoice(file.name) ? (
                  <VoiceBar sound={{ key: file.token, id: file.token }}>{fileRow(file)}</VoiceBar>
                ) : (
                  fileRow(file)
                )}
                <IconButton
                  icon="close"
                  label={isVoice(file.name) ? t.voice.remove : t.chat.removeFile(plain(file.name))}
                  onClick={() => removeFile(file.token)}
                />
              </li>
            ))}
          </ul>
        )}
        {!editing && files.some(isShrinkable) && (
          <label class="toggle shrink">
            <span>{t.chat.shrink}</span>
            <input
              type="checkbox"
              checked={isShrinking}
              onChange={(event) => {
                setShrinking(event.currentTarget.checked);
                localStorage.setItem(SHRINK_KEY, event.currentTarget.checked ? '1' : '0');
              }}
            />
          </label>
        )}
        {named.length > 0 && (
          <ul class="mentions" aria-label={t.chat.mention}>
            {named.map((member) => (
              <li key={member.id}>
                <button type="button" onClick={() => mention(member.name)}>
                  @<bdi>{member.name}</bdi>
                </button>
              </li>
            ))}
          </ul>
        )}
        <div class="send">
          {isRecording ? (
            <RecordingPanel />
          ) : (
            <>
              {!editing && <IconButton icon="attach" label={t.chat.attach} onClick={() => void attach()} />}
              {/* Several people can be asked; there is room while nothing is written. */}
              {talk.isGroup && !isSaved && isEmpty && !editing && !replyTo && (
                <IconButton icon="poll" class="plain" label={t.poll.create} onClick={() => setPolling(true)} />
              )}
              <textarea
                ref={input}
                rows={1}
                placeholder={files.length > 0 ? t.chat.caption : t.chat.placeholder}
                aria-label={t.chat.placeholderTo(name)}
                value={text}
                onInput={(event) => store.typed(key, event.currentTarget.value)}
                onKeyDown={onKeyDown}
              />
              {/* A phone has emoji on its keyboard, but not the stickers. */}
              <IconButton
                icon="smile"
                class="plain smile"
                label={backend.isPhone() ? t.stickers.title : t.emoji.title}
                aria-expanded={hasEmoji}
                onClick={() => setEmoji(!hasEmoji)}
              />
            </>
          )}
          {isRecording || (canRecord && isEmpty && !editing) ? (
            <RecordButton talk={key} onSend={() => void sendRecording()} />
          ) : (
            <span
              class="holds"
              title={canHold ? t.later.hold : undefined}
              {...hold}
              onContextMenu={(event) => {
                event.preventDefault();
                plan();
              }}
            >
              <IconButton
                icon={editing ? 'check' : 'send'}
                class={canSend ? 'go' : 'quiet'}
                type="submit"
                label={editing ? t.chat.saveEdit : t.chat.send}
                disabled={!canSend}
              />
            </span>
          )}
        </div>
      </form>
      {/* A dialog has a form of its own, which must not be inside that of the composer. */}
      {isPolling && <PollDialog talk={talk} onSent={onSent} onClose={() => setPolling(false)} />}
      {isPlanning && (
        <LaterDialog
          talk={key}
          text={canPlan ? text.trim() : null}
          onPlanned={() => store.compose(key, emptyComposition)}
          onQuiet={() => void send(true)}
          onClose={() => setPlanning(false)}
        />
      )}
    </>
  );
}
