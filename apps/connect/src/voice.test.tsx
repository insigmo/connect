// Voice messages: recording with a mouse and with a finger, and listening.

import { act } from 'preact/test-utils';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { type Backend, BackendError, type Message, type PickedFile } from './backend/types';
import { t } from './i18n';
import { button, call, message, person, place, press, settle, show, standIn, write } from './stand-in';
import { isVoice } from './voice';

const NAME = 'voice-20261231-184507.ogg';
const file = (hash: string, name = NAME) => ({ hash, name, size: 900, state: 'present' as const });
const voice = (id: number, more: Partial<Message> = {}): Message => ({
  ...message,
  id: `0${id}`,
  position: id,
  text: '',
  files: [file(`hash ${id}`)],
  ...more,
});
const wave = Array.from({ length: 64 }, (_, index) => index % 32);

/** Stands in for the sound of the browser. */
class FakeAudio {
  static all: FakeAudio[] = [];
  static plays = 'probably';
  static broken: string[] = [];

  src: string;
  currentTime = 0;
  playbackRate = 1;
  paused = true;
  onloadedmetadata?: () => void;
  onerror?: () => void;
  onplay?: () => void;
  onpause?: () => void;
  onended?: () => void;
  ontimeupdate?: () => void;

  constructor(src = '') {
    this.src = src;
    if (!src) return;
    FakeAudio.all.push(this);
    setTimeout(() => (FakeAudio.broken.includes(src) ? this.onerror : this.onloadedmetadata)?.());
  }

  canPlayType = () => FakeAudio.plays;

  async play() {
    this.paused = false;
    this.onplay?.();
  }

  pause() {
    if (this.paused) return;
    this.paused = true;
    this.onpause?.();
  }
}

const last = () => FakeAudio.all.at(-1)!;

