// What all screens share: the state that the Rust side reported last, and where
// the user is. The Rust side decides everything; this only keeps copies.

import { useEffect, useState } from 'preact/hooks';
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
  Status,
  Theme,
} from './backend/types';
import { errorText, t } from './i18n';
import { plain } from './format';
import { groupKey } from './talk';

export type Tab = 'people' | 'calls' | 'me';

export type Page =
  | { kind: 'chat'; contact: string; at?: number }
  | { kind: 'person'; contact: string }
  | { kind: 'search'; contact: string | null }
  | { kind: 'group'; group: string; at?: number }
  | { kind: 'groupInfo'; group: string }
  | { kind: 'newGroup' }
  | { kind: 'share' }
  | { kind: 'add'; link: string }
  | { kind: 'newChat' }
  | { kind: 'settings'; section: Section }
  | { kind: 'move' };

export type Section = 'profile' | 'notices' | 'look' | 'files' | 'blocked' | 'backup' | 'about';

/** What the user has begun to write to somebody. */
export interface Composition {
  text: string;
  files: PickedFile[];
  replyTo: Quote | null;
  /** Set while a sent message is being changed. */
  editing: MessageRef | null;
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
  /** Bytes received so far, by conversation and file. */
  progress: Record<string, number>;
  /** Warnings that stay until the user dismisses them. */
  notices: { key: string; text: string }[];
  toast: Toast | null;
  theme: Theme;
  look: Look;
  calls: Calls;
  /** It stays for a moment after its end, so that the user learns the reason. */
  call: Call | null;
  /** The user looks at something else during the call. */
  isCallHidden: boolean;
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

const THEME_KEY = 'theme';
const LOOK_KEY = 'look';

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
    progress: {},
    notices: [],
    toast: null,
    theme: savedTheme(),
    look: savedLook(),
    calls: 'unavailable',
    call: null,
    isCallHidden: false,
    isBackingUp: false,
    backupProgress: null,
    move: null,
    arrival: null,
  };

  readonly #subscribers = new Set<() => void>();
  /** Those who show a conversation and want to know when it changes. */
  readonly #conversations = new Set<(talk: string) => void>();
  #toastTimer: ReturnType<typeof setTimeout> | undefined;
  #overviewWanted = false;
  #overviewRunning = false;

  readonly backend: Backend;

  constructor(backend: Backend) {
    this.backend = backend;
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
    history.replaceState(0, '');
    await this.backend.listen((event) => this.handle(event));
    await this.setStatus(await this.backend.status());
  }

  async setStatus(status: Status) {
    if (status.phase === 'ready') {
      const [settings, network, calls, call, move] = await Promise.all([
        this.backend.settings(),
        this.backend.network(),
        this.backend.calls(),
        this.backend.call(),
        this.backend.outgoingMove(),
      ]);
      await this.refresh();
      this.set({ settings, network, calls, move, arrival: null });
      if (call) this.#showCall(call);
      if (status.locked) this.notify('locked', t.notice.locked);
    } else if (status.phase === 'new') {
      // Also after the profile was erased.
      this.closePages();
      this.set({ overview: null, settings: null, move: null, notices: [], tab: 'people', compositions: {} });
      this.set({ arrival: await this.backend.arrival() });
    }
    this.set({ status });
    if (status.phase === 'ready') {
      await this.openInvite();
      await this.openTalk();
    }
  }

  handle(event: AppEvent) {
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
        this.#changePerson(event.contact, { online: event.online });
        break;
      case 'progress':
        this.#received(event.contact, event.hash, event.received);
        break;
      case 'deviceConflict':
        this.notify(`conflict:${event.contact}`, t.notice.deviceConflict(this.nameOf(event.contact)));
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
        const page = this.state.pages.at(-1);
        if (page?.kind === 'chat') this.addFiles(page.contact, event.files);
        else if (page?.kind === 'group') this.addFiles(groupKey(page.group), event.files);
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
  async refresh() {
    this.#overviewWanted = true;
    if (this.#overviewRunning) return;
    this.#overviewRunning = true;
    try {
      while (this.#overviewWanted) {
        this.#overviewWanted = false;
        const overview = await this.backend.overview();
        this.set({ overview });
      }
    } catch (error) {
      this.toast(errorText(error));
    } finally {
      this.#overviewRunning = false;
    }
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

  back() {
    if (this.state.pages.length > 0) history.back();
  }

  /**
   * Closes whatever was opened last, for the back button of a phone. Returns
   * `false` if nothing is left to close.
   */
  closeLast(): boolean {
    const dialog = [...document.querySelectorAll('dialog[open]')].at(-1);
    if (dialog) dialog.dispatchEvent(new Event('cancel', { cancelable: true }));
    else if (this.state.pages.length > 0) this.back();
    else if (this.state.query) this.set({ query: '' });
    else if (this.state.status.phase === 'ready' && this.state.tab !== 'people') this.show('people');
    else return false;
    return true;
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
    void this.backend.showNotice(plain(title), plain(text)).catch(() => {});
  }

  composition(talk: string): Composition {
    return this.state.compositions[talk] ?? emptyComposition;
  }

  compose(talk: string, change: Partial<Composition>) {
    const composition = { ...this.composition(talk), ...change };
    this.set({ compositions: { ...this.state.compositions, [talk]: composition } });
  }

  addFiles(talk: string, files: PickedFile[]) {
    this.compose(talk, { files: [...this.composition(talk).files, ...files], editing: null });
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

  applyTheme() {
    const { theme, look, pages } = this.state;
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
