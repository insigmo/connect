// What still waits for its recipient, in one list.

import { useEffect, useState } from 'preact/hooks';
import type { Found, Scheduled } from '../backend/types';
import { dateAndTime, listTime, nowSeconds, plain } from '../format';
import { errorText, t } from '../i18n';
import { unstyled } from '../links';
import { useStore, useValue } from '../store';
import { groupKey } from '../talk';
import { Confirm, Face, IconButton, PageHead } from '../ui';
import { groupName } from './groups';

export function OutboxPage() {
  const store = useStore();
  const [waiting, setWaiting] = useState<Found[] | null>(null);
  const [cancelled, setCancelled] = useState<Found | null>(null);
  const [planned, setPlanned] = useState<Scheduled[]>([]);
  const overview = useValue((state) => state.overview);
  const readPlanned = () => void store.backend.scheduled().then(setPlanned, (error) => store.toast(errorText(error)));
  const talkName = (talk: string) => {
    const group = overview?.groups.find((entry) => groupKey(entry.id) === talk);
    return group ? groupName(group) : store.nameOf(talk);
  };
  const unplan = async (id: string) => {
    if (await store.attempt(store.backend.unschedule(id))) readPlanned();
  };
  useEffect(() => {
    const read = () => {
      void store.backend.waiting().then(setWaiting, (error) => store.toast(errorText(error)));
      readPlanned();
    };
    read();
    return store.onConversation(read);
  }, []);
  const words = ({ text, files }: Found['message']) =>
    plain(unstyled(text) || files.map(({ name }) => name).join(', '));

  return (
    <>
      <PageHead title={t.outbox.title} />
      <div class="scroll">
        <div class="pad">
          {planned.length > 0 && (
            <>
              <h2 class="hint">{t.later.waiting}</h2>
              <ul class="found-list waiting-messages planned">
                {planned.map((entry) => (
                  <li key={entry.id}>
                    <span class="one">
                      <strong>
                        <bdi>{talkName(entry.talk)}</bdi>
                        <time>{dateAndTime(entry.at)}</time>
                        {entry.repeat && entry.repeat !== 'never' && <small> {t.later.repeats[entry.repeat]}</small>}
                      </strong>
                      <span class="last">{plain(unstyled(entry.text))}</span>
                    </span>
                    <IconButton icon="trash" label={t.later.cancel} onClick={() => void unplan(entry.id)} />
                  </li>
                ))}
              </ul>
            </>
          )}
          <p class="hint">{t.outbox.text}</p>
          {waiting?.length === 0 && <p class="hint">{t.outbox.nothing}</p>}
          <ul class="found-list waiting-messages">
            {waiting?.map((entry) => (
              <li key={entry.message.id}>
                <button
                  type="button"
                  onClick={() => store.push({ kind: 'chat', contact: entry.contact, at: entry.message.position })}
                >
                  <Face id={entry.contact} name={store.nameOf(entry.contact)} />
                  <span>
                    <strong>
                      <bdi>{store.nameOf(entry.contact)}</bdi>
                      <time>{listTime(entry.message.storedAt, nowSeconds())}</time>
                    </strong>
                    <span class="last">{words(entry.message)}</span>
                  </span>
                </button>
                <IconButton icon="trash" label={t.outbox.cancel} onClick={() => setCancelled(entry)} />
              </li>
            ))}
          </ul>
        </div>
      </div>
      {cancelled && (
        <Confirm
          title={t.outbox.cancelTitle}
          text={t.outbox.cancelText}
          action={t.outbox.cancel}
          onConfirm={() => void store.attempt(store.backend.remove(cancelled.contact, cancelled.message.id))}
          onClose={() => setCancelled(null)}
        />
      )}
    </>
  );
}
