import { useEffect, useState } from 'preact/hooks';
import { fingerprint, nowSeconds, plain, presence } from '../format';
import { t } from '../i18n';
import { useStore, useValue } from '../store';
import { Confirm, Face, Icon, PageHead } from '../ui';
import { NAME_LENGTH } from './start';

/** A name with a button to save it. */
export function NameField({ label, name, onSave }: { label: string; name: string; onSave: (name: string) => Promise<void> }) {
  const [value, setValue] = useState(name);
  useEffect(() => setValue(name), [name]);
  const trimmed = value.trim();
  return (
    <form
      class="name-field"
      onSubmit={(event) => {
        event.preventDefault();
        if (trimmed && trimmed !== name) void onSave(trimmed);
      }}
    >
      <label>
        <span>{label}</span>
        <input
          type="text"
          class="field"
          maxLength={NAME_LENGTH}
          autocomplete="off"
          value={value}
          onInput={(event) => setValue(event.currentTarget.value)}
        />
      </label>
      {value !== name && (
        <button type="submit" class="big go" disabled={!trimmed || trimmed === name}>
          {t.common.save}
        </button>
      )}
    </form>
  );
}

export function PersonPage({ contact }: { contact: string }) {
  const store = useStore();
  const { backend } = store;
  const person = useValue((state) => state.overview?.people.find((entry) => entry.id === contact));
  const [asked, setAsked] = useState<'block' | 'remove' | null>(null);
  useEffect(() => {
    if (!person) store.closePages();
  }, [!person]);
  if (!person) return null;
  const name = plain(person.name);

  const rename = async (newName: string) => {
    if (await store.attempt(backend.renameContact(contact, newName))) store.toast(t.person.renamed);
  };
  const close = () => setAsked(null);
  const isMuted = useValue((state) => state.shelf.muted.includes(contact));

  return (
    <>
      <PageHead title={t.person.title} />
      <div class="scroll">
        <div class="pad">
          <div class="who large">
            <Face id={contact} name={name} />
            <div>
              <h2>
                <bdi>{name}</bdi>
              </h2>
              <p class={person.online ? 'meta on' : 'meta'}>{presence(person, nowSeconds())}</p>
            </div>
          </div>
          <div class="quick">
            <button type="button" disabled={person.blocked} onClick={() => void store.startCall(contact, false)}>
              <Icon name="phone" />
              {t.chat.call}
            </button>
            <button type="button" disabled={person.blocked} aria-label={t.chat.video} onClick={() => void store.startCall(contact, true)}>
              <Icon name="video" />
              {t.person.video}
            </button>
            <button type="button" onClick={() => store.push({ kind: 'search', contact })}>
              <Icon name="search" />
              {t.person.search}
            </button>
            <button type="button" aria-pressed={isMuted} onClick={() => store.toggleMuted(contact)}>
              <Icon name={isMuted ? 'mute' : 'bell'} />
              {isMuted ? t.person.muted : t.person.sound}
            </button>
          </div>
          <NameField label={t.person.name} name={person.name} onSave={rename} />
          <section class="box">
            <h2>{t.person.fingerprint}</h2>
            <p class="print">{fingerprint(contact)}</p>
            <p class="hint">{t.person.fingerprintText}</p>
            <p class="hint">{person.quantumSafe ? t.person.quantumSafe : t.person.quantumUnknown}</p>
          </section>
          {person.blocked ? (
            <button type="button" class="big quiet" onClick={() => void store.attempt(backend.unblockContact(contact))}>
              {t.person.unblock}
            </button>
          ) : (
            <button type="button" class="big quiet" onClick={() => setAsked('block')}>
              {t.person.block}
            </button>
          )}
          <button type="button" class="big quiet" onClick={() => setAsked('remove')}>
            {t.person.remove}
          </button>
        </div>
      </div>
      {asked === 'block' && (
        <Confirm
          title={t.person.blockTitle(name)}
          text={t.person.blockText}
          action={t.person.block}
          onConfirm={() => void store.attempt(backend.blockContact(contact))}
          onClose={close}
        />
      )}
      {asked === 'remove' && (
        <Confirm
          title={t.person.removeTitle(name)}
          text={t.person.removeText}
          action={t.person.remove}
          onConfirm={() => void store.attempt(backend.removeContact(contact).then(() => store.forgetTalk(contact)))}
          onClose={close}
        />
      )}
    </>
  );
}
