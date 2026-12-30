// The search inside of a conversation, above its messages.

import { useEffect, useRef, useState } from 'preact/hooks';
import { t } from '../i18n';
import { useCloser } from '../menu';
import { IconButton } from '../ui';
import { useSearch } from './search';

interface FindBarProps {
  contact: string;
  /** Shows a message, and which words to mark. */
  onFound: (position: number) => void;
  onQuery: (query: string) => void;
  onClose: () => void;
}

export function FindBar({ contact, onFound, onQuery, onClose }: FindBarProps) {
  const [query, setQuery] = useState('');
  const [index, setIndex] = useState(0);
  const { found, hasMore, more } = useSearch(query, contact);
  const count = found?.length ?? 0;
  const field = useRef<HTMLInputElement>(null);
  useCloser(true, onClose);
  useEffect(() => field.current?.focus(), []);

  /** The newest is the first one, so an older one is further on. */
  const show = (next: number) => {
    const entry = found?.[next];
    if (!entry) return;
    setIndex(next);
    onFound(entry.message.position);
    if (hasMore && next === count - 1) more();
  };
  const newest = found?.[0]?.message.position;
  useEffect(() => show(0), [query, newest]);

  return (
    <div class="chead find-bar" role="search">
      <input
        ref={field}
        type="search"
        class="field"
        autocomplete="off"
        enterkeyhint="search"
        placeholder={t.search.placeholder}
        aria-label={t.chat.search}
        value={query}
        onInput={(event) => {
          setQuery(event.currentTarget.value);
          onQuery(event.currentTarget.value);
        }}
        onKeyDown={(event) => {
          const direction = event.key === 'ArrowUp' || (event.key === 'Enter' && !event.shiftKey) ? 1 : event.key === 'ArrowDown' || event.key === 'Enter' ? -1 : 0;
          if (direction === 0) return;
          event.preventDefault();
          show(index + direction);
        }}
      />
      <p role="status">{found && (count === 0 ? t.search.nothing : t.search.place(index + 1, count, hasMore))}</p>
      <IconButton icon="up" label={t.search.older} disabled={index >= count - 1} onClick={() => show(index + 1)} />
      <IconButton icon="down" label={t.search.newer} disabled={index === 0} onClick={() => show(index - 1)} />
      <IconButton icon="close" label={t.search.close} onClick={onClose} />
    </div>
  );
}
