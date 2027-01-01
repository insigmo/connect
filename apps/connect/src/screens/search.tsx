import { useEffect, useRef, useState } from 'preact/hooks';
import type { Found, Period } from '../backend/types';
import { listTime, nowSeconds, plain } from '../format';
import { errorText, t } from '../i18n';
import { unstyled } from '../links';
import { useStore } from '../store';
import { Face, PageHead } from '../ui';
import { isVoice } from '../voice';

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

interface Search {
  /** Nothing before the first answer. */
  found: Found[] | null;
  hasMore: boolean;
  more: () => void;
}

const ANY_TIME: Period = { since: null, until: null };

/** Midnight here of a day of a date field, or of the day that is `later` days after it. */
export function midnight(day: string, later = 0): number | null {
  const [year, month, date] = day.split('-').map(Number);
  return year && month && date ? new Date(year, month - 1, date + later).getTime() / 1000 : null;
}

/** Messages with the words of `query`, of one person or of all. */
export function useSearch(query: string, contact: string | null, { since, until }: Period = ANY_TIME): Search {
  const store = useStore();
  const [found, setFound] = useState<Found[] | null>(null);
  const [hasMore, setHasMore] = useState(false);
  const latest = useRef('');
  const asked = JSON.stringify([query, since, until]);

  const read = async (before: number | null, known: Found[]) => {
    const wanted = asked;
    try {
      const period: [Period?] = since === null && until === null ? [] : [{ since, until }];
      const page = await store.backend.search(query, contact, before, ...period);
      // The user may have typed on in the meantime.
      if (latest.current !== wanted) return;
      setFound([...known, ...page]);
      setHasMore(page.length === FOUND_PAGE);
    } catch (error) {
      store.toast(errorText(error));
    }
  };

  useEffect(() => {
    latest.current = asked;
    if (!query.trim() && since === null && until === null) {
      setFound(null);
      return;
    }
    const timer = setTimeout(() => void read(null, []), PAUSE_MS);
    return () => clearTimeout(timer);
  }, [asked]);

  return { found, hasMore, more: () => found && void read(found.at(-1)!.message.position, found) };
}

interface MessagesProps {
  search: Search;
  query: string;
  /** The search stands in the list, so that a message takes the place of the open page. */
  isFromList?: boolean;
}

export function Messages({ search: { found, hasMore, more }, query, isFromList = false }: MessagesProps) {
  const store = useStore();
  if (!found || found.length === 0) return null;
  const open = ({ contact, message }: Found) => {
    const page = { kind: 'chat', contact, at: message.position } as const;
    if (isFromList) store.open(page);
    else store.push(page);
  };
  return (
    <>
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
                  {excerpt([unstyled(entry.message.text), ...entry.message.files.map(({ name }) => (isVoice(name) ? t.voice.title : name))].join(' '), query)}
                </span>
              </span>
            </button>
          </li>
        ))}
      </ul>
      {hasMore && (
        <button type="button" class="big quiet" onClick={more}>
          {t.search.more}
        </button>
      )}
    </>
  );
}

export function SearchPage({ contact }: { contact: string | null }) {
  const store = useStore();
  const [query, setQuery] = useState('');
  const [from, setFrom] = useState('');
  const [to, setTo] = useState('');
  const search = useSearch(query, contact, { since: midnight(from), until: midnight(to, 1) });
  const day = (label: string, value: string, change: (value: string) => void) => (
    <label>
      <span>{label}</span>
      <input type="date" class="field" value={value} onInput={(event) => change(event.currentTarget.value)} />
    </label>
  );
  return (
    <>
      <PageHead title={contact ? t.search.titleIn(store.nameOf(contact)) : t.search.title} />
      <div class="scroll">
        <div class="pad">
          <input
            type="search"
            class="field"
            autofocus
            placeholder={t.search.placeholder}
            aria-label={t.search.placeholder}
            value={query}
            onInput={(event) => setQuery(event.currentTarget.value)}
          />
          <div class="period">
            {day(t.search.from, from, setFrom)}
            {day(t.search.to, to, setTo)}
          </div>
          <div role="status">
            {!search.found && <p class="hint">{t.search.hint}</p>}
            {search.found?.length === 0 && <p class="hint">{t.search.nothing}</p>}
          </div>
          <Messages search={search} query={query} />
        </div>
      </div>
    </>
  );
}
