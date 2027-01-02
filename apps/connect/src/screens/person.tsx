import { useEffect, useState } from 'preact/hooks';
import { fingerprint, nowSeconds, plain, presence } from '../format';
import { canScan, isRefusal } from '../scan';
import { t } from '../i18n';
import { useStore, useValue } from '../store';
import { Confirm, Face, Icon, PageHead, QrPicture } from '../ui';
import { Scanner } from './add';
import { FileDialog } from './export';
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

/** In a code for the camera, so that an invite is not taken for a safety number. */
const SAFETY_CODE = 'connect-safety:';

/**
 * How to make sure that this is the right person. Once they have proven their second key, by the
 * safety number of both, before that by the fingerprint of their profile.
 */
function Keys({ contact, quantumSafe }: { contact: string; quantumSafe: boolean }) {
  const store = useStore();
  const { backend } = store;
  const [number, setNumber] = useState<string | null>(null);
  const [shown, setShown] = useState<'nothing' | 'code' | 'camera'>('nothing');
  const [problem, setProblem] = useState('');
  const isVerified = useValue((state) => state.shelf.verified.includes(contact));
  useEffect(() => {
    void backend.safetyNumber(contact).then(setNumber, () => {});
  }, [contact, quantumSafe]);

  if (number === null) {
    return (
      <section class="box">
        <h2>{t.person.fingerprint}</h2>
        <p class="print">{fingerprint(contact)}</p>
        <p class="hint">{t.person.fingerprintText}</p>
        <p class="hint">{t.safety.unknown}</p>
      </section>
    );
  }
  const compare = (found: string) => {
    setShown('nothing');
    if (found !== SAFETY_CODE + number) return setProblem(t.safety.different);
    setProblem('');
    if (!isVerified) store.toggleVerified(contact);
  };
  return (
    <section class="box">
      <h2>{t.safety.title}</h2>
      <ol class="safety" aria-label={t.safety.title}>
        {number.split(' ').map((group, index) => (
          <li key={index}>{group}</li>
        ))}
      </ol>
      <p class="hint">{t.safety.text}</p>
      {isVerified && (
        <p class="meta on" role="status">
          {t.safety.verified}
        </p>
      )}
      <p class="error" role="alert">
        {problem}
      </p>
      {shown === 'code' && <QrPicture text={SAFETY_CODE + number} label={t.safety.code} />}
      {shown === 'camera' && (
        <Scanner
          onFound={compare}
          onFailed={(failure) => {
            setShown('nothing');
            setProblem(isRefusal(failure) ? t.add.scanRefused : t.add.scanFailed);
          }}
          onCancel={() => setShown('nothing')}
        />
      )}
      <button type="button" class="big quiet" onClick={() => setShown(shown === 'code' ? 'nothing' : 'code')}>
        <Icon name="qr" />
        {shown === 'code' ? t.safety.hideCode : t.safety.showCode}
      </button>
      {canScan() && shown !== 'camera' && (
        <button type="button" class="big quiet" onClick={() => setShown('camera')}>
          <Icon name="camera" />
          {t.safety.scan}
        </button>
      )}
      <button type="button" class={isVerified ? 'big quiet' : 'big go'} onClick={() => store.toggleVerified(contact)}>
        {isVerified ? t.safety.unmark : t.safety.mark}
      </button>
    </section>
  );
}

export function PersonPage({ contact }: { contact: string }) {
  const store = useStore();
  const { backend } = store;
  const person = useValue((state) => state.overview?.people.find((entry) => entry.id === contact));
  const [asked, setAsked] = useState<'block' | 'clear' | 'remove' | 'export' | null>(null);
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
          {person.about && (
            <p class="said">
              <bdi>{plain(person.about)}</bdi>
            </p>
          )}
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
          {!backend.isPhone() && (
            <button type="button" class="big quiet" onClick={() => void store.popOut(contact, name)}>
              {t.chat.popOut}
            </button>
          )}
          <button type="button" class="big quiet" onClick={() => store.push({ kind: 'media', talk: contact })}>
            {t.media.title}
          </button>
          <NameField label={t.person.name} name={person.name} onSave={rename} />
          <Keys contact={contact} quantumSafe={person.quantumSafe} />
          {person.blocked ? (
            <button type="button" class="big quiet" onClick={() => void store.attempt(backend.unblockContact(contact))}>
              {t.person.unblock}
            </button>
          ) : (
            <button type="button" class="big quiet" onClick={() => setAsked('block')}>
              {t.person.block}
            </button>
          )}
          <button type="button" class="big quiet" onClick={() => setAsked('export')}>
            {t.exports.chat}
          </button>
          <button type="button" class="big quiet" onClick={() => setAsked('clear')}>
            {t.person.clear}
          </button>
          <button type="button" class="big quiet" onClick={() => setAsked('remove')}>
            {t.person.remove}
          </button>
        </div>
      </div>
      {asked === 'export' && (
        <FileDialog
          title={t.exports.chat}
          text={t.exports.chatText}
          isOptional
          action={t.exports.save}
          run={(password) => backend.exportChat(contact, name, password)}
          onClose={close}
        />
      )}
      {asked === 'block' && (
        <Confirm
          title={t.person.blockTitle(name)}
          text={t.person.blockText}
          action={t.person.block}
          onConfirm={() => void store.attempt(backend.blockContact(contact))}
          onClose={close}
        />
      )}
      {asked === 'clear' && (
        <Confirm
          title={t.person.clearTitle(name)}
          text={t.person.clearText}
          action={t.person.clear}
          onConfirm={() => void store.attempt(backend.clearChat(contact).then(() => store.toast(t.person.cleared)))}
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
