// The pages behind the rows of the settings.

import { useEffect, useRef, useState } from 'preact/hooks';
import { ACCENTS, onColour } from '../accent';
import type { Look, NoticeAccess, Notices, Privacy, Settings, Theme } from '../backend/types';
import { PasswordBoxes } from './password';
import { fileSize, fingerprint, plain } from '../format';
import { chooseLanguage, chosenLanguage, type Language, t } from '../i18n';
import { shrunk } from '../photo';
import { NetworkSection } from './network';
import { type Action, ACTIONS, chordOf, DEFAULTS, rebind, spell as spellChord } from '../shortcuts';
import { type Section, useStore, useValue } from '../store';
import { Choice, Face, PageHead } from '../ui';
import { BackupBox } from './backup';
import { FileDialog } from './export';
import { NameField } from './person';

const MIB = 1024 * 1024;
const LIMITS = [0, 10 * MIB, 100 * MIB, 1024 * MIB];

export const limitText = (bytes: number) => (bytes === 0 ? t.me.limitNever : t.me.limitUpTo(fileSize(bytes)));

export function SectionPage({ section }: { section: Section }) {
  const settings = useValue((state) => state.settings);
  if (!settings) return null;
  return (
    <>
      <PageHead title={t.me.sections[section]} />
      <div class="scroll">
        <div class="pad">
          {section === 'profile' && <Profile settings={settings} />}
          {section === 'notices' && <NoticesSection settings={settings} />}
          {section === 'privacy' && <PrivacySection settings={settings} />}
          {section === 'look' && <Looks />}
          {section === 'files' && <Files settings={settings} />}
          {section === 'files' && <OpenExport />}
          {section === 'keys' && <Keys />}
          {section === 'blocked' && <Blocked />}
          {section === 'backup' && <BackupBox />}
          {section === 'network' && <NetworkSection />}
          {section === 'about' && <About settings={settings} />}
        </div>
      </div>
    </>
  );
}

function Profile({ settings }: { settings: Settings }) {
  const store = useStore();
  const { backend } = store;
  const picker = useRef<HTMLInputElement>(null);
  const showPhoto = async (jpeg: Promise<Uint8Array>) => {
    if (!(await store.attempt(jpeg.then((bytes) => backend.setPhoto(bytes))))) return;
    await store.attempt(backend.settings().then((fresh) => store.set({ settings: fresh })));
  };
  const rename = async (name: string) => {
    if (!(await store.attempt(backend.setName(name)))) return;
    store.set({ settings: { ...settings, name } });
    store.toast(t.me.nameSaved);
  };
  return (
    <>
      <section class="box">
        <NameField label={t.me.name} name={settings.name} onSave={rename} />
        <p class="hint">{t.me.nameText}</p>
      </section>
      <section class="box">
        <div class="who">
          <Face id={settings.id} name={plain(settings.name)} />
          <h2>{t.me.photo}</h2>
        </div>
        <button type="button" class="big quiet" onClick={() => picker.current?.click()}>
          {t.me.choosePhoto}
        </button>
        <input
          ref={picker}
          type="file"
          accept="image/*"
          hidden
          onChange={(event) => {
            const input = event.currentTarget;
            const file = input.files?.[0];
            // The same file can be chosen again.
            input.value = '';
            if (file) void showPhoto(shrunk(file));
          }}
        />
        {settings.photo && (
          <button type="button" class="link" onClick={() => void showPhoto(Promise.resolve(new Uint8Array()))}>
            {t.me.removePhoto}
          </button>
        )}
        <p class="hint">{t.me.photoText}</p>
      </section>
      <Words settings={settings} />
      <section class="box">
        <h2>{t.me.fingerprint}</h2>
        <p class="print">{fingerprint(settings.id)}</p>
      </section>
    </>
  );
}

