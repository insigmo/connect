// A voice message in a conversation, and the one that is being recorded.

import type { ComponentChildren } from 'preact';
import { useEffect, useRef, useState } from 'preact/hooks';
import type { Voice } from '../backend/types';
import { t } from '../i18n';
import { useCloser } from '../menu';
import { type Recording, useStore, useValue } from '../store';
import { Icon, IconButton } from '../ui';
import { type Sound, voiceTime } from '../voice';

/** The highest bar of a wave. */
const HIGHEST = 31;
/** Bars that are shown while somebody speaks, about three seconds. */
const LAST_BARS = 48;
/** How far the arrow keys go, in seconds. */
const STEP = 5;
/** How far a finger has to go to cancel and to let go, in pixels. */
const CANCEL = 110;
const LOCK = 70;
/** Nobody says anything in so many milliseconds. The finger has only touched the button. */
const TOO_SHORT = 700;

/** Bars of different heights. What has been heard is darker. */
function Wave({ bars, played = 1 }: { bars: number[]; played?: number }) {
  const path = bars
    .map((bar, index) => {
      const height = 3 + (bar / HIGHEST) * 29;
      return `M${index * 3 + 1.5} ${16 - height / 2 + 1}v${height - 2}`;
    })
    .join('');
  const size = `0 0 ${bars.length * 3} 32`;
  return (
    <>
      <svg viewBox={size} preserveAspectRatio="none" aria-hidden="true">
        <path d={path} />
      </svg>
      <svg viewBox={size} preserveAspectRatio="none" aria-hidden="true" style={{ clipPath: `inset(0 ${100 - played * 100}% 0 0)` }}>
        <path d={path} />
      </svg>
    </>
  );
}

const flat = Array.from({ length: 64 }, () => 0);

/** What is known about a voice message: `null` if it is none, nothing while it is being read. */
function useVoice(id: string): Voice | null | undefined {
  const store = useStore();
  const [read, setRead] = useState<{ id: string; voice: Voice | null }>();
  useEffect(() => {
    let isWanted = true;
    void store.voice(id).then((voice) => isWanted && setRead({ id, voice }));
    return () => void (isWanted = false);
  }, [id]);
  return read?.id === id ? read.voice : undefined;
}

interface VoiceBarProps {
  sound: Sound;
  /** Takes its place if the content is something else. */
  children: ComponentChildren;
}

/** Plays a voice message. A press on the wave jumps there. */
export function VoiceBar({ sound, children }: VoiceBarProps) {
  const store = useStore();
  const { player } = store;
  const voice = useVoice(sound.id);
  const isCurrent = useValue((state) => state.playing?.key === sound.key);
  const isPlaying = useValue((state) => state.playing?.key === sound.key && state.playing.isPlaying);
  const [, redraw] = useState(0);
  useEffect(() => (isCurrent ? player.onMove(() => redraw((count) => count + 1)) : undefined), [isCurrent]);
  if (voice === null) return <>{children}</>;

  const length = (voice?.millis ?? 0) / 1000;
  const position = isCurrent ? Math.min(player.position, length) : 0;
  const jump = (seconds: number) => void player.play(sound, Math.min(Math.max(seconds, 0), length));
  const onKeyDown = (event: KeyboardEvent) => {
    const by = event.key === 'ArrowLeft' ? -STEP : event.key === 'ArrowRight' ? STEP : 0;
    if (by === 0) return;
    event.preventDefault();
    event.stopPropagation();
    jump(position + by);
  };
  return (
    <div class="voice">
      <IconButton
        icon={isPlaying ? 'pause' : 'play'}
        class=""
        label={isPlaying ? t.voice.pause : t.voice.play}
        disabled={!voice}
        onClick={() => (isPlaying ? player.pause() : void player.play(sound))}
      />
      <div>
        <div
          class="wave"
          role="slider"
          tabIndex={0}
          aria-label={t.voice.position}
          aria-valuemin={0}
          aria-valuemax={Math.round(length)}
          aria-valuenow={Math.round(position)}
          aria-valuetext={t.voice.place(voiceTime(position), voiceTime(length))}
          onClick={(event) => {
            const { left, width } = event.currentTarget.getBoundingClientRect();
            if (voice) jump(((event.clientX - left) / Math.max(width, 1)) * length);
          }}
          onKeyDown={onKeyDown}
        >
          <Wave bars={voice?.wave.length ? voice.wave : flat} played={isCurrent ? position / Math.max(length, 0.001) : 0} />
        </div>
        <p class="voice-time">{isCurrent ? t.voice.place(voiceTime(position), voiceTime(length)) : voice ? voiceTime(length) : '\u00a0'}</p>
      </div>
      {isCurrent && (
        <button type="button" class="speed" aria-label={t.voice.speed(player.speed)} title={t.voice.speed(player.speed)} onClick={() => player.changeSpeed()}>
          {t.voice.times(player.speed)}
        </button>
      )}
    </div>
  );
}

