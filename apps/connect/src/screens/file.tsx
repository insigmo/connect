// The files of a message.

import { useState } from 'preact/hooks';
import type { Message, MessageFile, MessageRef } from '../backend/types';
import { fileSize, plain } from '../format';
import { t } from '../i18n';
import { progressKey, useStore, useValue } from '../store';
import type { Talk } from '../talk';
import { Icon, IconButton } from '../ui';
import { isVoice } from '../voice';
import { VoiceBar } from './voice';

/** Formats that every webview shows without running anything. The Rust side checks the content. */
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
          if (file.state !== 'present' || !isVoice(file.name)) return row;
          return (
            <VoiceBar key={file.hash} sound={soundOf(message, file)}>
              {row}
            </VoiceBar>
          );
        })}
    </>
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
