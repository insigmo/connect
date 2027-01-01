// The files of a message.

import { useState } from 'preact/hooks';
import type { Message, MessageFile, MessageRef } from '../backend/types';
import { fileSize, plain } from '../format';
import { errorText, t } from '../i18n';
import { progressKey, useStore, useValue } from '../store';
import type { Talk } from '../talk';
import { Dialog, Icon, IconButton } from '../ui';
import { isVoice } from '../voice';
import { VoiceBar } from './voice';

/** Formats that every webview shows without running anything. The Rust side checks the content. */
/** Names a picture that is shown as a sticker: larger than life and without a bubble. */
export const isSticker = (name: string) => /^sticker-[0-9a-f]{16}\.(png|jpg|gif|webp)$/.test(name);

export const isPicture = (name: string) => /\.(png|jpe?g|gif|webp)$/i.test(name);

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

/** Names a sound that belongs to a message. */
export const soundOf = ({ mine, id }: MessageRef, { hash }: MessageFile) => ({ key: `${mine ? 'm' : 't'}${id}:${hash}`, id: hash });

interface FilesProps {
  message: Message;
  talk: Talk;
  onOpen: (file: MessageFile) => void;
}

/** Pictures come first and stand close together, as an album. */
export function Files({ message, talk, onOpen }: FilesProps) {
  // Something else can have the name of a picture.
  const [broken, setBroken] = useState<string[]>([]);
  const isShown = (file: MessageFile) => file.state === 'present' && isPicture(file.name) && !broken.includes(file.hash);
  const pictures = message.files.filter(isShown);
  const store = useStore();
  return (
    <>
      {pictures.length > 0 && (
        <div class={pictures.length > 1 ? 'pictures album' : 'pictures'}>
          {pictures.map((file) => (
            <button
              key={file.hash}
              type="button"
              class="picture"
              aria-label={t.file.openPicture(plain(file.name))}
              onClick={() => onOpen(file)}
            >
              <img
                src={store.backend.pictureUrl(file.hash)}
                alt={plain(file.name)}
                draggable={false}
                onError={() => setBroken((known) => [...known, file.hash])}
              />
            </button>
          ))}
        </div>
      )}
      {message.files
        .filter((file) => !isShown(file))
        .map((file) => {
          const row = <FileRow key={file.hash} file={file} message={message} talk={talk} />;
          if (file.state !== 'present') return row;
          if (!isVoice(file.name)) {
            return (
              <div key={file.hash}>
                {row}
                <Inside file={file} />
              </div>
            );
          }
          return (
            <VoiceBar key={file.hash} sound={soundOf(message, file)}>
              {row}
            </VoiceBar>
          );
        })}
    </>
  );
}

const isSound = (name: string) => /\.(mp3|wav|ogg|m4a|flac)$/i.test(name) && !isVoice(name);
const isVideo = (name: string) => /\.(mp4|webm|mov|m4v)$/i.test(name);
const isText = (name: string) => /\.(txt|md|log|csv|json|ini|toml|ya?ml|xml)$/i.test(name);

/** What of a stored file can be played or read in the app. */
function Inside({ file }: { file: MessageFile }) {
  const store = useStore();
  const [isOpen, setOpen] = useState(false);
  const [text, setText] = useState<string | null>(null);
  const name = plain(file.name);
  const readIt = async () => {
    try {
      setText(await store.backend.readText(file.hash));
    } catch (error) {
      store.toast(errorText(error));
    }
  };
  if (isText(file.name)) {
    return (
      <>
        <button type="button" class="link inside-file" onClick={() => void readIt()}>
          {t.file.read}
        </button>
        {text !== null && (
          <Dialog title={name} onClose={() => setText(null)}>
            <pre class="plain-text">{text}</pre>
          </Dialog>
        )}
      </>
    );
  }
  const Player = isVideo(file.name) ? 'video' : 'audio';
  if (!isVideo(file.name) && !isSound(file.name)) return null;
  // Nothing of it is read before somebody wants it.
  return isOpen ? (
    <Player class="player" controls autoplay src={store.backend.pictureUrl(file.hash)} aria-label={name} />
  ) : (
    <button type="button" class="link inside-file" onClick={() => setOpen(true)}>
      {t.file.play}
    </button>
  );
}

function FileRow({ file, message, talk }: { file: MessageFile; message: Message; talk: Talk }) {
  const store = useStore();
  const save = useSaveFile();
  const received = useValue((state) => state.progress[progressKey(talk.key, file.hash)]);
  const name = plain(file.name);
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
          <bdi>{isVoice(file.name) ? t.voice.title : name}</bdi>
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