/** A few words that contacts see beside the name. */
function Words({ settings }: { settings: Settings }) {
  const store = useStore();
  const [text, setText] = useState(settings.about);
  const save = async (event: Event) => {
    event.preventDefault();
    const about = text.trim();
    if (!(await store.attempt(store.backend.setAbout(about)))) return;
    store.set({ settings: { ...settings, about } });
    store.toast(t.me.aboutSaved);
  };
  return (
    <form class="box" onSubmit={(event) => void save(event)}>
      <h2>
        <label for="about">{t.me.about}</label>
      </h2>
      <textarea id="about" class="field" rows={3} maxLength={200} value={text} onInput={(event) => setText(event.currentTarget.value)} />
      <p class="hint">{t.me.aboutText}</p>
      <button type="submit" class="big quiet" disabled={text.trim() === settings.about}>
        {t.common.save}
      </button>
    </form>
  );
}

function NoticesSection({ settings }: { settings: Settings }) {
  const store = useStore();
  const { backend } = store;
  const { notices } = settings;
  const closeToTray = useValue((state) => state.closeToTray);
  const [access, setAccess] = useState<NoticeAccess | null>(null);
  // Again when the user comes back from the page of the system.
  useEffect(() => {
    const look = () => void backend.noticeAccess().then(setAccess, () => {});
    look();
    addEventListener('focus', look);
    document.addEventListener('visibilitychange', look);
    return () => {
      removeEventListener('focus', look);
      document.removeEventListener('visibilitychange', look);
    };
  }, [notices]);
  const choose = async (value: Notices) => {
    if (await store.attempt(backend.setNotices(value))) store.set({ settings: { ...settings, notices: value } });
  };
  const ask = (wanted: keyof NoticeAccess) => () => void store.attempt(backend.askNoticeAccess(wanted));
  return (
    <>
      {notices !== 'off' && access && !access.allowed && (
        <section class="box warn">
          <p>{t.notices.refused}</p>
          <button type="button" class="big go" onClick={ask('allowed')}>
            {t.notices.allow}
          </button>
        </section>
      )}
      <section class="box">
        <Choice
          label={t.me.sections.notices}
          value={notices}
          onChange={(value) => void choose(value)}
          options={(['full', 'plain', 'off'] as Notices[]).map((value) => ({ value, label: t.notices.kinds[value] }))}
        />
        <p class="hint">{t.notices.texts[notices]}</p>
        {backend.isPhone() && notices !== 'off' && <p class="hint">{t.notices.phone}</p>}
      </section>
      {!backend.isPhone() && (
        <section class="box">
          <label class="toggle">
            <span>{t.tray.keep}</span>
            <input type="checkbox" checked={closeToTray} onChange={(event) => store.setCloseToTray(event.currentTarget.checked)} />
          </label>
          <p class="hint">{t.tray.keepText}</p>
        </section>
      )}
      {notices !== 'off' && access && !access.awake && (
        <section class="box">
          <p>{t.notices.asleep}</p>
          <button type="button" class="big quiet" onClick={ask('awake')}>
            {t.notices.keepAwake}
          </button>
        </section>
      )}
    </>
  );
}

function PrivacySection({ settings }: { settings: Settings }) {
  const store = useStore();
  const { backend } = store;
  const { privacy } = settings;
  const keepCopies = useValue((state) => state.keepCopies);
  const set = async (next: Privacy) => {
    if (await store.attempt(backend.setPrivacy(next))) store.set({ settings: { ...settings, privacy: next } });
  };
  const toggle = (key: keyof Privacy) => (
    <label class="toggle">
      <span>{t.privacy[key]}</span>
      <input
        type="checkbox"
        checked={privacy[key]}
        onChange={(event) => void set({ ...privacy, [key]: event.currentTarget.checked })}
      />
    </label>
  );
  return (
    <>
      <section class="box">
        <h2 class="vh">{t.me.sections.privacy}</h2>
        {toggle('readReceipts')}
        {toggle('typing')}
        <p class="hint">{t.privacy.text}</p>
      </section>
      <section class="box">
        <label class="toggle">
          <span>{t.copies.keep}</span>
          <input type="checkbox" checked={keepCopies} onChange={(event) => store.setKeepCopies(event.currentTarget.checked)} />
        </label>
        <p class="hint">{t.copies.text}</p>
      </section>
      <PasswordBoxes settings={settings} />
    </>
  );
}

