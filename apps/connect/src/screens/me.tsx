import type { Look, Theme } from '../backend/types';
import { fileSize, fingerprint, plain } from '../format';
import { t } from '../i18n';
import { useStore, useValue } from '../store';
import { Choice, Face, Icon } from '../ui';
import { BackupBox } from './backup';
import { EraseBox, MoveButton } from './move';
import { NameField } from './person';

const MIB = 1024 * 1024;
const LIMITS = [0, 10 * MIB, 100 * MIB, 1024 * MIB];

const limitText = (bytes: number) => (bytes === 0 ? t.me.limitNever : t.me.limitUpTo(fileSize(bytes)));

export function MePage() {
  const store = useStore();
  const { backend } = store;
  const settings = useValue((state) => state.settings);
  const theme = useValue((state) => state.theme);
  const look = useValue((state) => state.look);
  const people = useValue((state) => state.overview?.people);
  const isLocked = useValue((state) => state.status.phase === 'ready' && state.status.locked);
  if (!settings) return null;
  const blocked = (people ?? []).filter((person) => person.blocked);
  const limits = LIMITS.includes(settings.downloadLimit) ? LIMITS : [...LIMITS, settings.downloadLimit];

  const rename = async (name: string) => {
    if (!(await store.attempt(backend.setName(name)))) return;
    store.set({ settings: { ...settings, name } });
    store.toast(t.me.nameSaved);
  };
  const setLimit = async (downloadLimit: number) => {
    if (await store.attempt(backend.setDownloadLimit(downloadLimit))) {
      store.set({ settings: { ...settings, downloadLimit } });
    }
  };

  return (
    <>
      <div class="head">
        <h1>{t.me.title}</h1>
      </div>
      <div class="pad">
        <div class="who large">
          <Face id={settings.id} name={plain(settings.name)} />
          <h2>
            <bdi>{plain(settings.name)}</bdi>
          </h2>
        </div>

        {isLocked && <EraseBox />}

        <div class="row-list">
          <button type="button" class="row-button" onClick={() => store.open({ kind: 'share' })}>
            <Icon name="qr" />
            <span>
              <strong>{t.me.share}</strong>
              <small>{t.me.shareText}</small>
            </span>
            <Icon name="next" />
          </button>
          {!isLocked && <MoveButton />}
        </div>

        <BackupBox />

        <section class="box">
          <NameField label={t.me.name} name={settings.name} onSave={rename} />
          <p class="hint">{t.me.nameText}</p>
        </section>

        <section class="box">
          <h2>{t.me.look}</h2>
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

        <section class="box">
          <h2>{t.me.blocked}</h2>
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

        <section class="box">
          <h2>{t.me.fingerprint}</h2>
          <p class="print">{fingerprint(settings.id)}</p>
        </section>

        <section class="box">
          <h2>{t.me.servers}</h2>
          <p class="hint">{settings.publicRelays ? t.me.publicServers : t.me.ownServers}</p>
          <p class="hint">{backend.isPhone() ? t.me.runningOnPhone : t.me.running}</p>
          <p class="hint">
            {t.me.version} {settings.version}
          </p>
        </section>
      </div>
    </>
  );
}
