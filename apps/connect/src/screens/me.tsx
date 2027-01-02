import { useEffect, useState } from 'preact/hooks';
import type { BackupState } from '../backend/types';
import { dateAndTime, plain } from '../format';
import { t } from '../i18n';
import { type Section, useStore, useValue } from '../store';
import { Face, Icon, IconButton, type IconName } from '../ui';
import { EraseBox, MoveButton } from './move';
import { limitText } from './sections';

/** The settings: who the user is, then one row for every subject. */
export function MePage() {
  const store = useStore();
  const settings = useValue((state) => state.settings);
  const theme = useValue((state) => state.theme);
  const look = useValue((state) => state.look);
  const blocked = useValue((state) => state.overview?.people.filter((person) => person.blocked).length) ?? 0;
  const isLocked = useValue((state) => state.status.phase === 'ready' && state.status.locked);
  const isBackingUp = useValue((state) => state.isBackingUp);
  const page = useValue((state) => state.pages[0]);
  const [backup, setBackup] = useState<BackupState | null>(null);
  // Again after the page of the backup was closed. That page tells about failures.
  useEffect(() => void store.backend.backup().then(setBackup, () => {}), [isBackingUp, page]);
  if (!settings) return null;

  const row = (section: Section, icon: IconName, value: string) => (
    <button
      type="button"
      class="row-button"
      aria-current={page?.kind === 'settings' && page.section === section ? 'true' : undefined}
      onClick={() => store.open({ kind: 'settings', section })}
    >
      <Icon name={icon} />
      <span>
        <strong>{t.me.sections[section]}</strong>
        <small>{value}</small>
      </span>
      <Icon name="next" />
    </button>
  );
  const last = backup?.last;
  return (
    <>
      <div class="head">
        <h1>{t.me.title}</h1>
      </div>
      <div class="pad">
        <div class="box self">
          <Face id={settings.id} name={plain(settings.name)} />
          <h2>
            <bdi>{plain(settings.name)}</bdi>
          </h2>
          <IconButton icon="edit" label={t.me.name} onClick={() => store.open({ kind: 'settings', section: 'profile' })} />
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
          <button
            type="button"
            class="row-button"
            aria-current={page?.kind === 'outbox' ? 'true' : undefined}
            onClick={() => store.open({ kind: 'outbox' })}
          >
            <Icon name="send" />
            <span>
              <strong>{t.outbox.title}</strong>
              <small>{t.outbox.row}</small>
            </span>
            <Icon name="next" />
          </button>
        </div>
        <div class="row-list">
          {row('notices', 'bell', t.notices.kinds[settings.notices])}
          {row('privacy', 'shield', t.me.privacyText)}
          {row('look', 'look', `${t.me.looks[look]}, ${t.me.themes[theme].toLocaleLowerCase(t.locale)}`)}
          {row('files', 'download', limitText(settings.downloadLimit))}
          {!store.backend.isPhone() && row('keys', 'keys', t.me.keysText)}
          {row('blocked', 'block', blocked === 0 ? t.me.noBlocked : String(blocked))}
        </div>
        <div class="row-list">
          {row('backup', last ? 'shield' : 'warning', last ? t.backup.last(dateAndTime(last.at)) : t.me.noBackup)}
          {!isLocked && <MoveButton />}
          {row('network', 'globe', t.me.networkText)}
          {row('about', 'info', `${t.me.version} ${settings.version}`)}
        </div>
      </div>
    </>
  );
}
