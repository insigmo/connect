// The pages behind the rows of the settings.

import type { Look, Settings, Theme } from '../backend/types';
import { fileSize, fingerprint, plain } from '../format';
import { t } from '../i18n';
import { type Section, useStore, useValue } from '../store';
import { Choice, PageHead } from '../ui';
import { BackupBox } from './backup';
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
          {section === 'look' && <Looks />}
          {section === 'files' && <Files settings={settings} />}
          {section === 'blocked' && <Blocked />}
          {section === 'backup' && <BackupBox />}
          {section === 'about' && <About settings={settings} />}
        </div>
      </div>
    </>
  );
}

function Profile({ settings }: { settings: Settings }) {
  const store = useStore();
  const { backend } = store;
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
        <h2>{t.me.fingerprint}</h2>
        <p class="print">{fingerprint(settings.id)}</p>
      </section>
    </>
  );
}

function Looks() {
  const store = useStore();
  const theme = useValue((state) => state.theme);
  const look = useValue((state) => state.look);
  return (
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
  const { backend } = useStore();
  return (
    <section class="box">
      <h2>{t.me.servers}</h2>
      <p class="hint">{settings.publicRelays ? t.me.publicServers : t.me.ownServers}</p>
      <p class="hint">{backend.isPhone() ? t.me.runningOnPhone : t.me.running}</p>
      <p class="hint">
        {t.me.version} {settings.version}
      </p>
    </section>
  );
}
