import { useEffect, useRef, useState } from 'preact/hooks';
import type { ReadInvite } from '../backend/types';
import { fingerprint, plain } from '../format';
import { errorText, t } from '../i18n';
import { canScan, isRefusal, scan } from '../scan';
import { useStore } from '../store';
import { Face, Icon, PageHead } from '../ui';
import { NAME_LENGTH } from './start';

/** Opens an invite. Nothing goes to its author before the user agrees. */
export function AddPage({ link }: { link: string }) {
  const store = useStore();
  const [text, setText] = useState(link);
  const [invite, setInvite] = useState<ReadInvite | null>(null);
  const [error, setError] = useState('');
  const [isScanning, setScanning] = useState(false);

  const read = async (candidate: string) => {
    setError('');
    try {
      // People copy links with spaces and line breaks around them.
      const trimmed = candidate.trim();
      const found = await store.backend.readInvite(trimmed);
      setText(trimmed);
      setInvite(found);
    } catch (failure) {
      setError(errorText(failure));
    }
  };
  useEffect(() => {
    if (link) void read(link);
  }, [link]);

  return (
    <>
      <PageHead title={t.add.title} />
      <div class="scroll">
        <div class="pad">
          {invite ? (
            <Agree invite={invite} text={text} />
          ) : (
            <form
              class="stack"
              onSubmit={(event) => {
                event.preventDefault();
                if (text.trim()) void read(text);
              }}
            >
              <p>{t.add.text}</p>
              <textarea
                class="field link-field"
                rows={4}
                spellcheck={false}
                autocomplete="off"
                dir="ltr"
                placeholder="connect://invite/…"
                aria-label={t.add.label}
                aria-invalid={error !== ''}
                aria-describedby="invite-error"
                value={text}
                onInput={(event) => setText(event.currentTarget.value)}
              />
              <p id="invite-error" class="error" role="alert">
                {error}
              </p>
              <button type="submit" class="big go" disabled={!text.trim()}>
                {t.add.next}
              </button>
              {canScan() && !isScanning && (
                <button type="button" class="big quiet" onClick={() => setScanning(true)}>
                  <Icon name="camera" />
                  {t.add.scan}
                </button>
              )}
              {isScanning && (
                <Scanner
                  onFound={(found) => {
                    setScanning(false);
                    setText(found);
                    void read(found);
                  }}
                  onFailed={(failure) => {
                    setScanning(false);
                    setError(isRefusal(failure) ? t.add.scanRefused : t.add.scanFailed);
                  }}
                  onCancel={() => setScanning(false)}
                />
              )}
            </form>
          )}
        </div>
      </div>
    </>
  );
}

function Agree({ invite, text }: { invite: ReadInvite; text: string }) {
  const store = useStore();
  const [name, setName] = useState('');
  const [isBusy, setBusy] = useState(false);
  const ask = async (event: Event) => {
    event.preventDefault();
    setBusy(true);
    if (await store.attempt(store.backend.followInvite(text, name.trim() || null))) {
      store.show('people');
      store.toast(t.add.asked);
    }
    setBusy(false);
  };
  const identity = (
    <div class="who large">
      <Face id={invite.issuer} name={invite.knownAs ?? name} />
      <div>
        <p class="hint">{t.add.fingerprint}</p>
        <p class="print">{fingerprint(invite.issuer)}</p>
      </div>
    </div>
  );
  if (invite.knownAs !== null) {
    return (
      <div class="stack">
        {identity}
        <p>{t.add.known(plain(invite.knownAs))}</p>
        <button type="button" class="big go" onClick={() => store.open({ kind: 'chat', contact: invite.issuer })}>
          {t.add.openChat}
        </button>
      </div>
    );
  }
  if (invite.expired) {
    return (
      <div class="stack">
        {identity}
        <p role="alert">{t.add.expired}</p>
      </div>
    );
  }
  return (
    <form class="stack" onSubmit={ask}>
      <h2>{t.add.confirm}</h2>
      {identity}
      <p>{t.add.confirmText}</p>
      <label class="stack tight">
        <span>{t.add.name}</span>
        <input
          type="text"
          class="field"
          maxLength={NAME_LENGTH}
          autocomplete="off"
          value={name}
          onInput={(event) => setName(event.currentTarget.value)}
        />
      </label>
      <div class="two">
        <button type="button" class="big quiet" onClick={() => store.back()}>
          {t.common.cancel}
        </button>
        <button type="submit" class="big go" disabled={isBusy}>
          {t.add.ask}
        </button>
      </div>
    </form>
  );
}

interface ScannerProps {
  onFound: (text: string) => void;
  onFailed: (failure: unknown) => void;
  onCancel: () => void;
}

export function Scanner({ onFound, onFailed, onCancel }: ScannerProps) {
  const video = useRef<HTMLVideoElement>(null);
  useEffect(() => {
    const stop = new AbortController();
    scan(video.current!, stop.signal).then(onFound, (failure) => {
      if (!stop.signal.aborted) onFailed(failure);
    });
    return () => stop.abort();
  }, []);
  return (
    <div class="scanner">
      <video ref={video} muted playsInline aria-label={t.add.scanning} />
      <p>{t.add.scanning}</p>
      <button type="button" class="big quiet" onClick={onCancel}>
        {t.common.cancel}
      </button>
    </div>
  );
}
