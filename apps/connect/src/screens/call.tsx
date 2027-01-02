// The call that is going on, over everything else, and the list of past calls.

import { useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks';
import type { Call, CallDeviceKind, CallDevices, CallQuality, CallRecord, Found } from '../backend/types';
import { dateAndTime, listTime, nowSeconds, plain } from '../format';
import { errorText, t } from '../i18n';
import { useStore, useValue } from '../store';
import { Face, Icon, IconButton, Name } from '../ui';

/** Between two looks at the numbers of a call. */
const QUALITY_PAUSE = 2000;

export const callText = (call: CallRecord, mine: boolean) => {
  const kind = call.video ? t.calls.kinds.video : t.calls.kinds.audio;
  const text = (mine ? t.calls.outgoing : t.calls.incoming)[call.outcome](kind);
  return call.duration === null ? text : `${text}, ${t.calls.duration(call.duration)}`;
};

/** Seconds since `start`, drawn again every second. */
function useSeconds(start: number | null): number {
  const [now, setNow] = useState(nowSeconds);
  useEffect(() => {
    if (start === null) return;
    const timer = setInterval(() => setNow(nowSeconds()), 1000);
    return () => clearInterval(timer);
  }, [start]);
  return start === null ? 0 : Math.max(0, now - start);
}

const digits = (value: number) => String(value).padStart(2, '0');

const timer = (seconds: number) => {
  const minutes = `${digits(Math.floor(seconds / 60) % 60)}:${digits(seconds % 60)}`;
  return seconds < 3600 ? minutes : `${Math.floor(seconds / 3600)}:${minutes}`;
};

export function CallView() {
  const call = useValue((state) => state.call);
  const isHidden = useValue((state) => state.isCallHidden);
  const isNative = useValue((state) => state.calls === 'native');
  if (!call) return null;
  // The screen of the system covers this page. Whoever sees it has left that one.
  if (isNative) return call.phase === 'ended' ? null : <CallBar call={call} />;
  return isHidden ? <CallBar call={call} /> : <CallScreen key={call.id} call={call} />;
}

/** Shows that a call goes on while the user reads or writes something. */
function CallBar({ call }: { call: Call }) {
  const store = useStore();
  const isNative = useValue((state) => state.calls === 'native');
  const seconds = useSeconds(call.answeredAt);
  const open = () => (isNative ? void store.attempt(store.backend.showCall()) : store.set({ isCallHidden: false }));
  return (
    <button type="button" class="call-bar" onClick={open}>
      <Icon name="phone" />
      <span>
        <Name>{store.nameOf(call.contact)}</Name>, {timer(seconds)}
      </span>
      {(call.recording || call.peerRecording) && <em class="call-recording">{t.calls.recordingShort}</em>}
      <strong>{t.calls.back}</strong>
    </button>
  );
}

function CallScreen({ call }: { call: Call }) {
  const store = useStore();
  const element = useRef<HTMLDialogElement>(null);
  const name = store.nameOf(call.contact);
  // The browser keeps the focus inside and makes everything below unreachable.
  useEffect(() => {
    const dialog = element.current!;
    dialog.showModal();
    return () => dialog.close();
  }, []);
  return (
    <dialog
      ref={element}
      class="call-screen"
      aria-labelledby="call-name"
      onCancel={(event) => {
        // Neither the escape key nor the back button may end or refuse a call.
        event.preventDefault();
        store.hideCall();
      }}
    >
      {call.phase === 'active' ? <Talk call={call} name={name} /> : <Waiting call={call} name={name} />}
    </dialog>
  );
}

/** Before the answer and after the end. */
function Waiting({ call, name }: { call: Call; name: string }) {
  const store = useStore();
  const { backend } = store;
  const kind = call.video ? t.calls.kinds.video : t.calls.kinds.audio;
  const text =
    call.phase === 'ended'
      ? t.calls.ends[call.end ?? 'hungUp']
      : call.phase === 'incoming'
        ? t.calls.isCalling(kind)
        : t.calls[call.phase as 'calling' | 'ringing'];
  const answer = (video: boolean) => void store.attempt(backend.acceptCall(call.id, video));
  return (
    <div class="call-waiting">
      <div>
        <h1 id="call-name" tabIndex={-1} autofocus>
          <bdi>{name}</bdi>
        </h1>
        <p role="status">{text}</p>
      </div>
      <Face id={call.contact} name={name} />
      <Imitated />
      {call.phase === 'incoming' && (
        <>
          <div class="two">
            <button type="button" class="big no" onClick={() => void store.attempt(backend.endCall(call.id))}>
              <Icon name="hangup" />
              {t.calls.decline}
            </button>
            <button type="button" class="big yes" onClick={() => answer(call.video)}>
              <Icon name={call.video ? 'video' : 'phone'} />
              {t.calls.answer}
            </button>
          </div>
          {call.video && (
            <button type="button" class="big quiet" onClick={() => answer(false)}>
              {t.calls.answerWithoutVideo}
            </button>
          )}
        </>
      )}
      {(call.phase === 'calling' || call.phase === 'ringing') && (
        <button type="button" class="big no" onClick={() => void store.attempt(backend.endCall(call.id))}>
          <Icon name="hangup" />
          {t.calls.cancel}
        </button>
      )}
      {call.phase === 'ended' && (
        <button type="button" class="big quiet" onClick={() => store.set({ call: null })}>
          {t.common.close}
        </button>
      )}
    </div>
  );
}

function Imitated() {
  const calls = useValue((state) => state.calls);
  return calls === 'imitated' ? <p class="call-note">{t.calls.imitated}</p> : null;
}

function Talk({ call, name }: { call: Call; name: string }) {
  const store = useStore();
  const { backend } = store;
  const seconds = useSeconds(call.answeredAt);
  const [quality, setQuality] = useState<CallQuality | null>(null);
  useEffect(() => {
    // It fails when the call has just ended, and the next event says so.
    const look = () => void backend.callQuality(call.id).then(setQuality, () => {});
    look();
    const pause = setInterval(look, QUALITY_PAUSE);
    return () => clearInterval(pause);
  }, [call.id]);
  const [isMini, setMini] = useState(false);
  // The window goes back when the call ends or is put aside.
  useEffect(() => {
    if (!isMini) return;
    return () => void backend.setCallMini(false).catch(() => {});
  }, [isMini]);
  const mini = () => {
    if (!isMini) toggle(backend.setCallMini(true));
    setMini(!isMini);
  };
  const details = [
    quality?.height && t.calls.lines(quality.height),
    quality?.delay != null && t.calls.delay(quality.delay),
    quality?.loss != null && t.calls.loss(quality.loss),
  ].filter(Boolean);
  const { own, peer } = call;
  // Only the system can draw the video of a call, in a place that the page leaves free.
  const hasVideo = useValue((state) => state.calls === 'available') && call.canVideo && (own.camera || peer.camera);
  const toggle = (command: Promise<void>) => void store.attempt(command);
  return (
    <div class={hasVideo ? 'call-talk with-video' : 'call-talk'}>
      <header>
        <div class="call-title">
          <h1 id="call-name" tabIndex={-1} autofocus>
            <bdi>{name}</bdi>
          </h1>
          <time aria-label={t.calls.lasts(t.calls.duration(seconds))}>{timer(seconds)}</time>
          {call.canRecord && (
            <IconButton
              icon="record"
              label={call.recording ? t.calls.stopRecording : t.calls.record}
              aria-pressed={call.recording}
              onClick={() => toggle(backend.setCallRecording(call.id, !call.recording))}
            />
          )}
          {!backend.isPhone() && (
            <IconButton icon="mini" label={isMini ? t.calls.fullWindow : t.calls.smallWindow} aria-pressed={isMini} onClick={mini} />
          )}
          <IconButton icon="down" label={t.calls.hide} onClick={() => store.hideCall()} />
        </div>
        <div class="call-path" role="status">
          <PathMark isDirect={call.direct === true} />
          <p>
            <strong>
              {call.interrupted
                ? t.calls.interrupted
                : call.direct === null
                  ? t.calls.searching
                  : call.direct
                    ? t.calls.direct
                    : t.calls.throughServer}
            </strong>
            {details.length > 0 && <span>{details.join(', ')}</span>}
          </p>
        </div>
        {/* Whoever is recorded sees it for as long as it goes on. */}
        {(call.recording || call.peerRecording) && (
          <div class="call-recording" role="alert">
            {call.peerRecording && <p>{t.calls.peerRecording}</p>}
            {call.recording && <p>{t.calls.recording}</p>}
          </div>
        )}
      </header>
      <div class="call-person">
        {hasVideo ? <VideoRoom name={name} /> : <Face id={call.contact} name={name} />}
        <div role="status">
          {peer.muted && <p>{t.calls.peerMuted}</p>}
          {call.canVideo && !peer.camera && <p>{t.calls.peerWithoutVideo}</p>}
          {call.video && !call.canVideo && <p>{t.calls.noCommonVideo}</p>}
        </div>
        <Imitated />
      </div>
      {!isMini && <Devices call={call} />}
      <div class="call-controls">
        <button type="button" aria-pressed={own.muted} onClick={() => toggle(backend.setCallMuted(call.id, !own.muted))}>
          <Icon name="mic" />
          {t.calls.mute}
        </button>
        <button
          type="button"
          aria-pressed={!own.camera}
          disabled={!call.canVideo}
          onClick={() => toggle(backend.setCallCamera(call.id, !own.camera))}
        >
          <Icon name="video" />
          {t.calls.withoutVideo}
        </button>
        <button type="button" class="big no" onClick={() => toggle(backend.endCall(call.id))}>
          <Icon name="hangup" />
          {t.calls.hangUp}
        </button>
      </div>
    </div>
  );
}

/** Keeps a place free, on which the system draws the video. */
function VideoRoom({ name }: { name: string }) {
  const { backend } = useStore();
  const element = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const place = () => {
      const { left, top, width, height } = element.current!.getBoundingClientRect();
      const [x, y, w, h] = [left, top, width, height].map((side) => Math.round(side * devicePixelRatio));
      // It fails only while the app is closing.
      void backend.placeVideo([x!, y!, w!, h!]).catch(() => {});
    };
    place();
    const observer = new ResizeObserver(place);
    observer.observe(element.current!);
    // The place can also move without a new size.
    addEventListener('resize', place);
    return () => {
      observer.disconnect();
      removeEventListener('resize', place);
      void backend.placeVideo(null).catch(() => {});
    };
  }, []);
  return <div ref={element} class="call-video" role="img" aria-label={t.calls.videoOf(name)} />;
}

