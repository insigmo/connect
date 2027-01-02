import { useEffect, useState } from 'preact/hooks';
import type { NetworkReport } from '../backend/types';
import { plain } from '../format';
import { t } from '../i18n';
import { useStore, useValue } from '../store';

/** Which servers are in use, how the contacts are reached, and one's own servers. */
export function NetworkSection() {
  const store = useStore();
  const network = useValue((state) => state.network);
  const people = useValue((state) => state.overview?.people);
  const [report, setReport] = useState<NetworkReport | null>(null);
  const [own, setOwn] = useState('');
  const read = () => store.attempt(store.backend.networkReport().then(setReport));
  // What is being written must not be replaced when the rest is read again.
  useEffect(() => void store.attempt(store.backend.networkReport().then((fresh) => (setReport(fresh), setOwn(fresh.own)))), [network]);
  if (!report) return null;

  const save = async (event: Event) => {
    event.preventDefault();
    if (!(await store.attempt(store.backend.setRelays(own)))) return;
    setOwn(own.trim());
    setReport({ ...report, own: own.trim() });
    store.toast(t.net.saved);
  };
  const search = async (local: boolean) => {
    if (!(await store.attempt(store.backend.setLocalDiscovery(local)))) return;
    setReport({ ...report, local });
    store.toast(t.net.saved);
  };
  const findMoved = async (moved: boolean) => {
    if (!(await store.attempt(store.backend.setFindMoved(moved)))) return;
    setReport({ ...report, moved });
    store.toast(t.net.saved);
  };
  const name = (contact: string) => plain(people?.find((person) => person.id === contact)?.name ?? '');
  return (
    <>
      <section class="box">
        <h2>{t.net.now}</h2>
        <p>{t.net.states[network]}</p>
        {report.public && <p class="hint">{t.me.publicServers}</p>}
        {report.relays.map((address) => (
          <p key={address} class="hint address">
            <bdi>{address}</bdi>
          </p>
        ))}
      </section>
      <section class="box">
        <h2>{t.net.links}</h2>
        {report.links.length === 0 && <p class="hint">{t.net.noLinks}</p>}
        <ul class="links">
          {report.links.map((link) => (
            <li key={link.contact}>
              <strong>
                <bdi>{name(link.contact)}</bdi>
              </strong>
              <small>
                {link.server ? t.net.relayed(link.server) : t.net.direct}, {t.net.delay(link.delay)}
              </small>
            </li>
          ))}
        </ul>
        <button type="button" class="link" onClick={() => void read()}>
          {t.net.refresh}
        </button>
      </section>
      {/* A phone cannot: see the network crate. */}
      {!store.backend.isPhone() && (
        <section class="box">
          <label class="toggle">
            <span>{t.net.local}</span>
            <input type="checkbox" checked={report.local} onChange={(event) => void search(event.currentTarget.checked)} />
          </label>
          <p class="hint">{t.net.localText}</p>
        </section>
      )}
      <section class="box">
        <label class="toggle">
          <span>{t.net.moved}</span>
          <input type="checkbox" checked={report.moved} onChange={(event) => void findMoved(event.currentTarget.checked)} />
        </label>
        <p class="hint">{t.net.movedText}</p>
      </section>
      <form class="box" onSubmit={(event) => void save(event)}>
        <h2>
          <label for="relays">{t.net.own}</label>
        </h2>
        <textarea
          id="relays"
          class="field"
          rows={3}
          spellcheck={false}
          placeholder="https://relay.example.org"
          value={own}
          onInput={(event) => setOwn(event.currentTarget.value)}
        />
        <p class="hint">{report.fixed ? t.net.fixed : t.net.ownText}</p>
        <button type="submit" class="big quiet" disabled={own.trim() === report.own}>
          {t.common.save}
        </button>
      </form>
    </>
  );
}
