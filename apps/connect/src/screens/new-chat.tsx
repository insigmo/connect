import { useState } from 'preact/hooks';
import { nowSeconds, plain, presence } from '../format';
import { t } from '../i18n';
import { useStore, useValue } from '../store';
import { Face, Icon, type IconName, PageHead } from '../ui';
import { SearchField } from './people';

/** Whom to write to: somebody known, somebody new, or several at once. */
export function NewChatPage() {
  const store = useStore();
  const people = useValue((state) => state.overview?.people) ?? [];
  const [query, setQuery] = useState('');
  const wanted = query.trim().toLocaleLowerCase(t.locale);
  const known = people
    .filter((person) => !person.blocked && plain(person.name).toLocaleLowerCase(t.locale).includes(wanted))
    .sort((a, b) => a.name.localeCompare(b.name, t.locale));
  const openSaved = () =>
    store.attempt(
      store.backend.savedMessages().then(async (group) => {
        // The list must know it before its page opens.
        await store.refresh();
        store.open({ kind: 'group', group });
      }),
    );
  const ways: { icon: IconName; label: string; run: () => void }[] = [
    { icon: 'qr', label: t.people.add, run: () => store.push({ kind: 'share' }) },
    { icon: 'link', label: t.people.haveInvite, run: () => store.push({ kind: 'add', link: '' }) },
    { icon: 'file', label: t.give.entry, run: () => store.push({ kind: 'give' }) },
    { icon: 'people', label: t.group.create, run: () => store.push({ kind: 'newGroup' }) },
    { icon: 'bookmark', label: t.saved.title, run: () => void openSaved() },
  ];
  return (
    <>
      <PageHead title={t.people.newChat} />
      <div class="scroll">
        <div class="pad">
          <div class="row-list">
            {ways.map(({ icon, label, run }) => (
              <button key={icon} type="button" class="row-button" onClick={run}>
                <Icon name={icon} />
                <span>
                  <strong>{label}</strong>
                </span>
                <Icon name="next" />
              </button>
            ))}
          </div>
          {people.length > 0 && (
            <section class="box">
              <h2>{t.people.contacts}</h2>
              {people.length > 7 && <SearchField label={t.people.contacts} value={query} onChange={setQuery} />}
              <ul class="contacts">
                {known.map(({ id, name, online, seenAt }) => (
                  <li key={id}>
                    <button type="button" onClick={() => store.open({ kind: 'chat', contact: id })}>
                      <Face id={id} name={plain(name)} />
                      <span>
                        <bdi>{plain(name)}</bdi>
                        <small class={online ? 'on' : undefined}>{presence({ online, seenAt }, nowSeconds())}</small>
                      </span>
                    </button>
                  </li>
                ))}
              </ul>
            </section>
          )}
        </div>
      </div>
    </>
  );
}
