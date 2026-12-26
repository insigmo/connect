import { useEffect, useState } from 'preact/hooks';
import { type BackupState, BackendError, type FoundBackup, type NewPhrase } from '../backend/types';
import { dateAndTime, fileSize, plain } from '../format';
import { errorText, t } from '../i18n';
import { useStore, useValue } from '../store';
import { Dialog, Icon } from '../ui';

function Progress({ label }: { label: string }) {
  const progress = useValue((state) => state.backupProgress);
  return (
    <div class="stack tight" role="status">
      <p>{label}</p>
      <progress aria-label={label} {...(progress && progress.total > 0 ? { value: progress.done, max: progress.total } : {})} />
    </div>
  );
}

/** What stands about the backup in the section of the owner. */
export function BackupBox() {
  const store = useStore();
  const { backend } = store;
  const [backup, setBackup] = useState<BackupState | null>(null);
  const [isPhraseOpen, setPhraseOpen] = useState(false);
  const isRunning = useValue((state) => state.isBackingUp);
  const isLocked = useValue((state) => state.status.phase === 'ready' && state.status.locked);

  const read = async () => {
    try {
      setBackup(await backend.backup());
    } catch (error) {
      store.toast(errorText(error));
    }
  };
  // Again after a backup, which may end while another page is open.
  useEffect(() => void read(), [isRunning]);

  if (!backup) return null;
  const { available, hasPhrase, folder, last } = backup;
  const choose = async () => {
    let isChosen = false;
    if (await store.attempt(backend.chooseBackupFolder().then((chosen) => (isChosen = chosen)))) {
      if (isChosen) await read();
    }
  };

  if (!available || isLocked) {
    return (
      <section class="box warn">
        <h2>
          <Icon name="warning" />
          {t.backup.none}
        </h2>
        <p>{isLocked ? t.backup.lockedText : t.backup.unavailableText}</p>
      </section>
    );
  }
  return (
    <section class={last ? 'box' : 'box warn'}>
      <h2>
        {!last && <Icon name="warning" />}
        {last ? t.backup.title : t.backup.none}
      </h2>
      {last ? <p>{t.backup.last(dateAndTime(last.at))}</p> : <p>{t.backup.noneText}</p>}
      {last && last.unreadableFiles > 0 && <p>{t.backup.unreadable(last.unreadableFiles)}</p>}
      {folder !== null && (
        <p class="hint">
          {t.backup.folder} <bdi>{plain(folder)}</bdi>
        </p>
      )}
      {isRunning ? (
        <Progress label={t.backup.running} />
      ) : !hasPhrase ? (
        <button type="button" class="big go" onClick={() => setPhraseOpen(true)}>
          {t.backup.createPhrase}
        </button>
      ) : folder === null ? (
        <button type="button" class="big go" onClick={() => void choose()}>
          {t.backup.chooseFolder}
        </button>
      ) : (
        <button type="button" class="big go" onClick={() => void store.backUp()}>
          {t.backup.now}
        </button>
      )}
      {hasPhrase && !isRunning && (
        <div class="stack tight">
          {folder !== null && (
            <button type="button" class="link" onClick={() => void choose()}>
              {t.backup.otherFolder}
            </button>
          )}
          <button type="button" class="link" onClick={() => setPhraseOpen(true)}>
            {t.backup.newPhrase}
          </button>
        </div>
      )}
      {isPhraseOpen && (
        <PhraseDialog
          isReplacing={hasPhrase}
          onClose={() => {
            setPhraseOpen(false);
            void read();
          }}
        />
      )}
    </section>
  );
}

/**
 * Shows a new phrase once and asks for some of its words. The words are kept only
 * while the dialog is open, and there is deliberately no button that copies them.
 */
