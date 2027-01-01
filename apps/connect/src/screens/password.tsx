// The password of the app: the screen that asks for it, and its settings.

import { useState } from 'preact/hooks';
import { AUTOLOCK_MINUTES, saveAutolock, savedAutolock } from '../autolock';
import type { Protection, Settings } from '../backend/types';
import { errorText, t } from '../i18n';
import { useStore } from '../store';
import { Choice, Icon } from '../ui';

/** Asks for the password before anything of the profile is shown. */
export function PasswordScreen() {
  const { backend } = useStore();
  const [password, setPassword] = useState('');
  const [error, setError] = useState('');
  const [isBusy, setBusy] = useState(false);
  const submit = async (event: Event) => {
    event.preventDefault();
    if (!password || isBusy) return;
    setBusy(true);
    setError('');
    try {
      await backend.unlock(password);
    } catch (failure) {
      setError(errorText(failure));
    }
    setPassword('');
    setBusy(false);
  };
  return (
    <main class="start">
      <form class="hello waiting" onSubmit={submit}>
        <Icon name="shield" />
        <h1>
          <label for="password">{t.password.enter}</label>
        </h1>
        <input
          id="password"
          class="field"
          type="password"
          autocomplete="current-password"
          value={password}
          onInput={(event) => setPassword(event.currentTarget.value)}
          aria-invalid={error !== ''}
          aria-describedby="password-error"
          autofocus
        />
        <p id="password-error" class="error" role="alert">
          {error}
        </p>
        <button class="big go" type="submit" disabled={!password || isBusy}>
          {isBusy ? t.password.opening : t.password.open}
        </button>
        <p class="hint">{t.password.forgotten}</p>
      </form>
    </main>
  );
}

interface FormProps {
  labels: string[];
  /** The last field says the one before it again. */
  repeats?: boolean;
  action: string;
  save: (values: string[]) => Promise<void>;
}

function PasswordForm({ labels, repeats, action, save }: FormProps) {
  const empty = () => labels.map(() => '');
  const [values, setValues] = useState(empty);
  const [error, setError] = useState('');
  const [isBusy, setBusy] = useState(false);
  const submit = async (event: Event) => {
    event.preventDefault();
    if (repeats && values.at(-1) !== values.at(-2)) return setError(t.password.different);
    setBusy(true);
    setError('');
    try {
      await save(values);
      setValues(empty());
    } catch (failure) {
      setError(errorText(failure));
    }
    setBusy(false);
  };
  return (
    <form class="stack tight" onSubmit={submit}>
      {labels.map((label, index) => (
        <label key={label} class="stack tight">
          <span>{label}</span>
          <input
            class="field"
            type="password"
            autocomplete={repeats && index >= labels.length - 2 ? 'new-password' : 'current-password'}
            value={values[index]}
            onInput={(event) => {
              const { value } = event.currentTarget;
              setValues((known) => known.map((old, at) => (at === index ? value : old)));
            }}
          />
        </label>
      ))}
      <p class="error" role="alert">
        {error}
      </p>
      <button type="submit" class="big quiet" disabled={isBusy || values.some((value) => !value)}>
        {action}
      </button>
    </form>
  );
}

export function PasswordBoxes({ settings }: { settings: Settings }) {
  const store = useStore();
  const { backend } = store;
  const { password: isSet, panic: hasPanic } = settings.protection;
  const [minutes, setMinutes] = useState(savedAutolock);
  const changed = (change: Partial<Protection>) => {
    store.set({ settings: { ...settings, protection: { ...settings.protection, ...change } } });
    store.toast(t.password.saved);
  };

  if (!isSet) {
    return (
      <section class="box">
        <h2>{t.password.title}</h2>
        <p class="hint">{t.password.text}</p>
        <PasswordForm
          labels={[t.password.new, t.password.again]}
          repeats
          action={t.password.set}
          save={async ([next]) => {
            await backend.setPassword(null, next!);
            changed({ password: true });
          }}
        />
      </section>
    );
  }
  return (
    <>
      <section class="box">
        <h2>{t.password.title}</h2>
        <p class="hint">{t.password.text}</p>
        <p>{t.password.after}</p>
        <Choice
          label={t.password.after}
          options={AUTOLOCK_MINUTES.map((value) => ({ value: String(value), label: t.password.minutes(value) }))}
          value={String(minutes)}
          onChange={(value) => {
            saveAutolock(Number(value));
            setMinutes(Number(value));
          }}
        />
        <button type="button" class="big quiet" onClick={() => void store.lock()}>
          <Icon name="shield" />
          {t.password.lockNow}
        </button>
        <details>
          <summary>{t.password.change}</summary>
          <PasswordForm
            labels={[t.password.current, t.password.new, t.password.again]}
            repeats
            action={t.password.change}
            save={async ([current, next]) => {
              await backend.setPassword(current!, next!);
              changed({});
            }}
          />
        </details>
        <details>
          <summary>{t.password.remove}</summary>
          <PasswordForm
            labels={[t.password.current]}
            action={t.password.remove}
            save={async ([current]) => {
              await backend.setPassword(current!, null);
              changed({ password: false, panic: false });
            }}
          />
        </details>
      </section>
      <section class="box">
        <h2>{t.panic.title}</h2>
        <p class="hint">{t.panic.text}</p>
        {hasPanic && <p class="meta on">{t.panic.isSet}</p>}
        <details>
          <summary>{hasPanic ? t.panic.change : t.panic.set}</summary>
          <PasswordForm
            labels={[t.password.current, t.panic.new, t.password.again]}
            repeats
            action={hasPanic ? t.panic.change : t.panic.set}
            save={async ([current, panic]) => {
              await backend.setPanicPassword(current!, panic!);
              changed({ panic: true });
            }}
          />
        </details>
        {hasPanic && (
          <details>
            <summary>{t.panic.remove}</summary>
            <PasswordForm
              labels={[t.password.current]}
              action={t.panic.remove}
              save={async ([current]) => {
                await backend.setPanicPassword(current!, null);
                changed({ panic: false });
              }}
            />
          </details>
        )}
      </section>
    </>
  );
}
