import { useEffect, useRef, useState } from 'preact/hooks';
import { EMOJI, type EmojiGroup } from '../emoji';
import { plain } from '../format';
import { t } from '../i18n';
import { isPicture } from './file';
import { useCloser } from '../menu';
import { useStore, useValue } from '../store';

interface EmojiPanelProps {
  stickersOnly: boolean;
  onChoose: (emoji: string) => void;
  onSticker: (name: string) => void;
  onClose: () => void;
}

/** One's own stickers. A press sends one, or takes it away while they are tidied. */
function Stickers({ onSticker }: { onSticker: (name: string) => void }) {
  const store = useStore();
  const { backend } = store;
  const [names, setNames] = useState<string[]>([]);
  const [isTidying, setTidying] = useState(false);
  const readThem = () => store.attempt(backend.stickers().then(setNames));
  useEffect(() => void readThem(), []);
  const addFiles = async () => {
    await store.attempt(
      backend.pickFiles().then(async (picked) => {
        try {
          for (const file of picked.filter((file) => isPicture(file.name))) await backend.addSticker(file.token);
        } finally {
          await backend.forgetFiles(picked.map((file) => file.token));
        }
      }),
    );
    await readThem();
  };
  const remove = async (name: string) => {
    await store.attempt(backend.removeSticker(name));
    await readThem();
  };
  return (
    <section class="stickers">
      <h3>{t.stickers.title}</h3>
      <div>
        {names.map((name, index) => (
          <button
            key={name}
            type="button"
            class={isTidying ? 'tidied' : undefined}
            aria-label={(isTidying ? t.stickers.remove : t.stickers.send)(index + 1)}
            onClick={() => (isTidying ? void remove(name) : onSticker(name))}
          >
            <img src={backend.pictureUrl(`sticker-${name}`)} alt="" loading="lazy" />
          </button>
        ))}
      </div>
      <p>
        <button type="button" class="link" onClick={() => void addFiles()}>
          {t.stickers.add}
        </button>
        {names.length > 0 && (
          <button type="button" class="link" aria-pressed={isTidying} onClick={() => setTidying(!isTidying)}>
            {isTidying ? t.stickers.done : t.stickers.tidy}
          </button>
        )}
      </p>
    </section>
  );
}

/** What was copied while the app runs, if the user has it remembered. */
function Copied({ onChoose }: { onChoose: (text: string) => void }) {
  const copied = useValue((state) => state.copied);
  if (copied.length === 0) return null;
  return (
    <section class="copied">
      <h3>{t.copies.title}</h3>
      {copied.map((text) => (
        <button key={text} type="button" onClick={() => onChoose(text)}>
          {plain(text)}
        </button>
      ))}
    </section>
  );
}

/** Stays open, because several often follow each other. */
export function EmojiPanel({ stickersOnly, onChoose, onSticker, onClose }: EmojiPanelProps) {
  const store = useStore();
  const element = useRef<HTMLDivElement>(null);
  // The order does not change under the pointer.
  const recent = useRef(store.state.shelf.emoji).current;
  useCloser(true, onClose);
  useEffect(() => {
    const press = (event: PointerEvent) => {
      const target = event.target as Element;
      if (!element.current!.contains(target) && !target.closest('.smile')) onClose();
    };
    addEventListener('pointerdown', press);
    return () => removeEventListener('pointerdown', press);
  }, []);
  const section = (title: string, emoji: string[]) => (
    <section key={title}>
      <h3>{title}</h3>
      <div>
        {emoji.map((one) => (
          <button
            key={one}
            type="button"
            aria-label={t.emoji.insert(one)}
            onClick={() => {
              store.usedEmoji(one);
              onChoose(one);
            }}
          >
            {one}
          </button>
        ))}
      </div>
    </section>
  );
  return (
    <div class={stickersOnly ? 'emoji only' : 'emoji'} ref={element} role="group" aria-label={stickersOnly ? t.stickers.title : t.emoji.title}>
      <Stickers onSticker={onSticker} />
      <Copied onChoose={onChoose} />
      {!stickersOnly && recent.length > 0 && section(t.emoji.recent, recent)}
      {!stickersOnly && (Object.keys(EMOJI) as EmojiGroup[]).map((group) => section(t.emoji.groups[group], EMOJI[group]))}
    </div>
  );
}