const DEVICE_KINDS: CallDeviceKind[] = ['camera', 'microphone', 'speaker'];

/** What is wrong with camera and sound, and which ones to use. */
function Devices({ call }: { call: Call }) {
  const store = useStore();
  const { backend } = store;
  const [devices, setDevices] = useState<CallDevices | null>(null);
  const [isOpen, setOpen] = useState(false);
  const look = () => backend.callDevices().then(setDevices, () => {});
  useEffect(() => {
    void look();
    const pause = setInterval(() => void look(), QUALITY_PAUSE);
    return () => clearInterval(pause);
  }, []);
  if (!devices) return null;
  const { own, peer, canVideo } = call;
  /** What becomes of a camera that does not work. */
  const next = (kind: CallDeviceKind, problem: string) =>
    kind !== 'camera' || problem === 'paused' ? '' : ` ${own.camera ? t.calls.cameraAgain : t.calls.cameraByHand}`;
  const choose = async (kind: CallDeviceKind, id: string) => {
    await store.attempt(backend.chooseCallDevice(kind, id || null));
    await look();
  };
  return (
    <div class="call-devices">
      <div role="status">
        {DEVICE_KINDS.map((kind) => {
          const { problem } = devices[kind];
          return problem && <p key={kind}>{t.calls.problems[kind][problem] + next(kind, problem)}</p>;
        })}
        {canVideo && peer.camera && devices.peerPaused && <p>{t.calls.peerPaused}</p>}
      </div>
      <button type="button" class="link" aria-expanded={isOpen} onClick={() => setOpen(!isOpen)}>
        {t.calls.devices}
      </button>
      {isOpen &&
        DEVICE_KINDS.map((kind) => {
          const { devices: known, chosen } = devices[kind];
          return (
            <label key={kind}>
              {t.calls.device[kind]}
              <select
                value={known.some(({ id }) => id === chosen) ? chosen! : ''}
                onChange={(event) => void choose(kind, event.currentTarget.value)}
              >
                <option value="">{t.calls.systemDevice}</option>
                {known.map(({ id, name }) => (
                  <option key={id} value={id}>
                    {name}
                  </option>
                ))}
              </select>
            </label>
          );
        })}
    </div>
  );
}

