// Voice messages: how they are recognised, and the one that is being heard.

import { BackendError, type Backend } from './backend/types';

/** How files of voice messages are called. The same rule is in `voice.rs`. */
export const isVoice = (name: string) => /^voice-\d{8}-\d{6}\.ogg$/.test(name);

/** A name for a voice message that was recorded at this time. */
export function voiceName(date: Date): string {
  const digits = (value: number, length = 2) => String(value).padStart(length, '0');
  const day = digits(date.getFullYear(), 4) + digits(date.getMonth() + 1) + digits(date.getDate());
  const time = digits(date.getHours()) + digits(date.getMinutes()) + digits(date.getSeconds());
  return `voice-${day}-${time}.ogg`;
}

/** 75.4 becomes `1:15`. */
export function voiceTime(seconds: number): string {
  const whole = Math.floor(seconds);
  return `${Math.floor(whole / 60)}:${String(whole % 60).padStart(2, '0')}`;
}

/** Where a voice message is shown, and what the Rust side knows it by. */
export interface Sound {
  /** Differs between two messages with the same file. */
  key: string;
  id: string;
}

export const SPEEDS = [1, 1.5, 2] as const;
export type Speed = (typeof SPEEDS)[number];

const SPEED_KEY = 'voice-speed';
const savedSpeed = (): Speed => SPEEDS.find((speed) => String(speed) === localStorage.getItem(SPEED_KEY)) ?? 1;

/** What everybody may know about the player. Where it is at the moment changes all the time, see `onMove`. */
export interface Playing {
  key: string;
  isPlaying: boolean;
}

/** An iPhone plays Opus in Ogg since iOS 18.4. */
const playsOgg = () => new Audio().canPlayType('audio/ogg; codecs=opus') !== '';

/** Plays one voice message at a time. */
export class Player {
  /** What comes after the one that has ended. */
  next: (key: string) => Sound | null = () => null;

  #sound: Sound | null = null;
  #audio: HTMLAudioElement | null = null;
  #speed = savedSpeed();
  readonly #movers = new Set<() => void>();
  readonly #backend: Backend;
  readonly #report: (playing: Playing | null) => void;
  readonly #fail: (error: unknown) => void;

  constructor(backend: Backend, report: (playing: Playing | null) => void, fail: (error: unknown) => void) {
    this.#backend = backend;
    this.#report = report;
    this.#fail = fail;
  }

  get speed(): Speed {
    return this.#speed;
  }

  /** Seconds from the beginning. */
  get position(): number {
    return this.#audio?.currentTime ?? 0;
  }

  /** Calls `mover` whenever `position` or `speed` has changed. */
  onMove(mover: () => void) {
    this.#movers.add(mover);
    return () => void this.#movers.delete(mover);
  }

  #moved() {
    for (const mover of [...this.#movers]) mover();
  }

  /** Goes on with the same one, or begins another. `at` is a place in it, in seconds. */
  async play(sound: Sound, at?: number) {
    if (this.#sound?.key !== sound.key) {
      this.stop();
      this.#sound = sound;
      this.#report({ key: sound.key, isPlaying: true });
      try {
        const audio = await this.#load(sound, !playsOgg());
        // Something else was chosen in the meantime.
        if (this.#sound !== sound) return URL.revokeObjectURL(audio.src);
        this.#audio = audio;
        this.#listen(audio, sound);
      } catch (error) {
        if (this.#sound !== sound) return;
        this.stop();
        return this.#fail(error);
      }
    }
    if (at !== undefined) this.seek(at);
    const audio = this.#audio;
    await audio?.play().catch(() => {
      if (this.#audio === audio) this.#report({ key: sound.key, isPlaying: false });
    });
  }

  pause() {
    if (this.#audio) this.#audio.pause();
    // Its content is still being read.
    else if (this.#sound) this.stop();
  }

  stop() {
    const audio = this.#audio;
    this.#sound = null;
    this.#audio = null;
    if (audio) {
      audio.onplay = audio.onpause = audio.onended = audio.ontimeupdate = audio.onerror = null;
      audio.pause();
      URL.revokeObjectURL(audio.src);
    }
    this.#report(null);
  }

  seek(seconds: number) {
    if (!this.#audio) return;
    this.#audio.currentTime = Math.max(0, seconds);
    this.#moved();
  }

  /** Switches to the next speed, which stays for all voice messages. */
  changeSpeed() {
    this.#speed = SPEEDS[(SPEEDS.indexOf(this.#speed) + 1) % SPEEDS.length]!;
    localStorage.setItem(SPEED_KEY, String(this.#speed));
    if (this.#audio) this.#audio.playbackRate = this.#speed;
    this.#moved();
  }

  /** `isPlain`: without the codec, for a webview that cannot play the file itself. */
  async #load(sound: Sound, isPlain: boolean): Promise<HTMLAudioElement> {
    const content = await this.#backend.voiceSound(sound.id, isPlain);
    const url = URL.createObjectURL(new Blob([content], { type: isPlain ? 'audio/wav' : 'audio/ogg' }));
    const audio = new Audio(url);
    const isReady = await new Promise<boolean>((done) => {
      audio.onloadedmetadata = () => done(true);
      audio.onerror = () => done(false);
    });
    if (isReady) return audio;
    URL.revokeObjectURL(url);
    if (isPlain) throw new BackendError('fileUnavailable');
    return this.#load(sound, true);
  }

  #listen(audio: HTMLAudioElement, sound: Sound) {
    audio.playbackRate = this.#speed;
    const draw = () => {
      if (this.#audio !== audio || audio.paused) return;
      this.#moved();
      requestAnimationFrame(draw);
    };
    audio.onplay = () => {
      this.#report({ key: sound.key, isPlaying: true });
      draw();
    };
    audio.onpause = () => this.#report({ key: sound.key, isPlaying: false });
    // A page that nobody sees gets no frames.
    audio.ontimeupdate = () => this.#moved();
    audio.onended = () => {
      const next = this.next(sound.key);
      if (next) void this.play(next);
      else this.stop();
    };
  }
}
