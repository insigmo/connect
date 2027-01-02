// What all screens share: the state that the Rust side reported last, and where
// the user is. The Rust side decides everything; this only keeps copies.

import { useEffect, useState } from 'preact/hooks';
import { applyAccent, isColour } from './accent';
import { BackendError } from './backend/types';
import type {
  AppEvent,
  Arrival,
  Backend,
  Call,
  Calls,
  Look,
  MessageRef,
  Network,
  Notice,
  OutgoingMove,
  Overview,
  Person,
  PickedFile,
  Quote,
  Settings,
  Shelf,
  Status,
  Theme,
  Voice,
} from './backend/types';
import { errorText, t } from './i18n';
import { unstyled } from './links';
import { plain } from './format';
import { NEWS } from './news';
import { saveShortcuts, savedShortcuts, type Shortcuts } from './shortcuts';
import { emptyShelf, keyOfPage, toggle, withEmoji, without, withFolder } from './shelf';
import { groupKey } from './talk';
import { Player, type Playing, voiceName } from './voice';

export type Tab = 'people' | 'calls' | 'me';

export type Page =
  | { kind: 'chat'; contact: string; at?: number }
  | { kind: 'person'; contact: string }
  | { kind: 'search'; contact: string | null }
  | { kind: 'group'; group: string; at?: number }
  | { kind: 'groupInfo'; group: string }
  | { kind: 'newGroup' }
  | { kind: 'share' }
  | { kind: 'give' }
  | { kind: 'board'; group: string }
  | { kind: 'add'; link: string }
  | { kind: 'newChat' }
  | { kind: 'settings'; section: Section }
  | { kind: 'move' }
  | { kind: 'outbox' }
  | { kind: 'media'; talk: string };

export type Section = 'profile' | 'notices' | 'privacy' | 'look' | 'files' | 'keys' | 'blocked' | 'backup' | 'network' | 'about';

/** What the user has begun to write to somebody. */
export interface Composition {
  text: string;
  files: PickedFile[];
  replyTo: Quote | null;
  /** Set while a sent message is being changed. */
  editing: MessageRef | null;
}

/** A voice message while somebody speaks. */
export interface Recording {
  /** The conversation for which it is. */
  talk: string;
  /** Before that the microphone is still being opened. */
  isOpen: boolean;
  /** A finger holds the button, and lifting it sends the message. */
  isHeld: boolean;
  millis: number;
  /** How loud it was, the latest last, from 0 to 100. */
  levels: number[];
}

export interface Toast {
  text: string;
  action?: { label: string; run: () => void };
}

export interface State {
  status: Status;
  overview: Overview | null;
  settings: Settings | null;
  network: Network;
  /** What the browser says. It is reliable only when it says `false`. */
  hasNetwork: boolean;
  /** A phone shows the app. The page itself takes the background for the foreground. */
  isVisible: boolean;
  tab: Tab;
  /** What the user looks for among the conversations. */
  query: string;
  /** Pages opened one from another. The last one is visible. */
  pages: Page[];
  /** By the key of the conversation, as everything below that belongs to one. */
  compositions: Record<string, Composition>;
  /** What `compositions` does not say about the conversations. Its drafts are those of the last start. */
  shelf: Shelf;
  /** Contacts who are writing at this moment. */
  typing: string[];
  /** The user drags files over the window. */
  isDragging: boolean;
  /** The search in the open conversation. */
  isFinding: boolean;
  /** Bytes received so far, by conversation and file. */
  progress: Record<string, number>;
  /** Warnings that stay until the user dismisses them. */
  notices: { key: string; text: string }[];
  toast: Toast | null;
  theme: Theme;
  look: Look;
  /** A colour of one's own in place of that of the look. */
  accent: string | null;
  denseList: boolean;
  shortcuts: Shortcuts;
  /** The app is newer than what the user has been told about. */
  hasNews: boolean;
  keepCopies: boolean;
  /** What was copied while the app runs, the latest first. Never written down. */
  copied: string[];
  /** Closing the window leaves the app running, with its icon beside the clock. */
  closeToTray: boolean;
  calls: Calls;
  /** It stays for a moment after its end, so that the user learns the reason. */
  call: Call | null;
  /** The user looks at something else during the call. */
  isCallHidden: boolean;
  /** Whether voice messages can be made on this device. */
  canRecord: boolean;
  recording: Recording | null;
  /** The voice message that is being heard. */
  playing: Playing | null;
  isBackingUp: boolean;
  /** Bytes of the backup that is being written or restored. */
  backupProgress: { done: number; total: number } | null;
  /** The profile on its way to another device. */
  move: OutgoingMove | null;
  /** A profile on its way to this device. */
  arrival: Arrival | null;
}