/** Two devices with a line between them, or with a server on the way. */
const PathMark = ({ isDirect }: { isDirect: boolean }) => (
  <svg viewBox="0 0 84 28" aria-hidden="true">
    {isDirect ? (
      <>
        <path d="M9 14h66" stroke="var(--accent)" stroke-width="5" />
        <circle cx="9" cy="14" r="8" fill="currentColor" />
        <circle cx="75" cy="14" r="8" fill="currentColor" />
      </>
    ) : (
      <>
        <path d="M9 20 42 8l33 12" fill="none" stroke="var(--accent)" stroke-width="3" stroke-dasharray="6 5" />
        <circle cx="9" cy="20" r="7" fill="currentColor" />
        <circle cx="75" cy="20" r="7" fill="currentColor" />
        <path d="M34 1h16v14H34z" fill="var(--bg)" stroke="currentColor" stroke-width="2.5" />
      </>
    )}
  </svg>
);

/** A call between the messages of a conversation. */
export const CallRow = ({ call, mine }: { call: CallRecord; mine: boolean }) => (
  <>
    <Icon name={call.video ? 'video' : 'phone'} />
    {callText(call, mine)}
  </>
);

/** Says why nobody can be called from here. */
export const CallsNotice = () => {
  const calls = useValue((state) => state.calls);
  if (calls === 'available' || calls === 'native') return null;
  return <p class="calls-notice">{calls === 'imitated' ? t.calls.imitated : t.calls.unavailable}</p>;
};