function Looks() {
  const store = useStore();
  const theme = useValue((state) => state.theme);
  const look = useValue((state) => state.look);
  const accent = useValue((state) => state.accent);
  const denseList = useValue((state) => state.denseList);
  return (
    <>
      <section class="box">
        <h2 class="vh">{t.me.look}</h2>
        <div class="looks" role="group" aria-label={t.me.look}>
          {(['poster', 'marshmallow'] as Look[]).map((value) => (
            <button key={value} type="button" aria-pressed={value === look} onClick={() => store.setLook(value)}>
              <span class={`sample ${value}`} aria-hidden="true">
                <i />
                <i />
              </span>
              {t.me.looks[value]}
            </button>
          ))}
        </div>
        <Choice
          label={t.me.theme}
          value={theme}
          onChange={(value) => store.setTheme(value)}
          options={(['system', 'light', 'dark'] as Theme[]).map((value) => ({ value, label: t.me.themes[value] }))}
        />
      </section>
    <section class="box">
      <h2>{t.me.accent}</h2>
      <div class="accents" role="group" aria-label={t.me.accent}>
        <button type="button" class="own" aria-pressed={accent === null} onClick={() => store.setAccent(null)}>
          {t.me.accentOfLook}
        </button>
        {ACCENTS.map((value, index) => (
          <button
            key={value}
            type="button"
            aria-label={t.me.accents[index]}
            aria-pressed={accent === value}
            style={{ background: value, color: onColour(value) }}
            onClick={() => store.setAccent(value)}
          >
            {accent === value && '✓'}
          </button>
        ))}
        <input
          type="color"
          aria-label={t.me.accentFree}
          title={t.me.accentFree}
          value={accent ?? '#7a4fe0'}
          onInput={(event) => store.setAccent(event.currentTarget.value)}
        />
      </div>
      <label class="toggle">
        <span>{t.me.denseList}</span>
        <input type="checkbox" checked={denseList} onChange={(event) => store.setDenseList(event.currentTarget.checked)} />
      </label>
    </section>
      <section class="box">
        <h2>{t.me.language}</h2>
        <Choice
          label={t.me.language}
          value={chosenLanguage()}
          onChange={(value) => chooseLanguage(value)}
          options={(['system', 'ru', 'en'] as Language[]).map((value) => ({ value, label: t.me.languages[value] }))}
        />
      </section>
    </>
  );
}

function Keys() {
  // The names on the keys of a Mac. There the command key with the tabulator changes the program.
  const isMac = /\bMacintosh\b/.test(navigator.userAgent);
  const spell = (key = '') => (isMac ? key.replace(/Ctrl(?! Tab)/, '⌘').replace('Alt', '⌥').replace('Shift', '⇧') : key);
  return (
    <>
      <OwnKeys isMac={isMac} />
      {t.keys.map(({ title, keys }) => (
        <section key={title} class="box">
          <h2>{title}</h2>
          <dl class="keys">
            {keys.map(([key, meaning]) => (
              <div key={meaning}>
                <dt>
                  <kbd>{spell(key)}</kbd>
                </dt>
                <dd>{meaning}</dd>
              </div>
            ))}
          </dl>
        </section>
      ))}
    </>
  );
}