/** How long the end of a call is shown, in milliseconds. */
const END_SHOWN = 4000;
/** Between two notes to a contact that the user is writing, and how long such a note counts. */
const TYPING_PAUSE = 3000;
const TYPING_SHOWN = 6000;
/** After a change, before the arrangement is stored. */
const SHELF_PAUSE = 800;
/** More of the last levels of a recording than anybody sees. */
const LEVELS = 100;

const THEME_KEY = 'theme';
const LOOK_KEY = 'look';
const ACCENT_KEY = 'accent';
const DENSE_KEY = 'denseList';
const TRAY_KEY = 'closeToTray';
const NEWS_KEY = 'seenNews';
const COPIES_KEY = 'keepCopies';
const MAX_COPIED = 20;

function savedAccent(): string | null {
  const saved = localStorage.getItem(ACCENT_KEY);
  return isColour(saved) ? saved : null;
}

function savedTheme(): Theme {
  const saved = localStorage.getItem(THEME_KEY);
  return saved === 'light' || saved === 'dark' ? saved : 'system';
}

const savedLook = (): Look => (localStorage.getItem(LOOK_KEY) === 'marshmallow' ? 'marshmallow' : 'poster');

export const emptyComposition: Composition = { text: '', files: [], replyTo: null, editing: null };

export const progressKey = (talk: string, hash: string) => `${talk}:${hash}`;

export class Store {
  state: State = {
    status: { phase: 'starting' },
    overview: null,
    settings: null,
    network: 'connecting',
    hasNetwork: navigator.onLine,
    isVisible: true,
    tab: 'people',
    query: '',
    pages: [],
    compositions: {},
    shelf: emptyShelf,
    typing: [],
    isDragging: false,
    isFinding: false,
    progress: {},
    notices: [],
    toast: null,
    theme: savedTheme(),
    look: savedLook(),
    accent: savedAccent(),
    denseList: localStorage.getItem(DENSE_KEY) === '1',
    closeToTray: localStorage.getItem(TRAY_KEY) === '1',
    shortcuts: savedShortcuts(),
    hasNews: false,
    keepCopies: localStorage.getItem(COPIES_KEY) === '1',
    copied: [],
    calls: 'unavailable',
    call: null,
    isCallHidden: false,
    canRecord: false,
    recording: null,
    playing: null,
    isBackingUp: false,
    backupProgress: null,
    move: null,
    arrival: null,
  };

  readonly #subscribers = new Set<() => void>();
  /** Those who show a conversation and want to know when it changes. */
  readonly #conversations = new Set<(talk: string) => void>();
  #toastTimer: ReturnType<typeof setTimeout> | undefined;
  /** What the escape key and the back button close before anything else, the last one first. */
  readonly #closers: (() => void)[] = [];
  readonly #typingTimers = new Map<string, ReturnType<typeof setTimeout>>();
  #toldTyping = { talk: '', at: 0 };
  #shelfTimer: ReturnType<typeof setTimeout> | undefined;
  #isShelfRead = false;
  #overviewWanted = false;
  /** The reading of the list that is under way. */
  #overviewRunning: Promise<void> | null = null;
  /** What was read of voice messages. The content behind a hash never changes. */
  readonly #voices = new Map<string, Promise<Voice | null>>();

  readonly backend: Backend;
  readonly player: Player;

  /** The conversation to which this window is given up, nothing in the main one. */
  readonly solo: string | null;

  constructor(backend: Backend, solo: string | null = null) {
    this.backend = backend;
    this.solo = solo;
    this.player = new Player(
      backend,
      (playing) => this.set({ playing }),
      (error) => this.toast(errorText(error)),
    );
  }