export function CallsPage() {
  const store = useStore();
  const [calls, setCalls] = useState<Found[] | null>(null);
  const [hasMore, setMore] = useState(false);
  const people = useValue((state) => state.overview);

  const load = async (before: Found[]) => {
    try {
      const page = await store.backend.callHistory(before.at(-1)?.message.position ?? null);
      setCalls([...before, ...page]);
      setMore(page.length > 0);
    } catch (error) {
      store.toast(errorText(error));
    }
  };
  useEffect(() => {
    void load([]);
    return store.onConversation(() => void load([]));
  }, []);

  // The person may have been removed since the list was read.
  const known = calls?.filter(({ contact }) => people?.people.some((person) => person.id === contact)) ?? [];
  return (
    <>
      <div class="head">
        <h1>{t.calls.title}</h1>
      </div>
      <CallsNotice />
      {calls && known.length === 0 && (
        <div class="empty">
          <Icon name="phone" />
          <h2>{t.calls.empty}</h2>
          <p>{t.calls.emptyText}</p>
        </div>
      )}
      <ul class="list calls">
        {known.map(({ contact, message }) => {
          const name = plain(store.nameOf(contact));
          const isMissed = !message.mine && message.call?.outcome !== 'answered' && message.call?.outcome !== 'declined';
          return (
            <li key={message.position} class="card">
              <Face id={contact} name={name} />
              <div class="body">
                <h2>
                  <button
                    type="button"
                    class="cover"
                    onClick={() => store.open({ kind: 'chat', contact, at: message.position })}
                  >
                    <bdi>{name}</bdi>
                  </button>
                </h2>
                <span class="when">
                  <time title={dateAndTime(message.sentAt)}>{listTime(message.sentAt, nowSeconds())}</time>
                </span>
                {message.call && <p class={isMissed ? 'last missed' : 'last'}>{callText(message.call, message.mine)}</p>}
              </div>
              <button
                type="button"
                class="call go"
                aria-label={t.people.callTo(name)}
                title={t.people.callTo(name)}
                onClick={() => void store.startCall(contact, false)}
              >
                <Icon name="phone" />
              </button>
            </li>
          );
        })}
      </ul>
      {hasMore && calls && calls.length >= 50 && (
        <div class="pad">
          <button type="button" class="big quiet" onClick={() => void load(calls)}>
            {t.search.more}
          </button>
        </div>
      )}
    </>
  );
}
