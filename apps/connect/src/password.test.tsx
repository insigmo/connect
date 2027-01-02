// The password of the app: what it hides, and when the app locks itself.

import { act } from 'preact/test-utils';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { watchIdle } from './autolock';
import { BackendError, type Call, type Settings } from './backend/types';
import { t } from './i18n';
import { person, place, press, settle, show, standIn, write } from './stand-in';

const PROTECTED: Settings = {
  id: 'cd'.repeat(32),
  name: 'Ира',
  downloadLimit: 0,
  notices: 'full',
  privacy: { readReceipts: true, typing: true },
  protection: { password: true, panic: false },
  version: '1',
  publicRelays: true,
  photo: null,
  about: '',
};

afterEach(() => {
  vi.useRealTimers();
});

describe('the password', () => {
  it('is asked for before anything is read', async () => {
    const { backend, sent } = standIn({ people: [person] }, [], {
      status: async () => ({ phase: 'password' }),
      unlock: async () => {
        throw new BackendError('wrongPassword');
      },
    });
    await show(backend);
    expect(place.textContent).not.toContain(person.name);
    expect(sent('overview')).toEqual([]);

    await write('#password', 'not this one');
    await press(t.password.open);

    expect(sent('unlock')).toEqual([['not this one']]);
    expect(place.textContent).toContain(t.errors.wrongPassword);
  });

  it('leaves nothing of the profile behind when the app is locked', async () => {
    const { backend, emit } = standIn({ people: [person] });
    const store = await show(backend);
    expect(place.textContent).toContain(person.name);

    await emit({ type: 'status', status: { phase: 'password' } });
    await settle();

    expect(place.textContent).not.toContain(person.name);
    expect(store.state.overview).toBeNull();
    expect(store.state.settings).toBeNull();
  });

  it('locks with a key', async () => {
    const { backend, sent } = standIn({ people: [person] }, [], { settings: async () => PROTECTED });
    await show(backend);

    await act(async () => void dispatchEvent(new KeyboardEvent('keydown', { key: 'l', code: 'KeyL', ctrlKey: true })));
    await settle();

    expect(sent('lock')).toEqual([[]]);
  });

  it('says nothing about what arrives behind the lock', async () => {
    const { backend, emit } = standIn({ people: [person] });
    const store = await show(backend);
    backend.overview = async () => {
      throw new BackendError('passwordNeeded');
    };
    store.set({ recording: { talk: person.id, isOpen: true, isHeld: false, millis: 0, levels: [] } });

    await emit({ type: 'status', status: { phase: 'password' } });
    await emit({ type: 'people' });
    await settle();

    expect(store.state.toast).toBeNull();
    expect(store.state.recording).toBeNull();
  });

  it('stays open during a call, which could not be ended from the lock screen', async () => {
    const { backend, sent } = standIn({ people: [person] }, [], { settings: async () => PROTECTED });
    const store = await show(backend);
    const call: Call = {
      id: '1',
      contact: person.id,
      outgoing: true,
      video: false,
      phase: 'active',
      end: null,
      own: { muted: false, camera: false },
      peer: { muted: false, camera: false },
      canVideo: false,
      direct: true,
      interrupted: false,
      recording: false,
      peerRecording: false,
      canRecord: false,
      answeredAt: 0,
    };
    store.set({ call });

    await act(async () => void store.lock());
    await settle();

    expect(sent('lock')).toEqual([]);
    expect(place.textContent).toContain(t.password.inCall);
  });

  it('locks by itself after a while without a touch', () => {
    vi.useFakeTimers();
    const lock = vi.fn();
    const stop = watchIdle(() => false, lock);

    vi.advanceTimersByTime(4 * 60_000);
    dispatchEvent(new Event('pointerdown'));
    vi.advanceTimersByTime(4 * 60_000);
    expect(lock).not.toHaveBeenCalled();

    vi.advanceTimersByTime(2 * 60_000);
    expect(lock).toHaveBeenCalledTimes(1);
    stop();
  });
});