/** The combinations that can be changed: press the button, then the keys. */
function OwnKeys({ isMac }: { isMac: boolean }) {
  const store = useStore();
  const shortcuts = useValue((state) => state.shortcuts);
  const [waiting, setWaiting] = useState<Action | null>(null);
  useEffect(() => {
    if (!waiting) return;
    // Before the app takes the keys as commands.
    const onKey = (event: KeyboardEvent) => {
      event.preventDefault();
      event.stopPropagation();
      if (event.key === 'Escape') return setWaiting(null);
      const chord = chordOf(event);
      if (!chord) return;
      store.setShortcuts(rebind(store.state.shortcuts, waiting, chord));
      setWaiting(null);
    };
    addEventListener('keydown', onKey, true);
    return () => removeEventListener('keydown', onKey, true);
  }, [waiting]);
  return (
    <section class="box">
      <h2>{t.shortcuts.title}</h2>
      <dl class="keys own">
        {ACTIONS.map((action) => (
          <div key={action}>
            <dt>
              <button type="button" aria-label={t.shortcuts.change(t.shortcuts[action])} onClick={() => setWaiting(action)}>
                <kbd>{waiting === action ? t.shortcuts.press : shortcuts[action] ? spellChord(shortcuts[action], isMac) : t.shortcuts.none}</kbd>
              </button>
            </dt>
            <dd>{t.shortcuts[action]}</dd>
          </div>
        ))}
      </dl>
      <button type="button" class="link" onClick={() => store.setShortcuts(DEFAULTS)}>
        {t.shortcuts.reset}
      </button>
    </section>
  );
}

/** A phone only saves such files. */
function OpenExport() {
  const { backend } = useStore();
  const [isAsking, setAsking] = useState(false);
  if (backend.isPhone()) return null;
  return (
    <section class="box">
      <h2>{t.exports.open}</h2>
      <p class="hint">{t.exports.openText}</p>
      <button type="button" class="big quiet" onClick={() => setAsking(true)}>
        {t.exports.choose}
      </button>
      {isAsking && (
        <FileDialog
          title={t.exports.open}
          text={t.exports.openText}
          isOptional={false}
          action={t.exports.choose}
          run={(password) => backend.openExport(password ?? '')}
          onClose={() => setAsking(false)}
        />
      )}
    </section>
  );
}

function Files({ settings }: { settings: Settings }) {
  const store = useStore();
  const { backend } = store;
  const limits = LIMITS.includes(settings.downloadLimit) ? LIMITS : [...LIMITS, settings.downloadLimit];
  const setLimit = async (downloadLimit: number) => {
    if (await store.attempt(backend.setDownloadLimit(downloadLimit))) {
      store.set({ settings: { ...settings, downloadLimit } });
    }
  };

  return (
    <section class="box">
      <h2>
        <label for="limit">{t.me.limit}</label>
      </h2>
      <select
        id="limit"
        class="field"
        value={settings.downloadLimit}
        onChange={(event) => void setLimit(Number(event.currentTarget.value))}
      >
        {limits.map((limit) => (
          <option key={limit} value={limit}>
            {limitText(limit)}
          </option>
        ))}
      </select>
      <p class="hint">{t.me.limitText}</p>
    </section>
  );
}

function Blocked() {
  const store = useStore();
  const { backend } = store;
  const people = useValue((state) => state.overview?.people);
  const blocked = (people ?? []).filter((person) => person.blocked);
  return (
    <section class="box">
      <h2 class="vh">{t.me.blocked}</h2>
      {blocked.length === 0 ? (
        <p class="hint">{t.me.noBlocked}</p>
      ) : (
        <ul class="rows">
          {blocked.map((person) => (
            <li key={person.id}>
              <bdi>{plain(person.name)}</bdi>
              <button
                type="button"
                class="link"
                aria-label={t.me.unblock(plain(person.name))}
                onClick={() => void store.attempt(backend.unblockContact(person.id))}
              >
                {t.person.unblock}
              </button>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

function About({ settings }: { settings: Settings }) {
  const store = useStore();
  const { backend } = store;
  // Whoever is here has seen what is new.
  useEffect(() => store.sawNews(), []);
  return (
    <>
    <section class="box">
      <h2>{t.news.title}</h2>
      <ul class="news">
        {t.news.items.map((item) => (
          <li key={item}>{item}</li>
        ))}
      </ul>
    </section>
    <section class="box">
      <h2>{t.me.servers}</h2>
      <p class="hint">{settings.publicRelays ? t.me.publicServers : t.me.ownServers}</p>
      <p class="hint">{backend.isPhone() ? t.me.runningOnPhone : t.me.running}</p>
      <p class="hint">
        {t.me.version} {settings.version}
      </p>
    </section>
    </>
  );
}
