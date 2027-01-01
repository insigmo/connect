// A conversation as a file, and a file under a password opened again.

import { useState } from 'preact/hooks';
import { errorText, t } from '../i18n';
import { useStore } from '../store';
import { Dialog } from '../ui';

interface Props {
  title: string;
  text: string;
  /** Without a password the file can be read by anyone who gets it. */
  isOptional: boolean;
  action: string;
  run: (password: string | null) => Promise<boolean>;
  onClose: () => void;
}

/** Asks for the password of a file and then does what was wanted with it. */
export function FileDialog({ title, text, isOptional, action, run, onClose }: Props) {
  const store = useStore();
  const [password, setPassword] = useState('');
  const [problem, setProblem] = useState('');
  const [isBusy, setBusy] = useState(false);
  const submit = async (event: Event) => {
    event.preventDefault();
    setBusy(true);
    setProblem('');
    try {
      if (await run(password || null)) store.toast(t.exports.saved);
      onClose();
    } catch (error) {
      setProblem(errorText(error));
      setBusy(false);
    }
  };
  return (
    <Dialog title={title} onClose={onClose}>
      <form class="stack tight" onSubmit={submit}>
        <p>{text}</p>
        <input
          type="password"
          class="field"
          autocomplete="new-password"
          aria-label={t.exports.password}
          placeholder={t.exports.password}
          value={password}
          onInput={(event) => setPassword(event.currentTarget.value)}
        />
        <p class="error" role="alert">
          {problem}
        </p>
        <button type="submit" class="big go" disabled={isBusy || (!isOptional && !password)}>
          {action}
        </button>
      </form>
    </Dialog>
  );
}
