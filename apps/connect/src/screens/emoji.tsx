import { useEffect, useRef } from 'preact/hooks';
import { EMOJI, type EmojiGroup } from '../emoji';
import { t } from '../i18n';
import { useCloser } from '../menu';
import { useStore } from '../store';

interface EmojiPanelProps {
  onChoose: (emoji: string) => void;
  onClose: () => void;
}

/** Stays open, because several often follow each other. */
export function EmojiPanel({ onChoose, onClose }: EmojiPanelProps) {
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
    <div class="emoji" ref={element} role="group" aria-label={t.emoji.title}>
      {recent.length > 0 && section(t.emoji.recent, recent)}
      {(Object.keys(EMOJI) as EmojiGroup[]).map((group) => section(t.emoji.groups[group], EMOJI[group]))}
    </div>
  );
}
