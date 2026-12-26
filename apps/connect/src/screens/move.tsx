import { useEffect, useState } from 'preact/hooks';
import type { Arrival, MoveCode, MoveProblem, OutgoingMove } from '../backend/types';
import { clock, fileSize, fingerprint, plain } from '../format';
import { errorText, t } from '../i18n';
import { canScan, isRefusal } from '../scan';
import { useStore, useValue } from '../store';
import { Confirm, Icon, PageHead, QrPicture } from '../ui';
import { Scanner } from './add';

function Progress({ label, done, total }: { label: string; done: number; total: number }) {
  return (
    <div class="stack tight">
      <p role="status">{label}</p>
      <progress aria-label={label} {...(total > 0 ? { value: done, max: total } : {})} />
      {total > 0 && <p class="hint">{t.move.amount(fileSize(done), fileSize(total))}</p>}
    </div>
  );
}

const Problem = ({ problem, texts }: { problem: MoveProblem | null; texts: Record<MoveProblem, string> }) => (
  <p class="error" role="alert">
    {problem && texts[problem]}
  </p>
);

/** What stands about a move in the section of the owner. */
export function MoveBox() {
  const store = useStore();
  const move = useValue((state) => state.move);
  const isLocked = useValue((state) => state.status.phase === 'ready' && state.status.locked);
  if (isLocked) return <EraseBox />;
  const isGoing = move !== null && move.phase !== 'failed';
  return (
    <button type="button" class="row-button" onClick={() => store.open({ kind: 'move' })}>
      <Icon name="send" />
      <span>
        <strong>{t.move.open}</strong>
        <small>{isGoing ? t.move.phases[move.phase] : t.move.openText}</small>
      </span>
      <Icon name="next" />
    </button>
  );
}

/** The profile is on another device. What is here is only a copy. */
function EraseBox() {
  const store = useStore();
  const [isAsking, setAsking] = useState(false);
  const [isBusy, setBusy] = useState(false);
  const erase = async () => {
    setBusy(true);
    await store.attempt(store.backend.eraseProfile());
    setBusy(false);
  };
  return (
    <section class="box warn">
      <h2>
        <Icon name="warning" />
        {t.move.gone}
      </h2>
      <p>{t.move.goneText}</p>
      <button type="button" class="big quiet" disabled={isBusy} onClick={() => setAsking(true)}>
        <Icon name="trash" />
        {t.move.erase}
      </button>
      {isAsking && (
        <Confirm
          title={t.move.eraseTitle}
          text={t.move.eraseText}
          action={t.move.eraseConfirm}
          onConfirm={() => void erase()}
          onClose={() => setAsking(false)}
        />
      )}
    </section>
  );
}

/** The old device: reads the code and shows how it is going. */
export function MovePage() {
  const move = useValue((state) => state.move);
  const isLocked = useValue((state) => state.status.phase === 'ready' && state.status.locked);
  return (
    <>
      <PageHead title={t.move.title} />
      <div class="scroll">
        <div class="pad">
          {isLocked ? <EraseBox /> : move && move.phase !== 'failed' ? <Going move={move} /> : <Begin failed={move?.problem ?? null} />}
        </div>
      </div>
    </>
  );
}

function Going({ move }: { move: OutgoingMove }) {
  const store = useStore();
  const { backend } = store;
  const [isNewCode, setNewCode] = useState(false);
  const [isAsking, setAsking] = useState(false);
  const isGiven = move.phase === 'handingOver';
  if (isNewCode) return <Begin failed={null} onDone={() => setNewCode(false)} />;
  return (
    <div class="stack">
      <Progress label={t.move.phases[move.phase]} done={move.done} total={move.total} />
      <Problem problem={move.problem} texts={t.move.problems} />
      <p>{t.move.effects[move.phase]}</p>
      {move.problem === 'unreachable' && (
        <button type="button" class="big quiet" onClick={() => setNewCode(true)}>
          {t.move.otherCode}
        </button>
      )}
      {isGiven ? (
        move.problem && (
          <button type="button" class="link" onClick={() => setAsking(true)}>
            {t.move.takeBack}
          </button>
        )
      ) : (
        <button type="button" class="big quiet" onClick={() => void store.attempt(backend.cancelMove())}>
          {t.move.cancel}
        </button>
      )}
      {isAsking && (
        <Confirm
          title={t.move.takeBackTitle}
          text={t.move.takeBackText}
          action={t.move.takeBackConfirm}
          onConfirm={() => void store.attempt(backend.takeBackProfile())}
          onClose={() => setAsking(false)}
        />
      )}
    </div>
  );
}