beforeEach(() => {
  Object.assign(FakeAudio, { all: [], plays: 'probably', broken: [] });
  vi.stubGlobal('Audio', FakeAudio);
  let count = 0;
  vi.spyOn(URL, 'createObjectURL').mockImplementation((blob) => `blob:${(blob as Blob).type}:${(count += 1)}`);
  vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {});
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const open = async (messages: Message[], change: Partial<Backend> = {}) => {
  const picked: PickedFile = { token: 'recorded', name: NAME, size: 900 };
  const stand = standIn({ people: [person] }, messages, {
    canRecord: async () => true,
    startRecording: async () => {},
    finishRecording: async () => picked,
    cancelRecording: async () => {},
    forgetFiles: async () => {},
    voice: async () => ({ millis: 12_000, wave }),
    voiceSound: async () => new Uint8Array(3),
    ...change,
  });
  const store = await show(stand.backend);
  await press('Марина');
  await settle();
  const speak = (millis: number) => stand.emit({ type: 'recording', millis, level: 50 });
  return { ...stand, store, speak };
};

describe('the name of a voice message', () => {
  it('is never shown where there is only room for one line', async () => {
    const people = [{ ...person, last: { mine: true, text: '', fileName: NAME, deleted: false, delivery: 'read' as const, call: null, at: 1 } }];
    const { backend } = standIn({ people });
    await show(backend);
    expect(document.querySelector('.card .last')!.textContent).toBe(t.people.you + t.voice.title);
    const notice = { talk: person.id, request: false, group: false, title: 'Марина', author: null, text: null, file: NAME, missedCall: false, quiet: false, unread: 1 };
    expect(t.notices.show(notice).text).toBe(t.voice.title);
  });
});

describe('recording with a mouse', () => {
  it('begins with a press and sends with the next one', async () => {
    const { store, sent, speak } = await open([message]);
    await act(async () => store.compose(person.id, { replyTo: { mine: false, id: '01', state: 'known', text: 'Привет', fileName: null, position: 1 } }));
    await press(t.voice.record);
    expect(place.textContent).toContain(t.voice.opening);
    await speak(1_240);
    await speak(1_300);
    expect(document.querySelector('.recording time')!.textContent).toBe('0:01');
    expect(document.querySelector('textarea')).toBeNull();
    await press(t.chat.send);
    expect(isVoice((sent('finishRecording') as [string][])[0]![0])).toBe(true);
    expect(sent('send')).toEqual([[person.id, { text: '', files: ['recorded'], replyTo: { mine: false, id: '01' } }]]);
    expect(store.composition(person.id)).toMatchObject({ files: [], replyTo: null });
    expect(document.querySelector('textarea')).not.toBeNull();
  });

  it('is cancelled by a button and by the escape key', async () => {
    const { store, sent, speak } = await open([message]);
    await press(t.voice.record);
    await speak(5_000);
    await press(t.voice.cancel);
    expect(store.state.recording).toBeNull();
    await press(t.voice.record);
    await act(async () => expect(store.closeLast()).toBe(true));
    expect(store.state.recording).toBeNull();
    expect(sent('cancelRecording')).toHaveLength(2);
    expect(sent('send')).toEqual([]);
  });

  it('is offered only where there is nothing else to send', async () => {
    const { store } = await open([message]);
    await write('textarea', 'Да');
    expect(() => button(t.voice.record)).toThrow();
    button(t.chat.send);
    await write('textarea', '');
    button(t.voice.record);
    await act(async () => store.compose(person.id, { editing: { mine: true, id: '01' } }));
    expect(() => button(t.voice.record)).toThrow();
  });

  it('is not offered without a microphone that the app can use', async () => {
    await open([message], { canRecord: async () => false });
    expect(() => button(t.voice.record)).toThrow();
    expect(button(t.chat.send).disabled).toBe(true);
  });

  it('says why it does not work', async () => {
    const refuse = async () => {
      throw new BackendError('microphoneDenied');
    };
    const { store } = await open([message], { startRecording: refuse });
    await press(t.voice.record);
    expect(store.state.recording).toBeNull();
    expect(place.textContent).toContain(t.errors.microphoneDenied);
  });

  it('keeps what was said when something interrupts it or the message does not leave', async () => {
    const fail = async () => {
      throw new BackendError('stopped');
    };
    const { store, emit, speak } = await open([message], { send: fail });
    await press(t.voice.record);
    await speak(3_000);
    await emit({ type: 'recordingEnded' });
    await vi.waitFor(() => expect(button(t.voice.play).disabled).toBe(false));
    expect(store.composition(person.id).files).toMatchObject([{ token: 'recorded' }]);
    // It can be heard before it is sent, and removed.
    await press(t.voice.play);
    expect(store.state.playing).toEqual({ key: 'recorded', isPlaying: true });
    await press(t.voice.remove);
    expect(store.composition(person.id).files).toEqual([]);
    expect(store.state.playing).toBeNull();

    await press(t.voice.record);
    await speak(3_000);
    await press(t.chat.send);
    expect(store.composition(person.id).files).toMatchObject([{ token: 'recorded' }]);
    expect(place.textContent).toContain(t.errors.stopped);
  });

  it('keeps what was said when the user goes to another conversation', async () => {
    const { store, speak } = await open([message]);
    await press(t.voice.record);
    await speak(3_000);
    await act(async () => store.closePages());
    await settle();
    expect(store.composition(person.id).files).toMatchObject([{ token: 'recorded' }]);
    expect(document.querySelector('.card .last')!.textContent).toBe(t.people.draft + t.voice.title);
  });
});

describe('recording with a finger', () => {
  const microphone = () => document.querySelector<HTMLButtonElement>('.record button')!;
  const touch = (type: string, x = 0, y = 0) => {
    HTMLElement.prototype.setPointerCapture ??= () => {};
    const event = Object.assign(new Event(`pointer${type}`, { bubbles: true, cancelable: true }), {
      pointerType: 'touch',
      pointerId: 1,
      clientX: 300 + x,
      clientY: 700 + y,
    });
    return act(async () => void microphone().dispatchEvent(event));
  };
  /** The browser adds a press when the finger is lifted. */
  const lift = async () => {
    await touch('up');
    await act(async () => microphone()?.click());
    await settle();
  };

  it('lasts as long as the finger stays', async () => {
    const { store, sent, speak } = await open([message]);
    await touch('down');
    expect(store.state.recording).toMatchObject({ isHeld: true });
    await speak(2_000);
    await touch('move', -40, 3);
    await lift();
    expect(sent('send')).toEqual([[person.id, { text: '', files: ['recorded'], replyTo: null }]]);
    expect(sent('startRecording')).toHaveLength(1);
  });

  it('is cancelled to the left', async () => {
    const { store, sent, speak } = await open([message]);
    await touch('down');
    await speak(2_000);
    await touch('move', -150, 5);
    expect(store.state.recording).toBeNull();
    await lift();
    expect([sent('send'), sent('startRecording')]).toMatchObject([[], [[]]]);
    expect(sent('cancelRecording')).toHaveLength(1);
  });

  it('goes on by itself after a move upwards', async () => {
    const { store, sent, speak } = await open([message]);
    await touch('down');
    await speak(1_000);
    await touch('move', -10, -90);
    await lift();
    expect(store.state.recording).toMatchObject({ isHeld: false });
    expect(sent('send')).toEqual([]);
    await speak(9_000);
    // Now it has the buttons of a computer.
    button(t.voice.cancel);
    await touch('down');
    await lift();
    expect(sent('send')).toHaveLength(1);
  });

  it('needs more than a touch', async () => {
    const { store, sent, speak } = await open([message]);
    await touch('down');
    await speak(300);
    await lift();
    expect(store.state.recording).toBeNull();
    expect(sent('send')).toEqual([]);
    expect(place.textContent).toContain(t.voice.hold);
  });

  it('sends nothing when the system takes the finger away', async () => {
    const { store, sent, speak } = await open([message]);
    await touch('down');
    await speak(2_000);
    await touch('cancel');
    expect(store.state.recording).toMatchObject({ isHeld: false });
    expect(sent('send')).toEqual([]);
  });
});

describe('listening', () => {
  const sliders = () => [...document.querySelectorAll<HTMLElement>('.wave[role="slider"]')];
  const jumpTo = (slider: HTMLElement, part: number) => {
    slider.getBoundingClientRect = () => ({ left: 100, width: 200 }) as DOMRect;
    return act(async () => void slider.dispatchEvent(new MouseEvent('click', { bubbles: true, clientX: 100 + 200 * part })));
  };

  it('plays, pauses, jumps and changes the speed', async () => {
    const { sent, store } = await open([voice(1)]);
    expect(document.querySelector('.voice-time')!.textContent).toBe('0:12');
    await press(t.voice.play);
    expect(sent('voiceSound')).toEqual([['hash 1', false]]);
    expect(last().paused).toBe(false);
    last().currentTime = 3.4;
    await act(async () => last().ontimeupdate!());
    expect(document.querySelector('.voice-time')!.textContent).toBe('0:03 / 0:12');

    await press(t.voice.speed(1));
    await press(t.voice.speed(1.5));
    expect(last().playbackRate).toBe(2);
    await press(t.voice.pause);
    expect(store.state.playing).toMatchObject({ isPlaying: false });

    await jumpTo(sliders()[0]!, 0.5);
    expect([last().currentTime, last().paused]).toEqual([6, false]);
    const right = new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true });
    await act(async () => void sliders()[0]!.dispatchEvent(right));
    expect(last().currentTime).toBe(11);
    expect(FakeAudio.all).toHaveLength(1);
  });

  it('remembers the speed and begins in the middle if the wave is pressed', async () => {
    localStorage.setItem('voice-speed', '1.5');
    await open([voice(1)]);
    await jumpTo(sliders()[0]!, 0.25);
    await settle();
    expect([last().currentTime, last().playbackRate]).toEqual([3, 1.5]);
  });

  it('goes on with the next voice message, but not over other messages', async () => {
    const { store } = await open([voice(1), voice(2), { ...message, id: '03', position: 3 }, voice(4)]);
    await act(async () => document.querySelectorAll<HTMLButtonElement>('.voice > button')[0]!.click());
    await settle();
    expect(store.state.playing?.key).toBe('t01:hash 1');
    await act(async () => last().onended!());
    await settle();
    expect(store.state.playing).toEqual({ key: 't02:hash 2', isPlaying: true });
    await act(async () => last().onended!());
    await settle();
    expect(store.state.playing).toBeNull();
  });

  it('is not begun if the user changes their mind while it is being read', async () => {
    let answer = (_: Uint8Array<ArrayBuffer>) => {};
    const voiceSound = () => new Promise<Uint8Array<ArrayBuffer>>((done) => (answer = done));
    const { store } = await open([voice(1)], { voiceSound });
    await press(t.voice.play);
    await press(t.voice.pause);
    expect(store.state.playing).toBeNull();
    answer(new Uint8Array(3));
    await settle();
    await settle();
    expect(store.state.playing).toBeNull();
    expect(FakeAudio.all.every((audio) => audio.paused)).toBe(true);
  });

  it('says so if the browser refuses to play', async () => {
    const { store } = await open([voice(1)]);
    vi.spyOn(FakeAudio.prototype, 'play').mockRejectedValue(new Error('NotAllowedError'));
    await press(t.voice.play);
    await vi.waitFor(() => expect(store.state.playing).toEqual({ key: 't01:hash 1', isPlaying: false }));
  });

  it('takes the sound without the codec where the browser cannot play it', async () => {
    FakeAudio.plays = '';
    const { sent } = await open([voice(1)]);
    await press(t.voice.play);
    expect(sent('voiceSound')).toEqual([['hash 1', true]]);
    expect(last().src).toMatch(/^blob:audio\/wav/);
  });

  it('tries the other sound if the first one cannot be played after all', async () => {
    FakeAudio.broken = ['blob:audio/ogg:1'];
    const { sent, store } = await open([voice(1)]);
    await press(t.voice.play);
    await vi.waitFor(() => expect(sent('voiceSound')).toEqual([['hash 1', false], ['hash 1', true]]));
    await settle();
    expect(store.state.playing).toMatchObject({ isPlaying: true });

    FakeAudio.broken = ['blob:audio/ogg:3', 'blob:audio/wav:4'];
    await act(async () => store.player.stop());
    await press(t.voice.play);
    await vi.waitFor(() => expect(place.textContent).toContain(t.errors.fileUnavailable));
    expect(store.state.playing).toBeNull();
  });

  it('stops for a call and with the conversation', async () => {
    const { store, emit } = await open([voice(1)]);
    await press(t.voice.play);
    await emit({ type: 'call', call });
    expect(last().paused).toBe(true);
    await act(async () => store.closePages());
    expect(store.state.playing).toBeNull();
  });

  it('stops when the message is removed', async () => {
    const messages = [voice(1), voice(2)];
    const { store, emit } = await open(messages);
    await act(async () => document.querySelectorAll<HTMLButtonElement>('.voice > button')[1]!.click());
    await settle();
    messages[0] = voice(1, { files: [], deleted: true });
    await emit({ type: 'conversation', contact: person.id });
    await settle();
    expect(store.state.playing).not.toBeNull();
    messages[1] = voice(2, { files: [], deleted: true });
    await emit({ type: 'conversation', contact: person.id });
    await vi.waitFor(() => expect(store.state.playing).toBeNull());
  });

  it('shows something else with such a name as a file', async () => {
    await open([voice(1)], { voice: async () => null });
    expect(document.querySelector('.voice')).toBeNull();
    button(t.file.save(NAME));
  });

  it('shows one that has not arrived yet as a file with a clear name', async () => {
    await open([voice(1, { files: [{ ...file('a'), state: 'wanted' }] })]);
    expect(document.querySelector('.file-name')!.textContent).toBe(t.voice.title);
  });

  it('is saved as a file from the menu', async () => {
    const { sent } = await open([voice(1)], { saveFile: async () => ({ token: null }) });
    await press(t.chat.actions);
    await press(t.voice.save);
    expect(sent('saveFile')).toEqual([['hash 1', NAME]]);
    expect(place.textContent).toContain(t.file.saved);
  });
});