/** Takes the place of the field to write while somebody speaks. */
export function RecordingPanel() {
  const store = useStore();
  const recording = useValue((state) => state.recording);
  useCloser(recording !== null, () => store.cancelRecording());
  if (!recording) return null;
  const { isOpen, isHeld, millis, levels } = recording;
  const last = levels.slice(-LAST_BARS);
  const bars = [...flat.slice(0, LAST_BARS - last.length), ...last.map((level) => (level / 100) * HIGHEST)];
  return (
    <div class="recording">
      <span class="red-dot" aria-hidden="true" />
      {isOpen ? <time>{voiceTime(millis / 1000)}</time> : <span>{t.voice.opening}</span>}
      <div class="wave">
        <Wave bars={bars} />
      </div>
      {isHeld ? (
        <span class="slide" aria-hidden="true">
          <Icon name="back" />
          {t.voice.slide}
        </span>
      ) : (
        <button type="button" class="link" onClick={() => store.cancelRecording()}>
          {t.voice.cancel}
        </button>
      )}
      <span class="vh" role="status">
        {isOpen && t.voice.recording}
      </span>
    </div>
  );
}

interface RecordButtonProps {
  talk: string;
  onSend: () => void;
}

const isHeld = (recording: Recording | null) => recording?.isHeld === true;

/**
 * The microphone in the place of the button to send. A finger holds it while it speaks: to
 * the left it cancels, upwards it lets go and the recording goes on. A mouse and a screen
 * reader only press it, and then it sends.
 */
export function RecordButton({ talk, onSend }: RecordButtonProps) {
  const store = useStore();
  const isRecording = useValue((state) => state.recording !== null);
  const isHolding = useValue((state) => isHeld(state.recording));
  const start = useRef<{ x: number; y: number } | null>(null);
  /** The press that follows belongs to the finger that has just been lifted. */
  const wasHeld = useRef(false);
  const element = useRef<HTMLButtonElement>(null);
  const pull = (x: number, y: number) => {
    const { style } = element.current!.parentElement!;
    style.setProperty('--left', `${Math.min(0, x)}px`);
    style.setProperty('--up', `${Math.max(-LOCK, Math.min(0, y))}px`);
  };
  const end = () => {
    start.current = null;
    pull(0, 0);
  };

  const release = () => {
    const { recording } = store.state;
    if (!recording) return;
    if (recording.millis >= TOO_SHORT) return onSend();
    store.cancelRecording();
    store.toast(t.voice.hold);
  };
  return (
    <span class={isHolding ? 'record held' : 'record'}>
      {isHolding && (
        <span class="lock" aria-hidden="true">
          <Icon name="lock" />
          <Icon name="up" />
        </span>
      )}
      <button
        ref={element}
        type="button"
        class={isRecording ? 'sq go' : 'sq plain'}
        aria-label={isRecording && !isHolding ? t.chat.send : t.voice.record}
        title={isRecording ? t.chat.send : t.voice.record}
        // It would open the menu of the webview after a moment.
        onContextMenu={(event) => event.preventDefault()}
        onPointerDown={(event) => {
          wasHeld.current = event.pointerType !== 'mouse' && !isRecording;
          if (!wasHeld.current) return;
          event.currentTarget.setPointerCapture(event.pointerId);
          start.current = { x: event.clientX, y: event.clientY };
          void store.startRecording(talk, true);
        }}
        onPointerMove={(event) => {
          if (!start.current) return;
          const [x, y] = [event.clientX - start.current.x, event.clientY - start.current.y];
          if (x < -CANCEL) {
            end();
            store.cancelRecording();
          } else if (y < -LOCK && y < x) {
            end();
            store.letGo();
          } else pull(x, y);
        }}
        onPointerUp={() => {
          if (!start.current) return;
          end();
          release();
        }}
        onPointerCancel={() => {
          if (!start.current) return;
          end();
          // The system has taken the finger away. Nothing is sent that the user has not meant to.
          store.letGo();
        }}
        onClick={() => {
          if (wasHeld.current) wasHeld.current = false;
          else if (isRecording) onSend();
          else void store.startRecording(talk, false);
        }}
      >
        <Icon name={isRecording && !isHolding ? 'send' : 'mic'} />
      </button>
    </span>
  );
}
