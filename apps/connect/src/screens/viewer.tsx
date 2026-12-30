// Pictures of a conversation, one at a time over the whole window.

import { useEffect, useRef, useState } from 'preact/hooks';
import type { Message, MessageFile } from '../backend/types';
import { dateAndTime, plain } from '../format';
import { t } from '../i18n';
import { useStore } from '../store';
import { IconButton } from '../ui';
import { isPicture, useSaveFile } from './file';

/** How far a finger has to go, in pixels. */
const SWIPE = 50;

export interface Shown {
  message: Message;
  file: MessageFile;
}

/** Everything that can be looked at, the oldest first. */
export const picturesOf = (messages: Message[]): Shown[] =>
  messages.flatMap((message) =>
    message.files.filter((file) => file.state === 'present' && isPicture(file.name)).map((file) => ({ message, file })),
  );

interface ViewerProps {
  pictures: Shown[];
  start: Shown;
  onForward: ((message: Message) => void) | undefined;
  onClose: () => void;
}

export function Viewer({ pictures, start, onForward, onClose }: ViewerProps) {
  const store = useStore();
  const save = useSaveFile();
  const element = useRef<HTMLDialogElement>(null);
  const isStart = ({ message, file }: Shown) => message.position === start.message.position && file.hash === start.file.hash;
  const [index, setIndex] = useState(() => Math.max(0, pictures.findIndex(isStart)));
  const [isLarge, setLarge] = useState(false);
  const touched = useRef<number | null>(null);
  const { message, file } = pictures[index] ?? start;
  const name = plain(file.name);

  useEffect(() => {
    const dialog = element.current!;
    dialog.showModal();
    return () => dialog.close();
  }, []);

  const step = (by: number) => {
    if (!pictures[index + by]) return;
    setLarge(false);
    setIndex(index + by);
  };
  return (
    <dialog
      ref={element}
      class="viewer"
      aria-label={name}
      onCancel={(event) => {
        event.preventDefault();
        onClose();
      }}
      onKeyDown={(event) => {
        if (event.key === 'ArrowLeft') step(-1);
        if (event.key === 'ArrowRight') step(1);
      }}
      onTouchStart={(event) => void (touched.current = event.touches.length === 1 && !isLarge ? event.touches[0]!.clientX : null)}
      onTouchEnd={(event) => {
        const way = touched.current === null ? 0 : event.changedTouches[0]!.clientX - touched.current;
        if (Math.abs(way) > SWIPE) step(way < 0 ? 1 : -1);
      }}
    >
      <header>
        <p>
          <strong>
            <bdi>{name}</bdi>
          </strong>
          <span>
            {dateAndTime(message.storedAt)}
            {pictures.length > 1 && `, ${t.file.place(index + 1, pictures.length)}`}
          </span>
        </p>
        {onForward && <IconButton icon="forward" label={t.chat.forward} onClick={() => onForward(message)} />}
        <IconButton icon="download" label={t.file.save(name)} onClick={() => void save(file)} />
        <IconButton icon="close" label={t.common.close} onClick={onClose} />
      </header>
      <div
        class={isLarge ? 'canvas large' : 'canvas'}
        onClick={(event) => {
          // Next to the picture.
          if (event.target === event.currentTarget) onClose();
        }}
      >
        <img
          key={file.hash}
          src={store.backend.pictureUrl(file.hash)}
          alt={name}
          title={isLarge ? t.file.whole : t.file.enlarge}
          onClick={() => setLarge(!isLarge)}
        />
      </div>
      {index > 0 && <IconButton icon="back" class="plain previous" label={t.file.previous} onClick={() => step(-1)} />}
      {index < pictures.length - 1 && <IconButton icon="next" class="plain next" label={t.file.next} onClick={() => step(1)} />}
    </dialog>
  );
}
