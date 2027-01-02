// A message that is to leave later.

import { useState } from 'preact/hooks';
import type { Repeat } from '../backend/types';
import { errorText, t } from '../i18n';
import { useStore } from '../store';
import { Dialog } from '../ui';

/** The value of a `datetime-local` field, in the time of this device. */
export function localTime(seconds: number): string {
  const time = new Date(seconds * 1000);
  return new Date(time.getTime() - time.getTimezoneOffset() * 60_000).toISOString().slice(0, 16);
}

interface Props {
  talk: string;
  /** Nothing if what is written cannot wait: files are held only while the app runs. */
  text: string | null;
  onPlanned: () => void;
  onQuiet: () => void;
  onClose: () => void;
}

export function LaterDialog({ talk, text, onPlanned, onQuiet, onClose }: Props) {
  const store = useStore();
  const now = Math.floor(Date.now() / 1000);
  const [when, setWhen] = useState(() => localTime(now + 3600));
  const [repeat, setRepeat] = useState<Repeat>('never');
  const [problem, setProblem] = useState('');
  const at = Math.floor(new Date(when).getTime() / 1000);
  const submit = async (event: Event) => {
    event.preventDefault();
    if (text === null) return;
    try {
      await store.backend.schedule(talk, text, at, repeat);
      store.toast(t.later.planned);
      onPlanned();
      onClose();
    } catch (error) {
      setProblem(errorText(error));
    }
  };
  return (
    <Dialog title={t.later.how} onClose={onClose}>
      <button
        type="button"
        class="big quiet"
        onClick={() => {
          onClose();
          onQuiet();
        }}
      >
        {t.later.quiet}
      </button>
      {text !== null && (
      <form class="stack tight" onSubmit={submit}>
        <h3>{t.later.title}</h3>
        <p>{t.later.text}</p>
        <input
          type="datetime-local"
          class="field"
          aria-label={t.later.when}
          min={localTime(now)}
          value={when}
          onInput={(event) => setWhen(event.currentTarget.value)}
        />
        <label class="stack tight">
          {t.later.repeat}
          <select class="field" value={repeat} onChange={(event) => setRepeat(event.currentTarget.value as Repeat)}>
            {(['never', 'daily', 'weekly'] as const).map((one) => (
              <option key={one} value={one}>
                {t.later.repeats[one]}
              </option>
            ))}
          </select>
        </label>
        <p class="error" role="alert">
          {problem}
        </p>
        <button type="submit" class="big go" disabled={!(at > now)}>
          {t.later.plan}
        </button>
      </form>
      )}
    </Dialog>
  );
}