function PhraseDialog({ isReplacing, onClose }: { isReplacing: boolean; onClose: () => void }) {
  const store = useStore();
  const { backend } = store;
  const [phrase, setPhrase] = useState<NewPhrase | null>(null);
  const [isRepeating, setRepeating] = useState(false);
  const [typed, setTyped] = useState<string[]>([]);
  const [error, setError] = useState('');
  const [isBusy, setBusy] = useState(false);

  const close = () => {
    void backend.forgetPhrase().catch(() => {});
    onClose();
  };
  const begin = async () => {
    try {
      setPhrase(await backend.newPhrase());
    } catch (failure) {
      setError(errorText(failure));
    }
  };
  const confirm = async (event: Event) => {
    event.preventDefault();
    if (!phrase || isBusy) return;
    setBusy(true);
    setError('');
    try {
      await backend.confirmPhrase(phrase.repeated.map((_, place) => typed[place] ?? ''));
      store.toast(t.backup.phraseSaved);
      onClose();
    } catch (failure) {
      setError(errorText(failure));
      setBusy(false);
    }
  };

  return (
    <Dialog title={t.backup.phrase} onClose={close}>
      {!phrase ? (
        <>
          <p>{t.backup.phraseIntro}</p>
          <p>{t.backup.phraseWarning}</p>
          {isReplacing && <p>{t.backup.replaceWarning}</p>}
          <p class="error" role="alert">
            {error}
          </p>
          <button type="button" class="big go" onClick={() => void begin()}>
            {t.backup.showPhrase}
          </button>
        </>
      ) : !isRepeating ? (
        <>
          <p>{t.backup.writeDown}</p>
          <ol class="phrase" lang="en" translate={false}>
            {phrase.words.map((word, index) => (
              <li key={index}>{word}</li>
            ))}
          </ol>
          <button type="button" class="big go" onClick={() => setRepeating(true)}>
            {t.backup.written}
          </button>
        </>
      ) : (
        <form class="stack" onSubmit={confirm}>
          <p>{t.backup.repeat}</p>
          {phrase.repeated.map((index, place) => (
            <label key={index} class="stack tight">
              {t.backup.word(index + 1)}
              <input
                class="field"
                type="text"
                autocomplete="off"
                autocapitalize="none"
                spellcheck={false}
                value={typed[place] ?? ''}
                onInput={(event) => {
                  const words = [...typed];
                  words[place] = event.currentTarget.value;
                  setTyped(words);
                }}
              />
            </label>
          ))}
          <p class="error" role="alert">
            {error}
          </p>
          <div class="two">
            <button type="button" class="big quiet" onClick={() => setRepeating(false)}>
              {t.backup.showAgain}
            </button>
            <button type="submit" class="big go" disabled={isBusy}>
              {t.backup.confirm}
            </button>
          </div>
        </form>
      )}
    </Dialog>
  );
}

/** Takes the place of the question for a name when the app starts first. */
export function Restore({ onBack }: { onBack: () => void }) {
  const store = useStore();
  const { backend } = store;
  const [folder, setFolder] = useState<string | null>(null);
  const [phrase, setPhrase] = useState('');
  const [found, setFound] = useState<Extract<FoundBackup, { result: 'found' }> | null>(null);
  const [error, setError] = useState('');
  const [isBusy, setBusy] = useState(false);
  const [hasDamagedFiles, setDamagedFiles] = useState(false);

  const run = async (action: () => Promise<void>) => {
    if (isBusy) return;
    setBusy(true);
    setError('');
    try {
      await action();
    } catch (failure) {
      setDamagedFiles(failure instanceof BackendError && failure.code === 'backupFilesDamaged');
      setError(errorText(failure));
    }
    setBusy(false);
  };
  const choose = () =>
    run(async () => {
      const name = await backend.chooseRestoreFolder();
      if (name === null) return;
      setFolder(name);
      setFound(null);
    });
  const find = (event: Event) => {
    event.preventDefault();
    void run(async () => {
      const answer = await backend.findBackup(phrase);
      if (answer.result === 'found') setFound(answer);
      else setError(t.restore.unknownWord(answer.number));
    });
  };
  const restore = (withoutDamaged: boolean) =>
    run(async () => {
      store.set({ backupProgress: null });
      const lost = await backend.restoreBackup(withoutDamaged);
      // The app is open by now.
      store.toast(lost > 0 ? t.restore.lost(lost) : t.restore.done);
    });

  return (
    <main class="start">
      <form class="hello" onSubmit={find}>
        <h1>{t.restore.title}</h1>
        {!found ? (
          <>
            <p>{t.restore.text}</p>
            <button type="button" class="big quiet" disabled={isBusy} onClick={() => void choose()}>
              {folder === null ? t.restore.chooseFolder : t.restore.chosen(plain(folder))}
            </button>
            <label class="stack tight">
              {t.restore.phrase}
              <textarea
                class="field"
                rows={4}
                autocomplete="off"
                autocapitalize="none"
                spellcheck={false}
                value={phrase}
                onInput={(event) => setPhrase(event.currentTarget.value)}
              />
            </label>
          </>
        ) : (
          <>
            <p>{t.restore.found(dateAndTime(found.createdAt), fileSize(found.size))}</p>
            <p>{t.restore.effect}</p>
            {isBusy && <Progress label={t.restore.running} />}
          </>
        )}
        <p class="error" role="alert">
          {error}
        </p>
        {!found ? (
          <button class="big go" type="submit" disabled={isBusy || folder === null || !phrase.trim()}>
            {t.restore.find}
          </button>
        ) : (
          <button class="big go" type="button" disabled={isBusy} onClick={() => void restore(hasDamagedFiles)}>
            {hasDamagedFiles ? t.restore.withoutDamaged : t.restore.restore}
          </button>
        )}
        <div class="alt">
          <button type="button" disabled={isBusy} onClick={found ? () => setFound(null) : onBack}>
            {t.common.back}
          </button>
        </div>
      </form>
    </main>
  );
}