/** Asks for the code and then whether the owner is sure. */
function Begin({ failed, onDone }: { failed: MoveProblem | null; onDone?: () => void }) {
  const { backend } = useStore();
  const [text, setText] = useState('');
  const [isRead, setRead] = useState(false);
  const [isScanning, setScanning] = useState(false);
  const [isBusy, setBusy] = useState(false);
  const [error, setError] = useState(failed ? t.move.problems[failed] : '');

  const run = async (action: () => Promise<void>) => {
    if (isBusy) return;
    setBusy(true);
    setError('');
    try {
      await action();
    } catch (failure) {
      setRead(false);
      setError(errorText(failure));
    }
    setBusy(false);
  };
  const read = (code: string) =>
    run(async () => {
      await backend.checkMoveCode(code);
      setText(code);
      setRead(true);
    });
  const start = () =>
    run(async () => {
      await backend.startMove(text);
      onDone?.();
    });

  if (isRead) {
    return (
      <div class="stack">
        <h2>{t.move.confirm}</h2>
        <p>{t.move.confirmText}</p>
        <p>
          <strong>{t.move.confirmWarning}</strong>
        </p>
        <div class="two">
          <button type="button" class="big quiet" disabled={isBusy} onClick={() => setRead(false)}>
            {t.common.cancel}
          </button>
          <button type="button" class="big go" disabled={isBusy} onClick={() => void start()}>
            {t.move.start}
          </button>
        </div>
      </div>
    );
  }
  return (
    <form
      class="stack"
      onSubmit={(event) => {
        event.preventDefault();
        if (text.trim()) void read(text);
      }}
    >
      <ol class="steps">
        {t.move.steps.map((step) => (
          <li key={step}>{step}</li>
        ))}
      </ol>
      {canScan() && !isScanning && (
        <button type="button" class="big go" onClick={() => setScanning(true)}>
          <Icon name="camera" />
          {t.move.scan}
        </button>
      )}
      {isScanning && (
        <Scanner
          onFound={(found) => {
            setScanning(false);
            void read(found);
          }}
          onFailed={(failure) => {
            setScanning(false);
            setError(isRefusal(failure) ? t.move.scanRefused : t.move.scanFailed);
          }}
          onCancel={() => setScanning(false)}
        />
      )}
      <label class="stack tight">
        {t.move.typeCode}
        <textarea
          class="field link-field"
          rows={4}
          spellcheck={false}
          autocomplete="off"
          dir="ltr"
          aria-describedby="move-error"
          value={text}
          onInput={(event) => setText(event.currentTarget.value)}
        />
      </label>
      <p id="move-error" class="error" role="alert">
        {error}
      </p>
      <button type="submit" class="big quiet" disabled={!text.trim() || isBusy}>
        {t.move.next}
      </button>
    </form>
  );
}

/** The new device, in the place of the question for a name. */
export function ArrivalView({ arrival }: { arrival: Arrival }) {
  const store = useStore();
  const { backend } = store;
  const [isAsking, setAsking] = useState(false);
  const [isBusy, setBusy] = useState(false);
  const { from, phase, problem } = arrival;
  const cancel = async () => {
    setBusy(true);
    await store.attempt(backend.cancelArrival());
    setBusy(false);
  };
  return (
    <main class="start">
      <div class="hello">
        <h1>{t.arrival.title}</h1>
        {from && (
          <div>
            <p>{t.arrival.from(plain(from.name))}</p>
            <p class="print">{fingerprint(from.id)}</p>
          </div>
        )}
        <Problem problem={problem} texts={t.arrival.problems} />
        {phase === 'waiting' ? (
          <Code isKnown={from !== null} />
        ) : (
          <>
            <Progress label={t.arrival.phases[phase]} done={arrival.done} total={arrival.total} />
            <p>{t.arrival.keepOpen}</p>
          </>
        )}
        <div class="alt">
          <button type="button" disabled={isBusy} onClick={() => (from ? setAsking(true) : void cancel())}>
            {t.arrival.cancel}
          </button>
        </div>
        {isAsking && (
          <Confirm
            title={t.arrival.cancelTitle}
            text={t.arrival.cancelText}
            action={t.arrival.cancelConfirm}
            onConfirm={() => void cancel()}
            onClose={() => setAsking(false)}
          />
        )}
      </div>
    </main>
  );
}

/** Shows a code and makes another one when its time is over. */
function Code({ isKnown }: { isKnown: boolean }) {
  const store = useStore();
  const [code, setCode] = useState<MoveCode | null>(null);
  const [error, setError] = useState('');
  const [isText, setText] = useState(false);

  const make = async () => {
    setError('');
    try {
      setCode(await store.backend.moveCode());
    } catch (failure) {
      setCode(null);
      setError(errorText(failure));
    }
  };
  useEffect(() => void make(), []);
  useEffect(() => {
    if (!code) return;
    const timer = setTimeout(() => void make(), Math.max(1000, code.expiresAt * 1000 - Date.now()));
    return () => clearTimeout(timer);
  }, [code]);

  if (error) {
    return (
      <>
        <p role="alert">{error}</p>
        <button type="button" class="big quiet" onClick={() => void make()}>
          {t.common.retry}
        </button>
      </>
    );
  }
  if (!code) return <p role="status">{t.arrival.creating}</p>;
  return (
    <>
      <p>{isKnown ? t.arrival.again : t.arrival.text}</p>
      {isText ? (
        <>
          <p class="url" dir="ltr">
            {code.text}
          </p>
          <button type="button" class="big quiet" onClick={() => void store.copy(code.text)}>
            <Icon name="copy" />
            {t.arrival.copy}
          </button>
        </>
      ) : (
        <QrPicture text={code.text} label={t.arrival.qrLabel} />
      )}
      <button type="button" class="link" onClick={() => setText(!isText)}>
        {isText ? t.arrival.showPicture : t.arrival.showText}
      </button>
      <p class="hint">{t.arrival.secret(clock(code.expiresAt))}</p>
    </>
  );
}
