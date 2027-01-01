// What still waits for its recipient, in one list.

import { useEffect, useState } from 'preact/hooks';
import type { Found } from '../backend/types';
import { listTime, nowSeconds, plain } from '../format';
import { errorText, t } from '../i18n';
import { unstyled } from '../links';
import { useStore } from '../store';
import { Confirm, Face, IconButton, PageHead } from '../ui';

export function OutboxPage() {
  const store = useStore();
  const [waiting, setWaiting] = useState<Found[] | null>(null);
  const [cancelled, setCancelled] = useState<Found | null>(null);
  useEffect(() => {
    const read = () =>
      void store.backend.waiting().then(setWaiting, (error) => store.toast(errorText(error)));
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
