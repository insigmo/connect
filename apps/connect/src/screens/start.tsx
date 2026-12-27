import { useState } from 'preact/hooks';
import type { FailureCode } from '../backend/types';
import { errorText, t } from '../i18n';
import { initial } from '../format';
import { useStore, useValue } from '../store';
import { Icon } from '../ui';
import { Restore } from './backup';
import { ArrivalView } from './move';

/** As many letters as fit the smallest limit on names, 128 bytes. */
export const NAME_LENGTH = 40;

const Wire = () => (
  <div class="wire">
    <svg viewBox="0 0 356 148" preserveAspectRatio="xMidYMid slice" aria-hidden="true">
      <path class="wire-line" d="M76 84C130 10 170 150 214 84s50-30 66-10" />
      <rect class="wire-phone" x="34" y="34" width="54" height="98" rx="14" />
      <path class="wire-eyes" d="M50 72h5v8h-5zM67 72h5v8h-5z" />
      <path class="wire-smile" d="M52 94c6 6 12 6 18 0" />
      <rect class="wire-phone" x="268" y="20" width="54" height="98" rx="14" />
      <path class="wire-eyes" d="M284 58h5v8h-5zM301 58h5v8h-5zM286 78h18c0 14-18 14-18 0z" />
    </svg>
  </div>
);

export function FirstLaunch() {
  const store = useStore();
  const [name, setName] = useState('');
  const [isBusy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [isRestoring, setRestoring] = useState(false);
  const arrival = useValue((state) => state.arrival);
  const trimmed = name.trim();

  const submit = async (event: Event) => {
    event.preventDefault();
    if (!trimmed || isBusy) return;
    setBusy(true);
    setError('');
    try {
      await store.backend.createProfile(trimmed);
    } catch (failure) {
      setError(errorText(failure));
      setBusy(false);
    }
  };

  const move = async () => {
    setBusy(true);
    setError('');
    try {
      await store.backend.prepareArrival();
    } catch (failure) {
      setError(errorText(failure));
    }
    setBusy(false);
  };

  if (arrival) return <ArrivalView arrival={arrival} />;
  if (isRestoring) return <Restore onBack={() => setRestoring(false)} />;
  return (
    <main class="start">
      <form class="hello" onSubmit={submit}>
        <Wire />
        <h1>
          <label for="name">{t.start.title}</label>
        </h1>
        <p>{t.start.text}</p>
        <input
          id="name"
          type="text"
          maxLength={NAME_LENGTH}
          autocomplete="off"
          placeholder={t.start.placeholder}
          value={name}
          onInput={(event) => setName(event.currentTarget.value)}
          aria-invalid={error !== ''}
          aria-describedby="name-error"
          autofocus
        />
        <p id="name-error" class="error" role="alert">
          {error}
        </p>
        <div class="preview">
          <div class="mono" aria-hidden="true">
            {trimmed ? initial(trimmed) : '?'}
          </div>
          <div>
            <strong>{trimmed || t.start.yourName}</strong>
            <span>{t.start.preview}</span>
          </div>
        </div>
        <button class="big go" type="submit" disabled={!trimmed || isBusy}>
          {isBusy ? t.start.beginning : t.start.begin}
        </button>
        <div class="alt">
          <button type="button" disabled={isBusy} onClick={() => void move()}>
            {t.start.move}
          </button>
          {store.backend.isPhone() ? (
            <button type="button" disabled>
              {t.start.restore} <span>({t.start.notYet})</span>
            </button>
          ) : (
            <button type="button" disabled={isBusy} onClick={() => setRestoring(true)}>
              {t.start.restore}
            </button>
          )}
        </div>
      </form>
    </main>
  );
}

export const Starting = () => (
  <main class="start">
    <div class="hello waiting" role="status">
      <Wire />
      <p>{t.start.loading}</p>
    </div>
  </main>
);

/** The app cannot go on. It says why and changes nothing. */
export const Failed = ({ code }: { code: FailureCode }) => (
  <main class="start">
    <div class="hello waiting" role="alert">
      <Icon name="warning" />
      <h1>{t.failures[code].title}</h1>
      <p>{t.failures[code].text}</p>
    </div>
  </main>
);
