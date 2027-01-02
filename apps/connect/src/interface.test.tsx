// Draws the real screens on top of a small stand-in for the Rust side.

import { act } from 'preact/test-utils';
import { describe, expect, it, vi } from 'vitest';
import { type Backend, BackendError, type Call, type CallDevice, type Message } from './backend/types';
import { t } from './i18n';
import { Store } from './store';
import { button, call, message, person, place, press, settle, show, standIn, write } from './stand-in';

const HOSTILE = '<img src=x onerror="window.pwned=1"><script>window.pwned=1</script>';

const openSection = async (section: keyof typeof t.me.sections) => {
  await press(t.tabs.me);
  await press(new RegExp(`^${t.me.sections[section]}`));
};

describe('the interface', () => {
  it('shows untrusted text as text', async () => {
    const hostile: Message = {
      ...message,
      text: `${HOSTILE} javascript:alert(1)`,
      replyTo: { mine: false, id: '9', state: 'known', text: HOSTILE, fileName: null, position: 1 },
      reactions: [{ mine: false, reaction: HOSTILE }],
      files: [{ hash: 'h', name: HOSTILE, size: 1, state: 'tooLarge' }],
    };
    const last = { mine: false, text: HOSTILE, fileName: null, deleted: false, delivery: 'read' as const, call: null, at: 1 };
    const { backend } = standIn(
      {
        people: [{ ...person, name: HOSTILE, last }],
        requests: [{ id: 'ef'.repeat(32), name: HOSTILE, receivedAt: 1, approved: false }],
      },
      [hostile],
    );
    await show(backend);
    await act(async () => document.querySelector<HTMLElement>('.cover')!.click());
    await settle();
    expect(document.querySelectorAll('script, img')).toHaveLength(0);
    expect(document.querySelector('.m .text')!.textContent).toBe(hostile.text);
    expect((window as { pwned?: number }).pwned).toBeUndefined();
  });

  it('asks before a link is opened', async () => {
    const { backend, sent } = standIn({ people: [person] }, [{ ...message, text: 'https://a.example/x' }]);
    await show(backend);
    await press('Марина');
    expect(document.querySelectorAll('a')).toHaveLength(0);
    await press('https://a.example/x');
    expect(sent('openLink')).toEqual([]);
    await press(t.link.open);
    expect(sent('openLink')).toEqual([['https://a.example/x']]);
  });

  it('creates a profile only with a name and says what does not work yet', async () => {
    const { backend, sent } = standIn({}, [], { status: async () => ({ phase: 'new' }), isPhone: () => true });
    await show(backend);
    expect(button(t.start.begin).disabled).toBe(true);
    const later = button(new RegExp(t.start.restore));
    expect(later.disabled).toBe(true);
    expect(later.textContent).toContain(t.start.notYet);
    await write('#name', '  Ира ');
    await press(t.start.begin);
    expect(sent('createProfile')).toEqual([['Ира']]);
  });

  it('finds conversations by name and messages by text in one field', async () => {
    const found = { contact: person.id, message: { ...message, text: 'Чай в пять' } };
    const { backend, sent } = standIn({ people: [person, { ...person, id: 'cd'.repeat(32), name: 'Олег' }] }, [], {
      search: async () => [found],
    });
    const store = await show(backend);
    await write('.finder input', 'мар');
    expect([...document.querySelectorAll('.card .cover')].map((card) => card.textContent)).toEqual(['Марина']);
    await vi.waitFor(() => expect(place.textContent).toContain('Чай в пять'));
    expect(sent('search')).toEqual([['мар', null, null]]);
    // The back button leaves the search before it leaves the app.
    await act(async () => expect(store.closeLast()).toBe(true));
    expect(document.querySelectorAll('.card')).toHaveLength(2);
  });

  it('shows what was begun to write, and a menu with a right click', async () => {
    const { backend, sent } = standIn({ people: [{ ...person, unread: 2 }] }, [message]);
    const store = await show(backend);
    await act(async () => store.compose(person.id, { text: 'Почти' }));
    expect(document.querySelector('.card .last')!.textContent).toBe(`${t.people.draft}Почти`);
    await act(async () => void document.querySelector('.card')!.dispatchEvent(new Event('contextmenu', { cancelable: true })));
    await press(t.people.markRead);
    expect(sent('markRead')).toEqual([[person.id, message.position]]);
    expect(document.querySelector('dialog')).toBeNull();
  });

  it('says why it stopped', async () => {
    const { backend } = standIn({}, [], {
      status: async () => ({ phase: 'failed', code: 'keyStorageUnavailable' }),
    });
    await show(backend);
    expect(place.textContent).toContain(t.failures.keyStorageUnavailable.title);
    expect(document.querySelectorAll('button')).toHaveLength(0);
  });

  it('explains a waiting message until it is delivered', async () => {
    const messages = [{ ...message, mine: true, delivery: 'waiting' as const }] as Message[];
    const { backend, emit } = standIn({ people: [person] }, messages, { messages: async () => [...messages] });
    await show(backend);
    await press('Марина');
    expect(document.querySelector('.m.wait')).not.toBeNull();
    expect(place.textContent).toContain(t.chat.waitNote('Марина'));

    messages[0] = { ...messages[0]!, delivery: 'delivered' };
    await emit({ type: 'conversation', contact: person.id });
    await settle();
    expect(document.querySelector('.m.wait')).toBeNull();
    expect(place.textContent).toContain(t.chat.delivered);
    expect(place.textContent).not.toContain(t.chat.waitNote('Марина'));
  });

  it('sends what was written and keeps it if that fails', async () => {
    const send = vi.fn<Backend['send']>().mockRejectedValueOnce(new BackendError('storage')).mockResolvedValue();
    const { backend } = standIn({ people: [person] }, [message], { send });
    const store = await show(backend);
    await press('Марина');
    expect(button(t.chat.send).disabled).toBe(true);
    await write('.compose textarea', ' Иду ');
    await press(t.chat.send);
    expect(place.textContent).toContain(t.errors.storage!);
    expect(store.composition(person.id).text).toBe(' Иду ');
    await press(t.chat.send);
    expect(send).toHaveBeenLastCalledWith(person.id, { text: 'Иду', files: [], replyTo: null });
    expect(store.composition(person.id).text).toBe('');
  });

  it('answers, changes and removes messages', async () => {
    const own = { ...message, id: '02', position: 2, mine: true, text: 'Моё' };
    const { backend, sent } = standIn({ people: [person] }, [message, own]);
    await show(backend);
    await press('Марина');
    const menu = async (index: number) => {
      await act(async () => document.querySelectorAll<HTMLElement>('.more')[index]!.click());
      await settle();
    };
    await menu(0);
    // Only the author may change a message.
    expect(() => button(t.chat.edit)).toThrow();
    await press(t.chat.reply);
    await write('.compose textarea', 'Да');
    await press(t.chat.send);
    expect(sent('send')).toEqual([[person.id, { text: 'Да', files: [], replyTo: { mine: false, id: '01' } }]]);

    await menu(1);
    await press(t.chat.edit);
    await write('.compose textarea', 'Иначе');
    await press(t.chat.saveEdit);
    expect(sent('edit')).toEqual([[person.id, '02', 'Иначе']]);

    await menu(1);
    await press(t.chat.remove);
    expect(sent('remove')).toEqual([]);
    await press(t.chat.remove);
    expect(sent('remove')).toEqual([[person.id, '02']]);
  });

  it('says honestly where calls do not work', async () => {
    const { backend, sent } = standIn({ people: [person] }, [], { calls: async () => 'unavailable' });
    await show(backend);
    await press('Марина');
    await press(t.chat.call);
    expect(place.textContent).toContain(t.calls.unavailable);
    expect(sent('startCall')).toEqual([]);
    await press(t.tabs.calls);
    expect(document.querySelector('.calls-notice')!.textContent).toBe(t.calls.unavailable);
  });

  it('calls and says why it did not work', async () => {
    const { backend, sent, emit } = standIn({ people: [person] });
    await show(backend);
    await press('Марина');
    await press(t.chat.video);
    expect(sent('startCall')).toEqual([[person.id, true]]);
    const outgoing: Call = { ...call, outgoing: true, phase: 'calling' };
    await emit({ type: 'call', call: outgoing });
    expect(document.querySelector('.call-screen')!.textContent).toContain(t.calls.calling);
    await emit({ type: 'call', call: { ...outgoing, phase: 'ringing' } });
    expect(document.querySelector('.call-screen')!.textContent).toContain(t.calls.ringing);
    await emit({ type: 'call', call: { ...outgoing, phase: 'ended', end: 'unsupported' } });
    expect(document.querySelector('.call-screen')!.textContent).toContain(t.calls.ends.unsupported);
    await press(t.common.close);
    expect(document.querySelector('.call-screen')).toBeNull();
  });

  it('answers a call, shows its path and keeps it while the user reads', async () => {
    const { backend, sent, emit } = standIn({ people: [person] });
    const store = await show(backend);
    await emit({ type: 'call', call });
    // The back button must not refuse a call.
    await act(async () => expect(store.closeLast()).toBe(true));
    expect(button(t.calls.decline)).toBeTruthy();
    await press(t.calls.answerWithoutVideo);
    expect(sent('acceptCall')).toEqual([[call.id, false]]);

    const active: Call = { ...call, phase: 'active', answeredAt: Math.floor(Date.now() / 1000) - 65, direct: false };
    await emit({ type: 'call', call: active });
    await settle();
    const screen = () => document.querySelector('.call-screen')?.textContent ?? '';
    expect(screen()).toContain(t.calls.throughServer);
    expect(screen()).toContain('720p');
    expect(screen()).toContain('01:0');
    expect(screen().toLowerCase()).not.toContain('relay');
    await emit({ type: 'call', call: { ...active, direct: true, peer: { muted: true, camera: false } } });
    expect(screen()).toContain(t.calls.direct);
    expect(screen()).toContain(t.calls.peerMuted);
    await press(t.calls.mute);
    expect(sent('setCallMuted')).toEqual([[call.id, true]]);

    await press(t.calls.hide);
    expect(screen()).toBe('');
    await emit({ type: 'call', call: { ...active, interrupted: true } });
    expect(screen()).toBe('');
    await press(new RegExp(t.calls.back));
    expect(screen()).toContain(t.calls.interrupted);
    await press(t.calls.hangUp);
    expect(sent('endCall')).toEqual([[call.id]]);
    await emit({ type: 'call', call: { ...active, phase: 'ended', end: 'hungUp' } });
    expect(document.querySelector('.call-screen')).toBeNull();
  });

  it('makes the window small for a call and back', async () => {
    const { backend, sent, emit } = standIn({ people: [person] });
    await show(backend);
    const active: Call = { ...call, phase: 'active', answeredAt: Math.floor(Date.now() / 1000) };
    await emit({ type: 'call', call: active });
    await press(t.calls.smallWindow);
    expect(sent('setCallMini')).toEqual([[true]]);
    await press(t.calls.fullWindow);
    expect(sent('setCallMini')).toEqual([[true], [false]]);
    await press(t.calls.smallWindow);
    // The end of the call puts the window back.
    await emit({ type: 'call', call: { ...active, phase: 'ended', end: 'hungUp' } });
    await settle();
    expect(sent('setCallMini').at(-1)).toEqual([false]);
  });

  it('shows on both sides that a call is recorded', async () => {
    const { backend, sent, emit } = standIn({ people: [person] });
    await show(backend);
    const active: Call = { ...call, phase: 'active', answeredAt: Math.floor(Date.now() / 1000) };
    await emit({ type: 'call', call: active });
    const screen = () => document.querySelector('.call-screen')?.textContent ?? '';
    await press(t.calls.record);
    expect(sent('setCallRecording')).toEqual([[call.id, true]]);
    // Only what the other side knows of is shown as recorded.
    expect(screen()).not.toContain(t.calls.recording);
    await emit({ type: 'call', call: { ...active, recording: true, peerRecording: true } });
    expect(screen()).toContain(t.calls.recording);
    expect(screen()).toContain(t.calls.peerRecording);
    await press(t.calls.stopRecording);
    expect(sent('setCallRecording').at(-1)).toEqual([call.id, false]);
    await press(t.calls.hide);
    expect(document.querySelector('.call-bar')!.textContent).toContain(t.calls.recordingShort);
    // An older app could not show it, so nobody may record a call with it.
    await emit({ type: 'call', call: { ...active, canRecord: false } });
    await press(new RegExp(t.calls.back));
    expect(screen()).not.toContain(t.calls.recording);
    expect(() => button(t.calls.record)).toThrow();
  });

  it('leaves room for video only while there is some', async () => {
    const { backend, sent, emit } = standIn({ people: [person] });
    await show(backend);
    const active: Call = { ...call, phase: 'active', own: { muted: false, camera: false }, peer: { muted: false, camera: true } };
    await emit({ type: 'call', call: active });
    expect(document.querySelector('.call-video')!.getAttribute('aria-label')).toBe(t.calls.videoOf('Марина'));
    expect(sent('placeVideo').at(-1)).toEqual([[0, 0, 0, 0]]);
    await emit({ type: 'call', call: { ...active, peer: { muted: false, camera: false } } });
    expect(document.querySelector('.call-video')).toBeNull();
    expect(sent('placeVideo').at(-1)).toEqual([null]);
    // The own picture alone is worth showing.
    await emit({ type: 'call', call: { ...active, own: { muted: false, camera: true }, peer: { muted: false, camera: false } } });
    expect(document.querySelector('.call-video')).toBeTruthy();
    // The video would cover the messages.
    await press(t.calls.hide);
    expect(sent('placeVideo').at(-1)).toEqual([null]);
    await emit({ type: 'call', call: { ...active, canVideo: false } });
    await press(new RegExp(t.calls.back));
    expect(document.querySelector('.call-video')).toBeNull();
  });

  it('says what is wrong with a device and lets the user choose another', async () => {
    const devices = (names: string[], problem: CallDevice['problem']): CallDevice => ({
      devices: names.map((name) => ({ id: `id of ${name}`, name })),
      chosen: null,
      problem,
    });
    const { backend, sent, emit } = standIn({ people: [person] }, [], {
      callDevices: async () => ({
        camera: devices([], 'missing'),
        microphone: devices(['A', HOSTILE], 'busy'),
        speaker: devices(['C'], 'silent'),
        peerPaused: true,
      }),
    });
    await show(backend);
    await emit({ type: 'call', call: { ...call, phase: 'active', own: { muted: false, camera: true } } });
    await settle();
    const text = document.querySelector('.call-devices')!.textContent;
    expect(text).toContain(t.calls.problems.camera.missing);
    expect(text).toContain(t.calls.problems.microphone.busy);
    expect(text).toContain(t.calls.problems.speaker.silent);
    // The camera is on for the contact, and the app goes on trying.
    expect(text).toContain(t.calls.cameraAgain);
    expect(text).toContain(t.calls.peerPaused);
    // Once it is off, only the user turns it on again.
    await emit({ type: 'call', call: { ...call, phase: 'active', own: { muted: false, camera: false }, peer: { muted: false, camera: false } } });
    const later = document.querySelector('.call-devices')!.textContent;
    expect(later).toContain(t.calls.cameraByHand);
    expect(later).not.toContain(t.calls.peerPaused);
    await press(t.calls.devices);
    const microphone = document.querySelectorAll<HTMLSelectElement>('.call-devices select')[1]!;
    expect([...microphone.options].map((option) => option.textContent)).toEqual([t.calls.systemDevice, 'A', HOSTILE]);
    microphone.value = 'id of A';
    microphone.dispatchEvent(new Event('change', { bubbles: true }));
    await settle();
    expect(sent('chooseCallDevice')).toEqual([['microphone', 'id of A']]);
  });

  it('leaves the call to the screen of a phone and leads back to it', async () => {
    const { backend, sent, emit } = standIn({ people: [person] }, [], { calls: async () => 'native' });
    await show(backend);
    await press('Марина');
    await press(t.chat.video);
    expect(sent('startCall')).toEqual([[person.id, true]]);
    await emit({ type: 'call', call: { ...call, phase: 'active', answeredAt: Math.floor(Date.now() / 1000) } });
    expect(document.querySelector('.call-screen')).toBeNull();
    await press(new RegExp(t.calls.back));
    expect(sent('showCall')).toEqual([[]]);
    await emit({ type: 'call', call: { ...call, phase: 'ended', end: 'hungUpByPeer' } });
    expect(document.querySelector('.call-bar, .call-screen')).toBeNull();
  });

  it('shows calls between the messages and in a list of their own', async () => {
    const missed: Message = { ...message, id: '03', position: 3, text: '', call: { video: false, outcome: 'unanswered', duration: null } };
    const long: Message = { ...missed, id: '04', position: 4, mine: true, call: { video: true, outcome: 'answered', duration: 252 } };
    const { backend, sent } = standIn({ people: [person] }, [message, missed, long], {
      callHistory: async (before) => (before === null ? [long, missed].map((found) => ({ contact: person.id, message: found })) : []),
    });
    await show(backend);
    await press('Марина');
    const rows = [...document.querySelectorAll('.event')].map((row) => row.textContent);
    expect(rows[0]).toContain('Пропущенный звонок');
    expect(rows[1]).toContain('Исходящий видеозвонок, 4\u00a0мин 12\u00a0с');
    // Nobody can answer or delete a call.
    expect(document.querySelectorAll('.more')).toHaveLength(1);
    await press(t.tabs.calls);
    expect(document.querySelectorAll('.calls li')).toHaveLength(2);
    expect(sent('callHistory')).toEqual([[null]]);
  });

  it('decides about a request only on a press', async () => {
    const id = 'ef'.repeat(32);
    const { backend, sent } = standIn({ requests: [{ id, name: 'Олег', receivedAt: 1, approved: false }] });
    await show(backend);
    await press(/^Олег/);
    expect(place.textContent).toContain(t.request.warning);
    await press(t.request.approve);
    expect(sent('approveRequest')).toEqual([[id]]);
    expect(sent('declineRequest')).toEqual([]);
  });

  it('opens an invite from outside, but asks before it goes on', async () => {
    const link = 'connect://invite/AgX';
    const { backend, sent } = standIn({}, [], {
      takeOpenedInvite: vi.fn<Backend['takeOpenedInvite']>().mockResolvedValueOnce(link).mockResolvedValue(null),
      readInvite: async () => ({ issuer: '12'.repeat(32), kind: 'oneTime', expired: false, knownAs: null }),
    });
    await show(backend);
    await settle();
    expect(sent('readInvite')).toEqual([[link]]);
    expect(sent('followInvite')).toEqual([]);
    await press(t.add.ask);
    expect(sent('followInvite')).toEqual([[link, null]]);
  });

  it('shows an invite that is still good instead of making another', async () => {
    const invite = { link: 'connect://invite/AgX', kind: 'oneTime' as const, expiresAt: 9_999_999_999 };
    const { backend, sent } = standIn({}, [], { invites: async () => [invite] });
    await show(backend);
    await press(t.people.showContact);
    expect(document.querySelector('.qr path')).not.toBeNull();
    expect(sent('createInvite')).toEqual([]);
  });

  it('hands an invite to another app on a phone', async () => {
    const invite = { link: 'connect://invite/AgX', kind: 'oneTime' as const, expiresAt: 9_999_999_999 };
    const { backend, sent } = standIn({}, [], { invites: async () => [invite], isPhone: () => true });
    await show(backend);
    await press(t.people.showContact);
    await act(async () => document.querySelector<HTMLElement>('#way-link')!.click());
    await press(t.share.send);
    expect(sent('shareText')).toEqual([[invite.link]]);
    await press(t.common.back);
    await openSection('about');
    expect(place.textContent).toContain(t.me.runningOnPhone);
  });

  it('closes one thing after another with the back button of a phone', async () => {
    const { backend } = standIn({ people: [person] }, [message]);
    const back = vi.spyOn(history, 'back').mockImplementation(() => {});
    const store = await show(backend);
    expect(store.closeLast()).toBe(false);

    await press('Марина');
    await press(t.chat.actions);
    expect(document.querySelector('dialog')).not.toBeNull();
    await act(async () => expect(store.closeLast()).toBe(true));
    expect(document.querySelector('dialog')).toBeNull();
    expect(back).not.toHaveBeenCalled();

    expect(store.closeLast()).toBe(true);
    expect(back).toHaveBeenCalledOnce();
    await act(async () => void dispatchEvent(new PopStateEvent('popstate', { state: 0 })));
    expect(store.state.pages).toEqual([]);

    await press(t.tabs.me);
    await act(async () => expect(store.closeLast()).toBe(true));
    expect(store.state.tab).toBe('people');
    expect(store.closeLast()).toBe(false);
    back.mockRestore();
  });

  it.each([
    ['NotAllowedError', t.add.scanRefused],
    ['NotFoundError', t.add.scanFailed],
  ])('says why it cannot scan: %s', async (name, text) => {
    const getUserMedia = async () => Promise.reject(new DOMException('', name));
    Object.defineProperty(navigator, 'mediaDevices', { value: { getUserMedia }, configurable: true });
    const { backend } = standIn({});
    await show(backend);
    await press(t.people.haveInvite);
    await press(t.add.scan);
    await settle();
    expect(document.querySelector('#invite-error')!.textContent).toBe(text);
    // The camera can be tried again.
    expect(button(t.add.scan).disabled).toBe(false);
    Reflect.deleteProperty(navigator, 'mediaDevices');
  });

  it.each([null, 'token'])('offers to show a saved file only where that works: %s', async (token) => {
    const file = { hash: 'h', name: 'Смета.txt', size: 1, state: 'present' as const };
    const { backend, sent } = standIn({ people: [person] }, [{ ...message, files: [file] }], {
      saveFile: async () => ({ token }),
    });
    await show(backend);
    await press('Марина');
    await press(t.file.save('Смета.txt'));
    expect(place.textContent).toContain(t.file.saved);
    if (token === null) expect(() => button(t.file.show)).toThrow();
    else {
      await press(t.file.show);
      expect(sent('showSaved')).toEqual([[token]]);
    }
  });

  it.each(['unreachable', 'intercepted', 'wrongClock'] as const)('explains why no server can be used: %s', async (network) => {
    const { backend, emit, sent } = standIn({});
    await show(backend);
    await emit({ type: 'network', network });
    for (const [name, { title, text }] of Object.entries(t.network.problems)) {
      expect(place.textContent!.includes(title) && place.textContent!.includes(text)).toBe(name === network);
    }
    await press(t.common.retry);
    expect(sent('retryNow')).toHaveLength(1);
  });

  it('shows a phrase once and uses it only after some words were repeated', async () => {
    const words = 'legal winner thank year wave sausage worth useful letter advice cage above'.split(' ');
    let hasPhrase = false;
    const { backend, sent } = standIn({}, [], {
      backup: async () => ({ available: true, hasPhrase, folder: null, last: null }),
      newPhrase: async () => ({ words, repeated: [0, 5, 11] }),
      confirmPhrase: async (typed) => {
        if (typed.join() !== 'legal,sausage,above') throw new BackendError('wrongWords');
        hasPhrase = true;
      },
    });
    await show(backend);
    await openSection('backup');
    await press(t.backup.createPhrase);
    await press(t.backup.showPhrase);
    expect([...document.querySelectorAll('.phrase li')].map((word) => word.textContent)).toEqual(words);
    expect(() => button(t.common.copy)).toThrow();
    await press(t.backup.written);
    expect(place.textContent).not.toContain('sausage');
    for (const [place, word] of ['legal', 'sausage', 'wrong'].entries()) {
      await write(`form label:nth-of-type(${place + 1}) input`, word);
    }
    await press(t.backup.confirm);
    expect(place.textContent).toContain(t.errors.wrongWords);
    await write('form label:nth-of-type(3) input', 'above');
    await press(t.backup.confirm);
    expect(document.querySelector('dialog')).toBeNull();
    expect(button(t.backup.chooseFolder).disabled).toBe(false);
    expect(sent('forgetPhrase')).toEqual([]);
    expect(JSON.stringify(localStorage)).not.toContain('sausage');
  });

  it('forgets a phrase that was not confirmed', async () => {
    const { backend, sent } = standIn({}, [], { newPhrase: async () => ({ words: ['legal'], repeated: [0] }) });
    await show(backend);
    await openSection('backup');
    await press(t.backup.createPhrase);
    await press(t.backup.showPhrase);
    await press(t.common.close);
    expect(sent('forgetPhrase')).toHaveLength(1);
    expect(place.textContent).not.toContain('legal');
  });

  it('makes a backup and shows how far it is', async () => {
    let last: { at: number; unreadableFiles: number } | null = null;
    let finish = () => {};
    const { backend, emit } = standIn({}, [], {
      backup: async () => ({ available: true, hasPhrase: true, folder: 'Disk', last }),
      backUp: () =>
        new Promise((resolve) => {
          finish = () => resolve((last = { at: 1000, unreadableFiles: 2 }));
        }),
    });
    await show(backend);
    await openSection('backup');
    expect(place.textContent).toContain(t.backup.none);
    await press(t.backup.now);
    await emit({ type: 'backupProgress', done: 3, total: 4 });
    const bar = document.querySelector('progress')!;
    expect([bar.getAttribute('value'), bar.getAttribute('max')]).toEqual(['3', '4']);
    expect(() => button(t.backup.now)).toThrow();
    await act(async () => finish());
    await vi.waitFor(() => expect(place.textContent).toContain(t.backup.unreadable(2)));
    expect(place.textContent).toContain(t.backup.unreadable(2));
    expect(button(t.backup.now).disabled).toBe(false);
  });

  it('restores only after the date was shown and asks before it leaves out files', async () => {
    const answers = [
      { result: 'unknownWord' as const, number: 4 },
      { result: 'found' as const, createdAt: 1000, size: 2048 },
    ];
    const { backend, sent } = standIn({}, [], {
      status: async () => ({ phase: 'new' }),
      chooseRestoreFolder: async () => 'Disk',
      findBackup: async () => answers.shift()!,
      restoreBackup: async (withoutDamaged) => {
        if (!withoutDamaged) throw new BackendError('backupFilesDamaged');
        return 1;
      },
    });
    await show(backend);
    await press(t.start.restore);
    expect(button(t.restore.find).disabled).toBe(true);
    await press(t.restore.chooseFolder);
    await write('textarea', 'some words');
    await press(t.restore.find);
    expect(place.textContent).toContain(t.restore.unknownWord(4));
    await press(t.restore.find);
    expect(place.textContent).toContain(t.restore.effect);
    expect(sent('restoreBackup')).toEqual([]);
    await press(t.restore.restore);
    expect(place.textContent).toContain(t.errors.backupFilesDamaged);
    await press(t.restore.withoutDamaged);
    expect(sent('restoreBackup')).toEqual([[false], [true]]);
    expect(place.textContent).toContain(t.restore.lost(1));
  });

  const openMove = async () => {
    await press(t.tabs.me);
    await press(new RegExp(`^${t.move.open}`));
  };

  it('moves a profile only after the owner was warned', async () => {
    const { backend, sent, emit } = standIn({}, [], {
      checkMoveCode: async (text) => {
        if (!text.startsWith('connect-move:')) throw new BackendError('badMove');
      },
    });
    await show(backend);
    await openMove();
    await write('textarea', 'connect://invite/x');
    await press(t.move.next);
    expect(place.textContent).toContain(t.errors.badMove!);
    await write('textarea', 'connect-move:1.x');
    await press(t.move.next);
    expect(place.textContent).toContain(t.move.confirmWarning);
    expect(sent('startMove')).toEqual([]);
    await press(t.move.start);
    expect(sent('startMove')).toEqual([['connect-move:1.x']]);

    const state = { phase: 'copying' as const, done: 1024, total: 4096, problem: null };
    await emit({ type: 'move', state });
    const bar = document.querySelector('progress')!;
    expect([bar.getAttribute('value'), bar.getAttribute('max')]).toEqual(['1024', '4096']);
    expect(place.textContent).toContain(t.move.effects.copying);
    await emit({ type: 'move', state: { ...state, problem: 'interrupted' } });
    expect(place.textContent).toContain(t.move.problems.interrupted);
    await press(t.move.cancel);
    expect(sent('cancelMove')).toHaveLength(1);
    await emit({ type: 'move', state: { ...state, phase: 'failed', problem: 'codeRefused' } });
    expect(place.textContent).toContain(t.move.problems.codeRefused);
    expect(document.querySelector('textarea')).not.toBeNull();
  });

  it('takes a profile back only when the new device does not answer', async () => {
    const given = { phase: 'handingOver' as const, done: 1, total: 1, problem: null };
    const { backend, sent, emit } = standIn({}, [], { outgoingMove: async () => given });
    await show(backend);
    await openMove();
    expect(() => button(t.move.cancel)).toThrow();
    expect(() => button(t.move.takeBack)).toThrow();
    await emit({ type: 'move', state: { ...given, problem: 'unreachable' } });
    await press(t.move.takeBack);
    expect(place.textContent).toContain(t.move.takeBackText);
    expect(sent('takeBackProfile')).toEqual([]);
    await press(t.move.takeBackConfirm);
    expect(sent('takeBackProfile')).toHaveLength(1);
  });

  it('erases an old device only after a question', async () => {
    const { backend, sent, emit } = standIn({ people: [person] }, [], { status: async () => ({ phase: 'ready', locked: true }) });
    const store = await show(backend);
    await press(t.tabs.me);
    await press(t.move.erase);
    expect(place.textContent).toContain(t.move.eraseText);
    expect(sent('eraseProfile')).toEqual([]);
    await press(t.move.eraseConfirm);
    expect(sent('eraseProfile')).toHaveLength(1);
    await emit({ type: 'status', status: { phase: 'new' } });
    await settle();
    expect(place.textContent).toContain(t.start.title);
    expect(place.textContent).not.toContain(t.notice.locked);
    expect(store.state.overview).toBeNull();
  });

  it('shows a code on a new device, then from whom the profile comes', async () => {
    const waiting = { phase: 'waiting' as const, from: null, done: 0, total: 0, problem: null };
    const text = 'connect-move:1.secret';
    const { backend, sent, emit } = standIn({}, [], {
      status: async () => ({ phase: 'new' }),
      moveCode: async () => ({ text, expiresAt: Math.floor(Date.now() / 1000) + 600 }),
    });
    await show(backend);
    await press(t.start.move);
    expect(sent('prepareArrival')).toHaveLength(1);
    await emit({ type: 'arrival', state: waiting });
    await settle();
    expect(document.querySelector('.qr path')).not.toBeNull();
    expect(place.textContent).not.toContain(text);
    await press(t.arrival.showText);
    expect(place.textContent).toContain(text);

    const from = { id: 'ab'.repeat(32), name: HOSTILE };
    await emit({ type: 'arrival', state: { ...waiting, phase: 'copying', from, done: 5, total: 10 } });
    expect(place.textContent).toContain(HOSTILE);
    expect(document.querySelectorAll('script, img')).toHaveLength(0);
    expect(document.querySelector('progress')!.getAttribute('value')).toBe('5');
    // What has arrived is not thrown away without a question.
    await press(t.arrival.cancel);
    expect(sent('cancelArrival')).toEqual([]);
    await press(t.arrival.cancelConfirm);
    expect(sent('cancelArrival')).toHaveLength(1);
    await emit({ type: 'arrival', state: null });
    expect(place.textContent).toContain(t.start.title);
  });

  it('shows a notice on a computer and opens its conversation', async () => {
    const takeOpenedTalk = vi.fn<Backend['takeOpenedTalk']>().mockResolvedValueOnce(null).mockResolvedValue(person.id);
    const { backend, sent, emit } = standIn({ people: [person] }, [message], { takeOpenedTalk });
    const store = await show(backend);
    const nothing = { request: false, group: false, title: null, author: null, text: null, file: null, missedCall: false, quiet: false, unread: 2 };
    await emit({ type: 'notice', notice: { ...nothing, talk: person.id, title: 'Марина', text: 'Привет' } });
    await emit({ type: 'notice', notice: { ...nothing, talk: person.id } });
    expect(sent('showNotice')).toEqual([['Марина', 'Привет'], ['Новое сообщение', '2 новых сообщения']]);
    await emit({ type: 'talkOpened' });
    await settle();
    expect(store.state.pages).toEqual([{ kind: 'chat', contact: person.id }]);
  });

  it('lets the user choose about notices and says what the phone refuses', async () => {
    const { backend, sent } = standIn({}, [], { noticeAccess: async () => ({ allowed: false, awake: false }), isPhone: () => true });
    await show(backend);
    await openSection('notices');
    expect(place.textContent).toContain(t.notices.refused);
    await press(t.notices.allow);
    await press(t.notices.keepAwake);
    expect(sent('askNoticeAccess')).toEqual([['allowed'], ['awake']]);
    await press(t.notices.kinds.off);
    expect(sent('setNotices')).toEqual([['off']]);
    expect(place.textContent).not.toContain(t.notices.refused);
  });

  it('reads nothing while the phone shows something else', async () => {
    const texts = [{ ...message }];
    document.hasFocus = () => true;
    const { backend, sent, emit } = standIn({ people: [{ ...person, unread: 1 }] }, [], { messages: async () => [...texts] });
    await show(backend);
    await emit({ type: 'visible', on: false });
    await press('Марина');
    expect(sent('markRead')).toEqual([]);
    await emit({ type: 'visible', on: true });
    await settle();
    expect(sent('markRead')).toEqual([[person.id, message.position]]);
  });

  it('begins with one look and remembers another', async () => {
    const { backend, sent } = standIn({});
    await show(backend);
    expect(document.documentElement.dataset.look).toBe('poster');
    await openSection('look');
    await press(t.me.looks.marshmallow);
    expect(document.documentElement.dataset.look).toBe('marshmallow');
    expect(button(t.me.looks.marshmallow).getAttribute('aria-pressed')).toBe('true');
    expect(sent('setTheme').at(-1)).toEqual(['system', 'marshmallow', false]);
    expect(new Store(backend).state.look).toBe('marshmallow');
  });

  it('says when the heading of a conversation is on the screen', async () => {
    const { backend, sent } = standIn({ people: [person] }, [message]);
    const store = await show(backend);
    await press('Марина');
    expect(sent('setTheme').at(-1)).toEqual(['system', 'poster', true]);
    await act(async () => store.show('people'));
    expect(sent('setTheme').at(-1)).toEqual(['system', 'poster', false]);
  });

  it('remembers the theme', async () => {
    const { backend, sent } = standIn({});
    const store = await show(backend);
    await openSection('look');
    await press(t.me.themes.dark);
    expect(document.documentElement.dataset.theme).toBe('dark');
    expect(sent('setTheme').at(-1)).toEqual(['dark', 'poster', false]);
    expect(new Store(backend).state.theme).toBe('dark');
    await act(async () => store.setTheme('system'));
    expect(document.documentElement.dataset.theme).toBeUndefined();
  });
});
