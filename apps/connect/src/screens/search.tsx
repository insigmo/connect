import { useEffect, useRef, useState } from 'preact/hooks';
import type { Found } from '../backend/types';
import { listTime, nowSeconds, plain } from '../format';
import { errorText, t } from '../i18n';
import { useStore } from '../store';
import { Face, PageHead } from '../ui';

const PAUSE_MS = 200;
/** The Rust side returns at most this many at once. */
const FOUND_PAGE = 50;

/** The part of a long message around the first word that was searched for. */
export function excerpt(text: string, query: string): string {
  const clean = plain(text.replace(/\s+/g, ' '));
  const [word = ''] = query.trim().toLocaleLowerCase(t.locale).split(/\s+/);
  const index = clean.toLocaleLowerCase(t.locale).indexOf(word);
  return index > 60 ? `…${clean.slice(index - 40)}` : clean;
}

export function SearchPage({ contact }: { contact: string | null }) {
  const store = useStore();
  const [query, setQuery] = useState('');
  const [found, setFound] = useState<Found[] | null>(null);
  const [hasMore, setHasMore] = useState(false);
  const latest = useRef('');

  const read = async (before: number | null, known: Found[]) => {
    const wanted = query;
    try {
      const page = await store.backend.search(wanted, contact, before);
      // The user may have typed on in the meantime.
      if (latest.current !== wanted) return;
      setFound([...known, ...page]);
      setHasMore(page.length === FOUND_PAGE);
    } catch (error) {
      store.toast(errorText(error));
    }
  };

  useEffect(() => {
    latest.current = query;
    if (!query.trim()) {
      setFound(null);
      return;
    }
    const timer = setTimeout(() => void read(null, []), PAUSE_MS);
    return () => clearTimeout(timer);
  }, [query]);

  const open = ({ contact: from, message }: Found) =>
    store.push({ kind: 'chat', contact: from, at: message.position });

  return (
    <>
      <PageHead title={contact ? t.search.titleIn(store.nameOf(contact)) : t.search.title} />
      <div class="scroll">
        <div class="pad">
          <input
            type="search"
            class="field"
            placeholder={t.search.placeholder}
            aria-label={t.search.placeholder}
            value={query}
            onInput={(event) => setQuery(event.currentTarget.value)}
          />
          <div role="status">
            {!found && <p class="hint">{t.search.hint}</p>}
            {found?.length === 0 && <p class="hint">{t.search.nothing}</p>}
          </div>
          {found && found.length > 0 && (
            <ul class="found-list">
              {found.map((entry) => (
                <li key={entry.message.position}>
                  <button type="button" onClick={() => open(entry)}>
                    <Face id={entry.contact} name={store.nameOf(entry.contact)} />
                    <span>
                      <strong>
                        <bdi>{store.nameOf(entry.contact)}</bdi>
                        <time>{listTime(entry.message.storedAt, nowSeconds())}</time>
                      </strong>
                      <span class="last">
                        {entry.message.mine && t.people.you}
                        {excerpt([entry.message.text, ...entry.message.files.map((file) => file.name)].join(' '), query)}
                      </span>
                    </span>
                  </button>
                </li>
              ))}
            </ul>
          )}
          {hasMore && found && (
            <button type="button" class="big quiet" onClick={() => void read(found.at(-1)!.message.position, found)}>
              {t.search.more}
            </button>
          )}
        </div>
      </div>
    </>
  );
}