  /**
   * The `tabIndex` of an area that arrow keys scroll. A phone needs none, and on
   * an iPhone VoiceOver would take such an area for one thing without content.
   */
  get scrollStop(): 0 | undefined {
    return this.backend.isPhone() ? undefined : 0;
  }

  subscribe(subscriber: () => void) {
    this.#subscribers.add(subscriber);
    return () => void this.#subscribers.delete(subscriber);
  }

  onConversation(handler: (talk: string) => void) {
    this.#conversations.add(handler);
    return () => void this.#conversations.delete(handler);
  }

  set(change: Partial<State>) {
    this.state = { ...this.state, ...change };
    for (const subscriber of [...this.#subscribers]) subscriber();
  }

  async start() {
    this.applyTheme();
    addEventListener('online', () => {
      this.set({ hasNetwork: true });
      void this.backend.retryNow().catch(() => {});
    });
    addEventListener('offline', () => this.set({ hasNetwork: false }));
    addEventListener('popstate', (event) => this.#returnTo(event.state));
    // The app may be closed right after the last letter.
    for (const type of ['blur', 'pagehide']) addEventListener(type, () => this.saveShelf());
    document.addEventListener('visibilitychange', () => this.saveShelf());
    history.replaceState(0, '');
    // Also what is copied by selecting it, not only with the buttons of the app.
    document.addEventListener('copy', () => this.remember(String(getSelection() ?? '')));
    await this.backend.listen((event) => this.handle(event));
    await this.setStatus(await this.backend.status());
  }

  async setStatus(status: Status) {
    if (status.phase === 'ready') {
      const [settings, network, calls, call, move, canRecord] = await Promise.all([
        this.backend.settings(),
        this.backend.network(),
        this.backend.calls(),
        this.backend.call(),
        this.backend.outgoingMove(),
        this.backend.canRecord(),
      ]);
      await this.#readShelf();
      await this.refresh();
      const hasNews = Number(localStorage.getItem(NEWS_KEY)) < NEWS;
      this.set({ settings, network, calls, move, canRecord, hasNews, arrival: null });
      if (this.solo !== null) this.#showOnly(this.solo);
      else if (call) this.#showCall(call);
      if (status.locked) this.notify('locked', t.notice.locked);
    } else if (status.phase === 'password') {
      this.#forget();
    } else if (status.phase === 'new') {
      // Also after the profile was erased.
      this.#forget();
      // Whoever begins now has nothing to be told about.
      this.sawNews();
      this.set({ arrival: await this.backend.arrival() });
    }
    this.set({ status });
    if (status.phase === 'ready') {
      await this.openInvite();
      await this.openTalk();
    }
  }

  #forget() {
    this.set({ copied: [] });
    this.closePages();
    clearTimeout(this.#shelfTimer);
    this.#shelfTimer = undefined;
    this.#isShelfRead = false;
    this.player.pause();
    this.#voices.clear();
    this.set({
      overview: null,
      settings: null,
      move: null,
      notices: [],
      toast: null,
      recording: null,
      tab: 'people',
      query: '',
      typing: [],
      compositions: {},
      shelf: emptyShelf,
    });
  }

  /** Hides everything behind the password. */
  async lock() {
    // A call would go on unseen, with no button to end it.
    const call = this.solo === null ? this.state.call : await this.backend.call();
    if (call && call.phase !== 'ended') return this.toast(t.password.inCall);
    // What was arranged last is stored while the app still takes it.
    this.saveShelf();
    await this.attempt(this.backend.lock());
  }

  handle(event: AppEvent) {
    // The main window rings and tells. One of a conversation only shows it.
    if (this.solo !== null && (event.type === 'call' || event.type === 'notice' || event.type === 'talkOpened')) return;
    switch (event.type) {
      case 'status':
        void this.setStatus(event.status);
        break;
      case 'people':
      case 'requests':
      case 'followed':
      case 'groups':
        void this.refresh();
        break;
      case 'conversation':
        this.#conversationChanged(event.contact);
        break;
      case 'group':
        this.#conversationChanged(groupKey(event.group));
        break;
      case 'groupProgress':
        this.#received(groupKey(event.group), event.hash, event.received);
        break;
      case 'presence':
        // The time comes with it, but this device notices the change itself.
        this.#changePerson(event.contact, { online: event.online, seenAt: Math.floor(Date.now() / 1000) });
        if (!event.online) this.#stopTyping(event.contact);
        break;
      case 'typing':
        clearTimeout(this.#typingTimers.get(event.contact));
        this.#typingTimers.set(event.contact, setTimeout(() => this.#stopTyping(event.contact), TYPING_SHOWN));
        if (!this.state.typing.includes(event.contact)) this.set({ typing: [...this.state.typing, event.contact] });
        break;
      case 'filesOver':
        if (event.window === this.solo) this.set({ isDragging: event.on });
        break;
      case 'progress':
        this.#received(event.contact, event.hash, event.received);
        break;
      case 'deviceConflict':
        this.notify(`conflict:${event.contact}`, t.notice.deviceConflict(this.nameOf(event.contact)));
        break;
      case 'unproven':
        this.notify(`unproven:${event.contact}`, t.notice.unproven(this.nameOf(event.contact)));
        break;
      case 'unreadable':
        this.notify(`unreadable:${event.contact}`, t.notice.unreadable(this.nameOf(event.contact)));
        break;
      case 'storageFailed':
        this.notify('storage', t.notice.storageFailed);
        break;
      case 'network':
        this.set({ network: event.network });
        break;
      case 'inviteOpened':
        void this.openInvite();
        break;
      case 'call':
        this.#showCall(event.call);
        break;
      case 'recording': {
        const { recording } = this.state;
        if (!recording) break;
        const levels = [...recording.levels, event.level].slice(-LEVELS);
        this.set({ recording: { ...recording, isOpen: true, millis: event.millis, levels } });
        break;
      }
      case 'recordingEnded':
        void this.keepRecording();
        break;
      case 'backupProgress':
        this.set({ backupProgress: { done: event.done, total: event.total } });
        break;
      case 'move':
        this.set({ move: event.state });
        break;
      case 'arrival':
        this.set({ arrival: event.state });
        break;
      case 'visible':
        this.set({ isVisible: event.on });
        break;
      case 'notice':
        this.#showNotice(event.notice);
        break;
      case 'talkOpened':
        void this.openTalk();
        break;
      case 'filesDropped': {
        if (event.window !== this.solo) break;
        const talk = keyOfPage(this.state.pages.at(-1));
        if (talk) this.addFiles(talk, event.files);
        else void this.backend.forgetFiles(event.files.map((file) => file.token));
        break;
      }
    }
  }

  #conversationChanged(talk: string) {
    for (const handler of [...this.#conversations]) handler(talk);
    void this.refresh();
  }

  #received(talk: string, hash: string, received: number) {
    this.set({ progress: { ...this.state.progress, [progressKey(talk, hash)]: received } });
  }

  #showCall(call: Call) {
    if (call.phase !== 'ended') this.player.pause();
    const isNew = call.id !== this.state.call?.id;
    if (call.phase === 'ended') {
      // Whoever ended it knows why.
      const isKnown = call.end === 'hungUp' || call.end === 'declined' || call.end === 'cancelled';
      if (isKnown || isNew) return this.set({ call: isNew ? this.state.call : null });
      setTimeout(() => {
        const { call: shown } = this.state;
        if (shown?.id === call.id && shown.phase === 'ended') this.set({ call: null });
      }, END_SHOWN);
    }
    this.set({ call, isCallHidden: isNew || call.phase === 'ended' ? false : this.state.isCallHidden });
  }

  async startCall(contact: string, video: boolean) {
    if (this.state.calls === 'unavailable') this.toast(t.calls.unavailable);
    else await this.attempt(this.backend.startCall(contact, video));
  }

  /** Begins a voice message. `isHeld`: for as long as a finger stays on the button. */
  async startRecording(talk: string, isHeld: boolean) {
    if (this.state.recording) return;
    this.player.pause();
    this.set({ recording: { talk, isOpen: false, isHeld, millis: 0, levels: [] } });
    try {
      await this.backend.startRecording();
    } catch (error) {
      // Whoever has cancelled it meanwhile needs no explanation.
      if (!this.state.recording) return;
      this.set({ recording: null });
      this.toast(errorText(error));
    }
  }

  /** The finger has left the button, and the recording goes on. */
  letGo() {
    const { recording } = this.state;
    if (recording) this.set({ recording: { ...recording, isHeld: false } });
  }

  cancelRecording() {
    this.set({ recording: null });
    void this.backend.cancelRecording().catch(() => {});
  }

  /** Ends the recording. Returns the file, which waits to be sent, or nothing if that failed. */
  async finishRecording(): Promise<PickedFile | null> {
    this.set({ recording: null });
    let file: PickedFile | null = null;
    await this.attempt(this.backend.finishRecording(voiceName(new Date())).then((finished) => (file = finished)));
    return file;
  }

  /** Something has interrupted the user. What they have said waits with the other files. */
  async keepRecording() {
    const { recording } = this.state;
    if (!recording) return;
    if (!recording.isOpen) return this.cancelRecording();
    const file = await this.finishRecording();
    if (file) this.addFiles(recording.talk, [file]);
  }

  /** What is known about a voice message, read once. */
  voice(id: string): Promise<Voice | null> {
    let voice = this.#voices.get(id);
    if (!voice) {
      voice = this.backend.voice(id).catch(() => {
        // It is asked again the next time.
        this.#voices.delete(id);
        return null;
      });
      this.#voices.set(id, voice);
    }
    return voice;
  }

  /** It goes on while the user looks at something else. */
  async backUp() {
    if (this.state.isBackingUp) return;
    this.set({ isBackingUp: true, backupProgress: null });
    if (await this.attempt(this.backend.backUp())) this.toast(t.backup.done);
    this.set({ isBackingUp: false });
  }

  /** Goes back to the messages during a call. Before an answer it stays. */
  hideCall() {
    const { call } = this.state;
    if (call?.phase === 'active') this.set({ isCallHidden: true });
    else if (call?.phase === 'ended') this.set({ call: null });
  }

  /** Reads the list of people. Many changes at once lead to one or two reads. */
  /** Done when the list is as new as this call, also if it was being read already. */
  refresh(): Promise<void> {
    this.#overviewWanted = true;
    this.#overviewRunning ??= this.#readOverview();
    return this.#overviewRunning;
  }

  async #readOverview() {
    try {
      while (this.#overviewWanted) {
        this.#overviewWanted = false;
        const overview = await this.backend.overview();
        // Whoever has written is not writing any more.
        for (const { id, last } of overview.people) {
          if (last && !last.mine && last.at !== this.person(id)?.last?.at) this.#stopTyping(id);
        }
        this.set({ overview });
      }
    } catch (error) {
      // Behind the password there is nothing to bring up to date.
      const isLocked = error instanceof BackendError && error.code === 'passwordNeeded';
      if (!isLocked) this.toast(errorText(error));
    } finally {
      this.#overviewRunning = null;
    }
  }

  #stopTyping(contact: string) {
    clearTimeout(this.#typingTimers.get(contact));
    this.#typingTimers.delete(contact);
    const { typing } = this.state;
    if (typing.includes(contact)) this.set({ typing: typing.filter((other) => other !== contact) });
  }

  /** Takes over the drafts of the last start, once. */
  async #readShelf() {
    if (this.#isShelfRead) return;
    // Without it the app works as well.
    const shelf = await this.backend.shelf().catch(() => emptyShelf);
    this.#isShelfRead = true;
    const drafts = Object.entries(shelf.drafts).map(([talk, text]) => [talk, { ...emptyComposition, text }]);
    this.set({ shelf, compositions: { ...Object.fromEntries(drafts), ...this.state.compositions } });
  }

  #shelfChanged() {
    clearTimeout(this.#shelfTimer);
    this.#shelfTimer = setTimeout(() => this.saveShelf(), SHELF_PAUSE);
  }

  /** Stores the arrangement now, if it has changed. */
  saveShelf() {
    if (this.#shelfTimer === undefined) return;
    clearTimeout(this.#shelfTimer);
    this.#shelfTimer = undefined;
    // Only the main window writes it, or the windows would undo each other.
    if (this.solo !== null) return;
    const written = Object.entries(this.state.compositions).filter(([, { text, editing }]) => text.trim() && !editing);
    const drafts = Object.fromEntries(written.map(([talk, { text }]) => [talk, text]));
    // A profile that has moved away keeps what it had.
    void this.backend.saveShelf({ ...this.state.shelf, drafts }).catch(() => {});
  }

  togglePinned(talk: string) {
    this.set({ shelf: { ...this.state.shelf, pinned: toggle(this.state.shelf.pinned, talk) } });
    this.#shelfChanged();
  }

  toggleMuted(talk: string) {
    this.set({ shelf: { ...this.state.shelf, muted: toggle(this.state.shelf.muted, talk) } });
    this.#shelfChanged();
  }

  /** Marks that the safety number of a contact was compared, or takes the mark back. */
  toggleInFolder(name: string, talk: string) {
    this.set({ shelf: { ...this.state.shelf, folders: withFolder(this.state.shelf.folders, name, talk) } });
    this.#shelfChanged();
  }

  removeFolder(name: string) {
    const folders = this.state.shelf.folders.filter((folder) => folder.name !== name);
    this.set({ shelf: { ...this.state.shelf, folders } });
    this.#shelfChanged();
  }

  toggleVerified(contact: string) {
    this.set({ shelf: { ...this.state.shelf, verified: toggle(this.state.shelf.verified, contact) } });
    this.#shelfChanged();
  }

  usedEmoji(emoji: string) {
    this.set({ shelf: { ...this.state.shelf, emoji: withEmoji(this.state.shelf.emoji, emoji) } });
    this.#shelfChanged();
  }

  /** After the conversation was deleted. */
  forgetTalk(talk: string) {
    const { [talk]: _, ...compositions } = this.state.compositions;
    this.set({ shelf: without(this.state.shelf, talk), compositions });
    this.#shelfChanged();
  }

  /** The user has changed the text. The contact learns that something is coming. */
  typed(talk: string, text: string) {
    this.compose(talk, { text });
    const isToPerson = !talk.startsWith(groupKey(''));
    if (!isToPerson || !text.trim() || this.composition(talk).editing || !this.person(talk)?.online) return;
    const now = Date.now();
    if (this.#toldTyping.talk === talk && now - this.#toldTyping.at < TYPING_PAUSE) return;
    this.#toldTyping = { talk, at: now };
    void this.backend.tellTyping(talk).catch(() => {});
  }

  /** Something is open that the escape key and the back button close first. */
  onClose(closer: () => void) {
    this.#closers.push(closer);
    return () => void this.#closers.splice(this.#closers.lastIndexOf(closer), 1);
  }

  #changePerson(id: string, change: Partial<Person>) {
    const { overview } = this.state;
    if (!overview) return;
    const people = overview.people.map((person) => (person.id === id ? { ...person, ...change } : person));
    this.set({ overview: { ...overview, people } });
  }

  person(id: string): Person | undefined {
    return this.state.overview?.people.find((person) => person.id === id);
  }

  /** New messages of a conversation. */
  unreadIn(talk: string): number {
    const group = this.state.overview?.groups.find((entry) => groupKey(entry.id) === talk);
    return (group ?? this.person(talk))?.unread ?? 0;
  }

  nameOf(id: string): string {
    return plain(this.person(id)?.name ?? t.people.someone);
  }

  // Where the user is. Pages are kept in the browser's history as well, so that
  // the back button of a phone and of a mouse works.

  show(tab: Tab) {
    this.set({ tab });
    this.closePages();
  }

  /** Opens a page on top of the current one. */
  push(page: Page) {
    this.set({ pages: [...this.state.pages, page] });
    history.pushState(this.state.pages.length, '');
  }

  /** Opens a page from the list, in place of whatever was open. */
  open(page: Page) {
    const isOpen = this.state.pages.length > 0;
    this.set({ pages: [page] });
    if (isOpen) history.replaceState(1, '');
    else history.pushState(1, '');
  }

  /** The page that cannot be closed: the conversation of a window of its own. */
  get #floor() {
    return this.solo === null ? 0 : 1;
  }

  back() {
    if (this.state.pages.length > this.#floor) history.back();
  }

  /**
   * Closes whatever was opened last, for the back button of a phone. Returns
   * `false` if nothing is left to close.
   */
  closeLast(): boolean {
    const dialog = [...document.querySelectorAll('dialog[open]')].at(-1);
    const closer = this.#closers.at(-1);
    if (dialog) dialog.dispatchEvent(new Event('cancel', { cancelable: true }));
    else if (closer) closer();
    else if (this.state.pages.length > this.#floor) this.back();
    else if (this.state.query) this.set({ query: '' });
    else if (this.state.status.phase === 'ready' && this.state.tab !== 'people') this.show('people');
    else return false;
    return true;
  }

  #showOnly(talk: string) {
    if (this.state.pages.length > 0) return;
    const group = talk.startsWith('group:') ? talk.slice('group:'.length) : null;
    this.set({ pages: [group === null ? { kind: 'chat', contact: talk } : { kind: 'group', group }] });
    history.replaceState(1, '');
  }

  /** Moves a conversation into a window of its own. */
  async popOut(talk: string, title: string) {
    // The new window reads what was begun to write from there.
    this.saveShelf();
    if (!(await this.attempt(this.backend.openChatWindow(talk, title)))) return;
    const { [talk]: moved, ...compositions } = this.state.compositions;
    // Only plain text went over: files and an answer stay here.
    const isText = moved && moved.files.length === 0 && !moved.replyTo && !moved.editing;
    if (isText) this.set({ compositions });
    this.closePages();
  }

  closePages() {
    if (this.state.pages.length > 0) {
      this.set({ pages: [] });
      history.replaceState(0, '');
    }
  }

  #returnTo(depth: unknown) {
    const { pages } = this.state;
    if (typeof depth === 'number' && depth < pages.length) this.set({ pages: pages.slice(0, depth) });
  }

  async openInvite() {
    if (this.state.status.phase !== 'ready') return;
    const link = await this.backend.takeOpenedInvite().catch(() => null);
    if (link) this.open({ kind: 'add', link });
  }

  /** Opens the conversation whose notice the user has pressed. */
  async openTalk() {
    if (this.state.status.phase !== 'ready') return;
    const talk = await this.backend.takeOpenedTalk().catch(() => null);
    if (!talk) return;
    this.set({ tab: 'people', query: '' });
    const group = this.state.overview?.groups.find((entry) => groupKey(entry.id) === talk);
    if (group) this.open({ kind: 'group', group: group.id });
    else if (this.person(talk)) this.open({ kind: 'chat', contact: talk });
  }

  #showNotice(notice: Notice) {
    const { title, text } = t.notices.show(notice);
    void this.backend.showNotice(plain(title), plain(unstyled(text))).catch(() => {});
  }

  composition(talk: string): Composition {
    return this.state.compositions[talk] ?? emptyComposition;
  }

  compose(talk: string, change: Partial<Composition>) {
    const composition = { ...this.composition(talk), ...change };
    this.set({ compositions: { ...this.state.compositions, [talk]: composition } });
    this.#shelfChanged();
  }

  addFiles(talk: string, files: PickedFile[]) {
    this.compose(talk, { files: [...this.composition(talk).files, ...files], editing: null });
  }

  /** Attaches what was pasted. Pictures from the clipboard all have the same name. */
  async paste(talk: string, files: File[]) {
    for (const file of files) {
      const isUnnamed = /^image\.\w+$/.test(file.name);
      const name = isUnnamed ? `${t.file.pasted} ${new Date().toLocaleTimeString(t.locale).replaceAll(':', '-')}.${file.name.split('.').at(-1)}` : file.name;
      const pasted = file.arrayBuffer().then((content) => this.backend.pasteFile(name, new Uint8Array(content)));
      if (!(await this.attempt(pasted.then((picked) => this.addFiles(talk, [picked]))))) return;
    }
  }

  toast(text: string, action?: Toast['action']) {
    clearTimeout(this.#toastTimer);
    this.set({ toast: action ? { text, action } : { text } });
    this.#toastTimer = setTimeout(() => this.set({ toast: null }), action ? 10_000 : 5_000);
  }

  hideToast() {
    clearTimeout(this.#toastTimer);
    this.set({ toast: null });
  }

  notify(key: string, text: string) {
    const others = this.state.notices.filter((notice) => notice.key !== key);
    this.set({ notices: [...others, { key, text }] });
  }

  dismiss(key: string) {
    this.set({ notices: this.state.notices.filter((notice) => notice.key !== key) });
  }

  /** Runs a command and tells the user if it fails. Returns whether it worked. */
  async attempt(command: Promise<unknown>): Promise<boolean> {
    try {
      await command;
      return true;
    } catch (error) {
      this.toast(errorText(error));
      return false;
    }
  }

  async copy(text: string) {
    try {
      await navigator.clipboard.writeText(text);
      this.remember(text);
      this.toast(t.common.copied);
    } catch {
      this.toast(t.common.copyFailed);
    }
  }

  setTheme(theme: Theme) {
    if (theme === 'system') localStorage.removeItem(THEME_KEY);
    else localStorage.setItem(THEME_KEY, theme);
    this.set({ theme });
    this.applyTheme();
  }

  setLook(look: Look) {
    localStorage.setItem(LOOK_KEY, look);
    this.set({ look });
    this.applyTheme();
  }

  setAccent(accent: string | null) {
    if (accent === null) localStorage.removeItem(ACCENT_KEY);
    else localStorage.setItem(ACCENT_KEY, accent);
    this.set({ accent });
    this.applyTheme();
  }

  setDenseList(denseList: boolean) {
    if (denseList) localStorage.setItem(DENSE_KEY, '1');
    else localStorage.removeItem(DENSE_KEY);
    this.set({ denseList });
    this.applyTheme();
  }

  setShortcuts(shortcuts: Shortcuts) {
    saveShortcuts(shortcuts);
    this.set({ shortcuts });
  }

  sawNews() {
    localStorage.setItem(NEWS_KEY, String(NEWS));
    if (this.state.hasNews) this.set({ hasNews: false });
  }

  setKeepCopies(keepCopies: boolean) {
    if (keepCopies) localStorage.setItem(COPIES_KEY, '1');
    else localStorage.removeItem(COPIES_KEY);
    this.set({ keepCopies, copied: [] });
  }

  /** Keeps what was copied, if the user wants that. */
  remember(text: string) {
    const { keepCopies, copied } = this.state;
    if (!keepCopies || !text.trim()) return;
    this.set({ copied: [text, ...copied.filter((one) => one !== text)].slice(0, MAX_COPIED) });
  }

  setCloseToTray(closeToTray: boolean) {
    if (closeToTray) localStorage.setItem(TRAY_KEY, '1');
    else localStorage.removeItem(TRAY_KEY);
    this.set({ closeToTray });
  }

  applyTheme() {
    const { theme, look, accent, denseList, pages } = this.state;
    applyAccent(document.documentElement, accent);
    document.documentElement.toggleAttribute('data-dense', denseList);
    const kind = pages.at(-1)?.kind;
    document.documentElement.dataset.look = look;
    if (theme === 'system') delete document.documentElement.dataset.theme;
    else document.documentElement.dataset.theme = theme;
    void this.backend.setTheme(theme, look, kind === 'chat' || kind === 'group').catch(() => {});
  }
}

let current: Store | undefined;

export function setStore(store: Store) {
  current = store;
}

export function useStore(): Store {
  if (!current) throw new Error('the store is not set');
  return current;
}

/** A part of the state. The component is drawn again when it changes. */
export function useValue<T>(select: (state: State) => T): T {
  const store = useStore();
  const [, redraw] = useState(0);
  const value = select(store.state);
  useEffect(() => {
    let last = select(store.state);
    // It may have changed between drawing and now.
    if (last !== value) redraw((count) => count + 1);
    return store.subscribe(() => {
      const next = select(store.state);
      if (next === last) return;
      last = next;
      redraw((count) => count + 1);
    });
  }, [store]);
  return value;
}
