// A stand-in for the Rust side with invented people, for working on the
// interface in a browser and for its screenshots. `?scene=` in the address picks
// a situation. Only `vite --mode demo` includes this file.

import {
  type AppEvent,
  type Arrival,
  type Backend,
  type BackupState,
  BackendError,
  type Call,
  type CallDevices,
  type CallRecord,
  type Calls,
  type FailureCode,
  type Group,
  type Invite,
  type Member,
  type Message,
  type LogEntry,
  type Network,
  type OutgoingMove,
  type Overview,
  type Person,
  type Settings,
  type Scheduled,
  type Shelf,
  type Status,
  type Drawn,
} from './types';

const query = new URLSearchParams(location.search);
const scene = query.get('scene') ?? 'people';
const now = Math.floor(Date.now() / 1000);
const today = (hours: number, minutes: number) => {
  const date = new Date();
  date.setHours(hours, minutes, 0, 0);
  // Early in the morning these times would lie in the future.
  const seconds = date.getTime() / 1000;
  return seconds > now ? now - 60 * (60 - minutes) : seconds;
};

const id = (digit: string) => `${digit}4c1f07be2`.repeat(7).slice(0, 64);
const TIMUR = id('a');
const MARINA = id('b');
const GRANDPA = id('c');
const LENA = id('d');
const BLOCKED = id('e');
const OLEG = id('f');

let listener: (event: AppEvent) => void = () => {};
const emit = (event: AppEvent) => setTimeout(() => listener(event), 0);
// What only the Rust side can begin.
Object.assign(window, { connectFake: { emit } });

let nextPosition = 1;
const message = (mine: boolean, text: string, at: number, more: Partial<Message> = {}): Message => {
  const position = nextPosition++;
  return {
    id: position.toString(16).padStart(32, '0'),
    mine,
    position,
    text,
    sentAt: at,
    storedAt: at,
    edited: false,
    deleted: false,
    delivery: mine ? 'read' : 'delivered',
    replyTo: null,
    reactions: [],
    files: [],
    call: null,
    ...more,
  };
};

const pastCall = (mine: boolean, at: number, call: CallRecord) => message(mine, '', at, { call, delivery: 'read' });

const noRules = () => ({ slowSeconds: 0, maxFileBytes: 0, words: [], welcome: '', banned: [], channels: [] });

const quoteOf = (original: Message) => ({
  mine: original.mine,
  id: original.id,
  state: original.deleted ? ('deleted' as const) : ('known' as const),
  text: original.text,
  fileName: original.files[0]?.name ?? null,
  position: original.position,
});

const file = (name: string, size: number, state: Message['files'][number]['state'], hash = name) => ({
  hash,
  name,
  size,
  state,
});

const voiceFile = (time: string, hash: string) => file(`voice-20261231-${time}.ogg`, 48_213, 'present', hash);

const long = Array.from({ length: 620 }, (_, index) =>
  message(index % 3 === 0, `Сообщение номер ${index + 1}`, now - 86_400 * 3 + index * 60),
);
const question = message(false, 'Концерт в семь, не забудь!', today(16, 48));
const conversations: Record<string, Message[]> = {
  [MARINA]: [
    message(false, 'Вот афиша: https://example.org/afisha?day=25', today(16, 40), { reactions: [{ mine: true, reaction: '👍' }] }),
    question,
    message(true, 'Помню. Чай до или после?', today(16, 50), { replyTo: quoteOf(question) }),
    message(false, '', today(16, 51), { files: [file('чайник.png', 48_213, 'present', 'picture')] }),
    message(true, 'Вот ещё', today(16, 52), {
      files: ['раз.png', 'два.png', 'три.png'].map((name) => file(name, 48_213, 'present', name)),
    }),
    message(false, 'После! И захвати, пожалуйста, вот это', today(16, 53), {
      files: [
        file('Ноты для скрипки.pdf', 2_411_520, 'present'),
        file('Запись репетиции.wav', 268_435_456, 'tooLarge'),
        file('Что взять.txt', 412, 'present'),
        file('Этюд.mp3', 3_145_728, 'present'),
      ],
    }),
    message(true, 'Хорошо, распечатаю', today(17, 24), { delivery: 'delivered', edited: true, reactions: [{ mine: false, reaction: '❤️' }] }),
    message(true, '', today(17, 30), { deleted: true, delivery: 'delivered' }),
    pastCall(false, today(17, 40), { video: false, outcome: 'unanswered', duration: null }),
    pastCall(true, today(17, 45), { video: true, outcome: 'answered', duration: 252 }),
    message(false, '**Не опаздывай**: двери закрывают в `18:55`, __правда__', today(18, 5)),
    message(true, 'Билеты у меня, встретимся у входа', today(18, 40), { delivery: 'waiting' }),
  ],
  [TIMUR]: [...long, message(false, 'Дошёл до дома, набери как сможешь', today(18, 41))],
  [GRANDPA]: [pastCall(true, now - 86_400 * 2, { video: false, outcome: 'failed', duration: null }), message(false, '', today(15, 2), { files: [file('Дача.jpg', 3_145_728, 'wanted')] }),
    message(false, '', today(15, 4), { files: [voiceFile('150400', 'voice-7')] }),
    message(true, '', today(15, 6), { files: [voiceFile('150600', 'voice-42')] }),
    message(false, 'А это про огород', today(15, 9), { files: [voiceFile('150900', 'voice-318')] })],
  [LENA]: [],
  [BLOCKED]: [message(false, 'Вы выиграли приз', now - 86_400 * 9)],
};

const person = (personId: string, name: string, more: Partial<Person> = {}): Person => ({
  id: personId,
  name,
  blocked: false,
  quantumSafe: false,
  online: false,
  seenAt: null,
  unread: 0,
  addedAt: now - 86_400 * 30,
  last: null,
  photo: null,
  about: '',
  pinned: null,
  ...more,
});

let people: Person[] = [
  person(TIMUR, 'Тимур', { online: true, unread: 1 }),
  person(MARINA, 'Марина', { photo: 'photo-demo', about: 'Играю в го и «Тетрис». По выходным в лесу.', seenAt: today(18, 42), quantumSafe: true }),
  person(GRANDPA, 'Дедушка', { online: true, unread: 3 }),
  person(LENA, 'Елена Константиновна Преображенская-Заболоцкая', { addedAt: now - 60 }),
  person(BLOCKED, 'Незнакомец', { blocked: true }),
];
let requests: Overview['requests'] = [
  { id: OLEG, name: 'Олег', receivedAt: today(18, 2), approved: false },
  { id: id('9'), name: 'Вера', receivedAt: today(12, 2), approved: true },
];
let followed: Overview['followed'] = [
  { id: id('1'), name: 'Сосед снизу', state: 'asking', followedAt: today(11, 5) },
  { id: id('2'), name: null, state: 'refused', followedAt: today(10, 5) },
];
const sampleLink = (seed: string) => `connect://invite/${`Ag${seed}Hj2k9-QmXv7_tLw4`.repeat(12).slice(0, 226)}`;
let invites: Invite[] = [
  { link: sampleLink('a'), kind: 'oneTime', expiresAt: now + 80_000 },
  { link: sampleLink('b'), kind: 'permanent', expiresAt: null },
  { link: sampleLink('c'), kind: 'oneTime', expiresAt: now + 30_000 },
];
// Scenes `groups`, `group` and `group-info` show groups; `groups` has an invitation.
const HIKING = id('3');
const CHOIR = id('6');
const VERA = id('9');
const author = (personId: string, name: string | null) => ({ id: personId, name });
const member = (personId: string, name: string, more: Partial<Member> = {}): Member => ({
  ...author(personId, name),
  mine: false,
  role: 'member',
  joined: true,
  waiting: false,
  blocked: false,
  contact: true,
  split: false,
  ...more,
});
const me = member(id('7'), 'Ира', { mine: true, contact: false, role: 'creator' });
const inGroup = (from: Member, text: string, at: number, more: Partial<Message> = {}) =>
  message(from.mine, text, at, {
    author: author(from.id, from.name),
    hidden: false,
    received: from.mine ? 3 : 0,
    recipients: from.mine ? 5 : 0,
    delivery: 'delivered',
    ...more,
  });
const timur = member(TIMUR, 'Тимур', { role: 'admin' });
const marina = member(MARINA, 'Марина');
const vera = member(VERA, 'Вера', { contact: false });
const idea = inGroup(vera, 'Может, на озеро в субботу?', today(17, 2));
let groups: Group[] = scene.startsWith('group')
  ? [
      {
        id: HIKING,
        name: 'Поход в субботу',
        standing: 'joined',
        role: 'creator',
        invitedBy: [],
        members: [
          me,
          timur,
          marina,
          vera,
          member(GRANDPA, 'Дедушка', { joined: false }),
          member(id('4'), 'Константин', { contact: false, blocked: true }),
        ],
        unread: 2,
        last: null,
        addedAt: now - 86_400,
        saved: false,
        pinned: null,
        rules: {
          slowSeconds: 30,
          maxFileBytes: 20 * 1024 * 1024,
          words: ['реклама', 'казино'],
          welcome: 'Здравствуйте! Здесь договариваемся о походах. Фото выкладываем после.',
          banned: [author(id('7'), 'Прохожий')],
          channels: ['Снаряжение', 'Фото'],
        },
      },
      {
        id: CHOIR,
        name: 'Хор на Пушкинской',
        standing: 'invited',
        role: 'member',
        invitedBy: [author(MARINA, 'Марина')],
        members: [member(MARINA, 'Марина', { role: 'creator' }), member(VERA, 'Вера', { contact: false }), { ...me, role: 'member', joined: false }],
        unread: 0,
        last: null,
        addedAt: now,
        saved: false,
        pinned: null,
        rules: noRules(),
      },
    ]
  : [];
const groupMessages: Record<string, Message[]> = {
  [HIKING]: [
    inGroup(timur, 'Куда идём?', today(17, 0), { channel: 'Снаряжение' }),
    idea,
    inGroup(me, 'Я за! Электричка в 8:40', today(17, 5), {
      replyTo: { ...quoteOf(idea), author: author(VERA, 'Вера') },
      reactions: [
        { mine: false, reaction: '👍', author: author(TIMUR, 'Тимур') },
        { mine: false, reaction: '❤️', author: author(MARINA, 'Марина') },
      ],
    }),
    inGroup(member(id('4'), 'Константин'), '', today(17, 6), { hidden: true }),
    inGroup(marina, '', today(17, 9), { files: [file('Карта.png', 482_130, 'present', 'picture')] }),
    inGroup(timur, '📊 Во сколько встречаемся?\n1️⃣ В 8:00\n2️⃣ В 8:30\n3️⃣ Как получится', today(17, 30), {
      reactions: [
        { mine: true, reaction: '2️⃣' },
        { mine: false, reaction: '2️⃣', author: author(MARINA, 'Марина') },
        { mine: false, reaction: '1️⃣', author: author(VERA, 'Вера') },
      ],
    }),
    inGroup(me, 'Беру чай и котелок', today(18, 1), { received: 0, delivery: 'waiting' }),
  ],
};
const findGroup = (group: string) => {
  const found = groups.find((entry) => entry.id === group);
  if (!found) throw new BackendError('unknownGroup');
  return found;
};
const inGroupOf = (group: string) => (groupMessages[group] ??= []);
const groupChanged = (group: string) => emit({ type: 'group', group });

// Scene `shelf` has pinned and muted conversations, a draft and somebody who writes.
const later: Scheduled[] = [];
const isArranged = scene === 'shelf';
let shelf: Shelf = {
  pinned: isArranged ? [GRANDPA, LENA] : [],
  muted: isArranged ? [GRANDPA] : [],
  drafts: isArranged ? { [MARINA]: 'Захвати ещё' } : {},
  emoji: ['👍', '😂', '❤️'],
  verified: [],
  folders: [],
};
// Scene `unread` has more new messages than fit into the window.
if (scene === 'unread') people[0]!.unread = 24;
if (isArranged) setInterval(() => listener({ type: 'typing', contact: TIMUR }), 500);

const settings: Settings = {
  id: id('7'),
  name: 'Ира',
  downloadLimit: 100 * 1024 * 1024, notices: 'full', privacy: { readReceipts: true, typing: true },
  protection: { password: scene === 'protected', panic: scene === 'protected' },
  version: '0.1.0',
  publicRelays: true,
  photo: null,
  about: '',
};

let ownRelays = '';
let isFoundLocally = false;
let isFoundMoved = false;

// Scenes `call-incoming`, `call-ringing`, `call-active`, `call-server`,
// `call-problems`, `call-recording`, `call-ended` and `no-calls` show a call in this state.
const calls: Calls = scene === 'no-calls' ? 'unavailable' : 'available';
const newCall = (contact: string, more: Partial<Call>): Call => ({
  id: id('8').slice(0, 32),
  contact,
  outgoing: true,
  video: true,
  phase: 'calling',
  end: null,
  own: { muted: false, camera: true },
  peer: { muted: false, camera: true },
  canVideo: true,
  direct: null,
  interrupted: false,
  recording: false,
  peerRecording: false,
  canRecord: true,
  answeredAt: null,
  ...more,
});
const talking = { phase: 'active', answeredAt: now - 252 } as const;
const callScenes: Record<string, Partial<Call>> = {
  'call-incoming': { phase: 'incoming', outgoing: false },
  'call-ringing': { phase: 'ringing' },
  'call-active': { ...talking, direct: true },
  'call-server': { ...talking, direct: false, own: { muted: true, camera: false }, peer: { muted: true, camera: false } },
  'call-problems': { ...talking, direct: true, own: { muted: false, camera: false } },
  'call-recording': { ...talking, direct: true, recording: true, peerRecording: true },
  'call-ended': { phase: 'ended', end: 'noAnswer' },
};
const device = (names: string[], problem: CallDevices['camera']['problem'] = null) => ({
  devices: names.map((name) => ({ id: name, name })),
  chosen: null,
  problem,
});
const callDevices: CallDevices = {
  camera: scene === 'call-problems' ? device([], 'missing') : device(['Встроенная камера', 'USB-камера']),
  microphone: device(['Микрофон ноутбука', 'Гарнитура'], scene === 'call-problems' ? 'denied' : null),
  speaker: device(['Динамики', 'Гарнитура']),
  peerPaused: false,
};
let call: Call | null = callScenes[scene] ? newCall(TIMUR, callScenes[scene]) : null;
const changeCall = (change: Partial<Call>) => {
  if (!call) throw new BackendError('unknownCall');
  const changedCall = { ...call, ...change };
  call = changedCall.phase === 'ended' ? null : changedCall;
  emit({ type: 'call', call: changedCall });
};

let status: Status = { phase: 'ready', locked: scene === 'locked' };
const problems: Network[] = ['unreachable', 'intercepted', 'wrongClock'];
let network: Network = problems.find((problem) => problem === scene) ?? 'reachable';
if (scene === 'starting') status = { phase: 'starting' };
if (scene === 'password') status = { phase: 'password' };
if (scene === 'failed') {
  status = { phase: 'failed', code: (query.get('code') as FailureCode) ?? 'keyStorageUnavailable' };
}
if (scene === 'new' || scene.startsWith('arrival')) status = { phase: 'new' };
if (scene === 'empty' || status.phase === 'new') {
  people = [];
  requests = [];
  followed = [];
}

// Scene `backup` has one already. The words are those of a public example.
const words = 'legal winner thank year wave sausage worth useful legal winner thank yellow'.split(' ');
const backup: BackupState = {
  available: true,
  hasPhrase: scene === 'backup',
  folder: scene === 'backup' ? 'Внешний диск' : null,
  last: scene === 'backup' ? { at: today(9, 30), unreadableFiles: 0 } : null,
};
const count = async () => {
  for (let done = 0; done <= 10; done += 1) {
    emit({ type: 'backupProgress', done, total: 10 });
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
};

// Scenes `move-copying`, `move-lost`, `arrival` and `arrival-copying` show a move.
const GIB = 1024 ** 3;
const moveScenes: Record<string, OutgoingMove> = {
  'move-copying': { phase: 'copying', done: 1.2 * GIB, total: 3.4 * GIB, problem: null },
  'move-lost': { phase: 'handingOver', done: 3.4 * GIB, total: 3.4 * GIB, problem: 'unreachable' },
};
let move: OutgoingMove | null = moveScenes[scene] ?? null;
const setMove = (state: OutgoingMove | null) => {
  move = state;
  emit({ type: 'move', state });
};
const arrivalScenes: Record<string, Arrival> = {
  arrival: { phase: 'waiting', from: null, done: 0, total: 0, problem: null },
  'arrival-copying': { phase: 'copying', from: { id: id('7'), name: 'Ира' }, done: 1.2 * GIB, total: 3.4 * GIB, problem: null },
};
let arrival: Arrival | null = arrivalScenes[scene] ?? null;
const setArrival = (state: Arrival | null) => {
  arrival = state;
  emit({ type: 'arrival', state });
};

const find = (contact: string) => {
  const found = people.find((entry) => entry.id === contact);
  if (!found) throw new BackendError('unknownContact');
  return found;
};
const conversation = (contact: string) => (conversations[contact] ??= []);
const changed = (contact: string) => emit({ type: 'conversation', contact });

// A voice message that lasts as many seconds as its name says. Nobody speaks, it hums.
const HUM = 8000;
const secondsOf = (voice: string) => Number(/^voice-(\d{1,3})$/.exec(voice)?.[1] ?? 5);
const loudnessAt = (part: number) => Math.abs(Math.sin(part * 31) * Math.cos(part * 9)) * (0.5 + 0.5 * Math.sin(part * 4));
const hum = (seconds: number) => {
  const bytes = new Uint8Array(44 + seconds * HUM);
  const view = new DataView(bytes.buffer);
  const text = (at: number, letters: string) => [...letters].forEach((letter, index) => view.setUint8(at + index, letter.charCodeAt(0)));
  text(0, 'RIFF');
  view.setUint32(4, bytes.length - 8, true);
  text(8, 'WAVEfmt ');
  view.setUint32(16, 16, true);
  [1, 1].forEach((value, index) => view.setUint16(20 + index * 2, value, true));
  [HUM, HUM].forEach((value, index) => view.setUint32(24 + index * 4, value, true));
  [1, 8].forEach((value, index) => view.setUint16(32 + index * 2, value, true));
  text(36, 'data');
  view.setUint32(40, seconds * HUM, true);
  for (let at = 0; at < seconds * HUM; at += 1) {
    bytes[44 + at] = 128 + 40 * loudnessAt(at / (seconds * HUM)) * Math.sin((at / HUM) * 2 * Math.PI * 180);
  }
  return bytes;
};
let recording: ReturnType<typeof setInterval> | undefined;

const ownStickers = ['00000000000000a1.png', '00000000000000b2.png'];

const picture = () => {
  const canvas = document.createElement('canvas');
  canvas.width = 640;
  canvas.height = 420;
  const context = canvas.getContext('2d')!;
  context.fillStyle = '#E3CFA6';
  context.fillRect(0, 0, 640, 420);
  context.fillStyle = '#CB4B34';
  context.beginPath();
  context.ellipse(320, 260, 150, 110, 0, 0, Math.PI * 2);
  context.fill();
  context.strokeStyle = '#2B2523';
  context.lineWidth = 16;
  context.beginPath();
  context.arc(320, 160, 90, Math.PI, 0);
  context.stroke();
  return canvas.toDataURL('image/png');
};

const boards: Record<string, Drawn[]> = {};

/** A house and the sun over it. */
function sketch(): Drawn[] {
  const line = (id: string, color: number, width: number, points: [number, number][]): Drawn => ({ id, color, width, points, mine: color === 0 });
  const sun = Array.from({ length: 25 }, (_, step): [number, number] => [
    Math.round(1220 + 130 * Math.cos((step * Math.PI) / 12)),
    Math.round(280 + 130 * Math.sin((step * Math.PI) / 12)),
  ]);
  return [
    line('a1', 0, 10, [[300, 900], [300, 560], [560, 340], [820, 560], [820, 900], [300, 900]]),
    line('a2', 1, 10, [[260, 590], [560, 300], [860, 590]]),
    line('a3', 2, 10, [[500, 900], [500, 700], [620, 700], [620, 900]]),
    line('a4', 4, 24, sun),
    line('a5', 3, 24, [[100, 950], [500, 930], [900, 960], [1500, 930]]),
  ];
}

export const backend: Backend = {
  async listen(handler) {
    listener = handler;
  },
  status: async () => status,
  async createProfile(name) {
    if (!name.trim()) throw new BackendError('invalidName');
    settings.name = name;
    status = { phase: 'ready', locked: false };
    emit({ type: 'status', status });
  },
  network: async () => network,
  async retryNow() {
    network = 'connecting';
    emit({ type: 'network', network });
    setTimeout(() => {
      network = 'reachable';
      emit({ type: 'network', network });
    }, 1500);
  },

  async overview() {
    const withLast = people.map((entry) => {
      const last = conversation(entry.id).at(-1);
      if (!last) return entry;
      const { mine, text, deleted, delivery, call: past } = last;
      const fileName = last.files[0]?.name ?? null;
      return { ...entry, last: { mine, text, deleted, delivery, fileName, call: past, at: last.storedAt } };
    });
    const groupsWithLast = groups.map((group) => {
      const last = inGroupOf(group.id).at(-1);
      if (!last) return group;
      const { mine, text, deleted, hidden = false, author: from = me } = last;
      const fileName = last.files[0]?.name ?? null;
      return { ...group, last: { mine, author: from, text, fileName, deleted, hidden, at: last.storedAt } };
    });
    return structuredClone({ people: withLast, requests, followed, groups: groupsWithLast });
  },
  async approveRequest(personId) {
    requests = requests.map((entry) => (entry.id === personId ? { ...entry, approved: true } : entry));
    emit({ type: 'requests' });
    setTimeout(() => {
      const request = requests.find((entry) => entry.id === personId);
      if (!request) return;
      requests = requests.filter((entry) => entry !== request);
      people.push(person(personId, request.name, { online: true, addedAt: now }));
      emit({ type: 'people' });
      emit({ type: 'requests' });
    }, 2500);
  },
  async declineRequest(personId) {
    requests = requests.filter((entry) => entry.id !== personId);
    emit({ type: 'requests' });
  },
  async forgetFollowed(personId) {
    followed = followed.filter((entry) => entry.id !== personId);
    emit({ type: 'followed' });
  },
  async renameContact(personId, name) {
    if (!name.trim()) throw new BackendError('invalidName');
    find(personId).name = name;
    emit({ type: 'people' });
  },
  async blockContact(personId) {
    Object.assign(find(personId), { blocked: true, online: false });
    emit({ type: 'people' });
  },
  async unblockContact(personId) {
    find(personId).blocked = false;
    emit({ type: 'people' });
  },
  async exportChat() {
    return true;
  },
  async openExport() {
    return true;
  },
  async schedule(talk, text, at, repeat) {
    later.push({ id: String(later.length + 1), talk, text, at, repeat });
  },
  async scheduled() {
    return [...later].sort((one, other) => one.at - other.at);
  },
  async unschedule(which) {
    later.splice(0, later.length, ...later.filter((entry) => entry.id !== which));
  },
  async stickers() {
    return [...ownStickers];
  },
  async addSticker(id) {
    const name = `${[...id].reduce((sum, letter) => (sum * 31 + letter.charCodeAt(0)) % 0xffffffff, 7).toString(16).padStart(16, '0')}.png`;
    if (!ownStickers.includes(name)) ownStickers.unshift(name);
  },
  async removeSticker(name) {
    ownStickers.splice(ownStickers.indexOf(name), 1);
  },
  async pickSticker(name) {
    return { token: `sticker-${name}`, name: `sticker-${name}`, size: 48_213 };
  },
  async pictureContent() {
    return new Uint8Array();
  },
  async networkReport() {
    const links = [
      { contact: TIMUR, server: null, delay: 24 },
      { contact: GRANDPA, server: 'https://relay.example.org/', delay: 137 },
    ];
    return { relays: [], public: true, fixed: false, own: ownRelays, links, local: isFoundLocally, moved: isFoundMoved };
  },
  async setCallMini() {},
  async openChatWindow() {},
  async setFindMoved(on) {
    isFoundMoved = on;
  },
  async setLocalDiscovery(on) {
    isFoundLocally = on;
  },
  async setRelays(relays) {
    ownRelays = relays.trim();
  },
  async setAbout(about) {
    settings.about = about.trim();
  },
  async setPhoto(jpeg) {
    settings.photo = jpeg.length > 0 ? 'photo-me' : null;
  },
  async readText() {
    return 'Список покупок:\n- чай\n- печенье\n';
  },
  async waiting() {
    return Object.entries(conversations)
      .flatMap(([contact, all]) => all.map((message) => ({ contact, message })))
      .filter(({ message }) => message.mine && message.delivery === 'waiting' && !message.deleted)
      .sort((one, other) => other.message.position - one.message.position);
  },
  async clearChat(personId) {
    find(personId);
    conversations[personId] = [];
    changed(personId);
  },
  async removeContact(personId) {
    people = people.filter((entry) => entry.id !== personId);
    delete conversations[personId];
    emit({ type: 'people' });
  },

  async messages(contact, start, limit) {
    find(contact);
    const all = conversation(contact);
    const page =
      start.from === 'newest'
        ? all.slice(-limit)
        : start.from === 'before'
          ? all.filter((entry) => entry.position < start.position).slice(-limit)
          : all.filter((entry) => entry.position > start.position).slice(0, limit);
    return structuredClone(page);
  },
  async search(text, contact, before, period) {
    const words = text.toLowerCase().split(/\s+/).filter(Boolean);
    const from = contact ? [contact] : people.map((entry) => entry.id);
    return from
      .flatMap((entry) => conversation(entry).map((found) => ({ contact: entry, message: found })))
      .filter(({ message: found }) => {
        const content = [found.text, ...found.files.map((entry) => entry.name)].join(' ').toLowerCase().split(/[^\p{L}\p{N}]+/u);
        const isNarrowed = !text.trim() && (period?.since ?? period?.until ?? null) !== null;
        return (words.length > 0 || (isNarrowed && !found.deleted && !found.call)) && words.every((word) => content.some((other) => other.startsWith(word)));
      })
      .filter(({ message: found }) => found.storedAt >= (period?.since ?? 0) && found.storedAt < (period?.until ?? Infinity))
      .filter(({ message: found }) => before === null || found.position < before)
      .sort((a, b) => b.message.position - a.message.position)
      .slice(0, 50);
  },
  async send(contact, draft) {
    const entry = find(contact);
    const all = conversation(contact);
    const original = all.find((other) => other.id === draft.replyTo?.id);
    const sent = message(true, draft.text, Math.floor(Date.now() / 1000), {
      delivery: 'waiting',
      replyTo: original ? quoteOf(original) : null,
      files: draft.files.map((token) => file(token, 1_234_567, 'present')),
    });
    all.push(sent);
    changed(contact);
    if (!entry.online) return;
    setTimeout(() => {
      sent.delivery = 'delivered';
      changed(contact);
    }, 700);
    setTimeout(() => {
      sent.delivery = 'read';
      changed(contact);
    }, 1800);
  },
  async edit(contact, messageId, text) {
    const found = conversation(contact).find((entry) => entry.id === messageId);
    if (found) Object.assign(found, { text, edited: true });
    changed(contact);
  },
  async remove(contact, messageId) {
    const found = conversation(contact).find((entry) => entry.id === messageId);
    if (found) Object.assign(found, { text: '', files: [], reactions: [], deleted: true });
    changed(contact);
  },
  async react(contact, reference, reaction) {
    const found = conversation(contact).find((entry) => entry.id === reference.id);
    if (found) {
      found.reactions = found.reactions.filter((entry) => !entry.mine);
      if (reaction) found.reactions.push({ mine: true, reaction });
    }
    changed(contact);
  },
  async markRead(contact) {
    find(contact).unread = 0;
    emit({ type: 'people' });
  },

  async pinMessage(contact, reference) {
    const found = reference && conversation(contact).find((entry) => entry.mine === reference.mine && entry.id === reference.id);
    find(contact).pinned = found ? quoteOf(found) : null;
    changed(contact);
  },
  async setGroupRules(group, rules) {
    const names = (id: string) => ({ id, name: people.find((one) => one.id === id)?.name ?? null });
    findGroup(group).rules = { ...rules, banned: rules.banned.map(names) };
    groupChanged(group);
  },
  async groupHistory() {
    const did = (by: Member, kind: LogEntry['kind'], at: number, who: Member | null = null, name: string | null = null) => ({
      by: author(by.id, by.name),
      mine: by.mine,
      at,
      kind,
      who: who && author(who.id, who.name),
      name,
    });
    return [
      did(timur, 'rules', today(12, 0)),
      did(me, 'appointed', now - 3_600 * 5, timur),
      did(me, 'renamed', now - 86_000, null, 'Поход в субботу'),
      did(me, 'added', now - 86_100, vera),
      did(me, 'added', now - 86_200, timur),
      did(me, 'created', now - 86_400),
    ];
  },
  groupBoard: async (group) => (boards[group] ??= sketch()).slice(),
  async drawOnBoard(group, stroke) {
    (boards[group] ??= sketch()).push({ ...stroke, id: Math.random().toString(16).slice(2), mine: true });
    emit({ type: 'group', group });
  },
  async eraseFromBoard(group, ids) {
    boards[group] = (boards[group] ??= sketch()).filter((stroke) => !ids.includes(stroke.id));
    emit({ type: 'group', group });
  },
  async pinInGroup(group, id) {
    const found = id && (groupMessages[group] ?? []).find((entry) => entry.id === id);
    findGroup(group).pinned = found ? quoteOf(found) : null;
    groupChanged(group);
  },
  async savedMessages() {
    const found = groups.find((entry) => entry.saved);
    if (found) return found.id;
    const group = '5a'.repeat(32);
    groups.push({ id: group, name: null, standing: 'joined', role: 'creator', invitedBy: [], members: [me], unread: 0, last: null, addedAt: Math.floor(Date.now() / 1000), saved: true, pinned: null, rules: noRules() });
    emit({ type: 'groups' });
    return group;
  },
  async createGroup(name, members) {
    if (!name.trim()) throw new BackendError('invalidName');
    const group = Math.random().toString(16).slice(2).padEnd(64, '0');
    const invited = members.map((personId) => member(personId, find(personId).name, { joined: false }));
    groups.push({
      id: group,
      name,
      standing: 'joined',
      role: 'creator',
      invitedBy: [],
      members: [me, ...invited],
      unread: 0,
      last: null,
      addedAt: Math.floor(Date.now() / 1000),
      saved: false,
      pinned: null,
      rules: noRules(),
    });
    emit({ type: 'groups' });
    return group;
  },
  async addToGroup(group, contact) {
    findGroup(group).members.push(member(contact, find(contact).name, { joined: false }));
    groupChanged(group);
  },
  async removeFromGroup(group, removed) {
    const found = findGroup(group);
    found.members = found.members.filter((entry) => entry.id !== removed);
    groupChanged(group);
  },
  async setGroupAdmin(group, changedMember, admin) {
    const found = findGroup(group).members.find((entry) => entry.id === changedMember);
    if (found) found.role = admin ? 'admin' : 'member';
    groupChanged(group);
  },
  async renameGroup(group, name) {
    findGroup(group).name = name;
    groupChanged(group);
  },
  async joinGroup(group) {
    findGroup(group).standing = 'joined';
    emit({ type: 'groups' });
  },
  async leaveGroup(group) {
    const found = findGroup(group);
    if (found.standing === 'invited') groups = groups.filter((entry) => entry !== found);
    else Object.assign(found, { standing: 'gone', role: null, members: found.members.filter((entry) => !entry.mine) });
    emit({ type: 'groups' });
  },
  async deleteGroup(group) {
    groups = groups.filter((entry) => entry.id !== group);
    emit({ type: 'groups' });
  },
  async groupMessages(group, start, limit) {
    findGroup(group);
    const all = inGroupOf(group);
    if (start.from === 'newest') return structuredClone(all.slice(-limit));
    const isInside = (entry: Message) =>
      start.from === 'before' ? entry.position < start.position : entry.position > start.position;
    const part = all.filter(isInside);
    return structuredClone(start.from === 'before' ? part.slice(-limit) : part.slice(0, limit));
  },
  async sendToGroup(group, draft) {
    const original = inGroupOf(group).find((entry) => entry.id === draft.replyTo?.id);
    const sent = inGroup(me, draft.text, Math.floor(Date.now() / 1000), {
      delivery: 'waiting',
      received: 0,
      recipients: findGroup(group).members.length - 1,
      replyTo: original ? { ...quoteOf(original), author: original.author ?? null } : null,
      files: draft.files.map((token) => file(token, 1_234_567, 'present')),
    });
    inGroupOf(group).push(sent);
    groupChanged(group);
  },
  async editInGroup(group, messageId, text) {
    const found = inGroupOf(group).find((entry) => entry.id === messageId);
    if (found) Object.assign(found, { text, edited: true });
    groupChanged(group);
  },
  async deleteInGroup(group, messageId) {
    const found = inGroupOf(group).find((entry) => entry.id === messageId);
    if (found) Object.assign(found, { text: '', files: [], reactions: [], deleted: true });
    groupChanged(group);
  },
  async reactInGroup(group, messageId, reaction) {
    const found = inGroupOf(group).find((entry) => entry.id === messageId);
    if (found) {
      found.reactions = found.reactions.filter((entry) => !entry.mine);
      if (reaction) found.reactions.push({ mine: true, reaction, author: author(me.id, me.name) });
    }
    groupChanged(group);
  },
  async markGroupRead(group) {
    findGroup(group).unread = 0;
    emit({ type: 'groups' });
  },
  requestGroupFile: async () => {},
  groupRecipients: async (group) =>
    findGroup(group)
      .members.filter((entry) => !entry.mine)
      .map(({ id: personId, name, joined }, index) => ({ id: personId, name, received: joined && index < 3 })),
  groupGaps: async (group) => (group === HIKING ? [{ ...author(VERA, 'Вера'), count: 3 }] : []),
  async setMemberBlocked(personId, blocked) {
    for (const entry of groups.flatMap((group) => group.members)) if (entry.id === personId) entry.blocked = blocked;
    emit({ type: 'groups' });
  },

  pickFiles: async () => [
    { token: 'Смета.xlsx', name: 'Смета.xlsx', size: 1_234_567 },
    { token: 'Вид из окна.jpg', name: 'Вид из окна.jpg', size: 3_400_000 },
  ],
  forgetFiles: async () => {},
  pickStored: async (_hash, name) => ({ token: name, name, size: 48_213 }),
  pasteFile: async (name, content) => ({ token: name, name, size: content.length }),
  async requestFile(contact, messageId, hash) {
    const found = conversation(contact).find((entry) => entry.id === messageId);
    const wanted = found?.files.find((entry) => entry.hash === hash);
    if (!wanted) throw new BackendError('unknownMessage');
    wanted.state = 'wanted';
    changed(contact);
    let received = 0;
    const timer = setInterval(() => {
      received += wanted.size / 8;
      emit({ type: 'progress', contact, hash, received: Math.min(received, wanted.size), size: wanted.size });
      if (received < wanted.size) return;
      clearInterval(timer);
      wanted.state = 'present';
      changed(contact);
    }, 300);
  },
  saveFile: async () => ({ token: 'saved' }),
  showSaved: async () => {},
  pictureUrl: () => picture(),

  canRecord: async () => scene !== 'no-calls',
  async startRecording() {
    clearInterval(recording);
    let millis = 0;
    recording = setInterval(() => {
      millis += 60;
      emit({ type: 'recording', millis, level: Math.round(loudnessAt(millis / 5000) * 100) });
    }, 60);
  },
  async finishRecording(name) {
    clearInterval(recording);
    return { token: name, name, size: 48_213 };
  },
  cancelRecording: async () => clearInterval(recording),
  voice: async (voice) => ({
    millis: secondsOf(voice) * 1000,
    wave: Array.from({ length: 64 }, (_, index) => Math.round(loudnessAt(index / 64) * 31)),
  }),
  voiceSound: async (voice) => hum(secondsOf(voice)),

  invites: async () => structuredClone(invites),
  async createInvite(kind) {
    const created: Invite = {
      link: sampleLink(Math.random().toString(36).slice(2, 5)),
      kind,
      expiresAt: kind === 'oneTime' ? now + 86_400 : null,
    };
    invites.unshift(created);
    return created;
  },
  async revokeInvite(link) {
    invites = invites.filter((entry) => entry.link !== link);
  },
  async readInvite(text) {
    if (!text.toLowerCase().startsWith('connect://invite/')) throw new BackendError('badInvite');
    return { issuer: id('5'), kind: 'oneTime', expired: false, knownAs: null };
  },
  async followInvite(_text, name) {
    followed.push({ id: id('5'), name, state: 'asking', followedAt: now });
    emit({ type: 'followed' });
  },
  takeOpenedInvite: async () => null,
  offerFile: async () => ({ link: 'connect://file/' + 'Q2Zk'.repeat(40), expiresAt: now + 86_400 }),
  offerState: async () => 'waiting',
  withdrawFile: async () => {},
  askForFile: async () => ({ name: 'Смета.xlsx', size: 1_234_567 }),
  takeFile: () => backend.savedMessages(),
  leaveFile: async () => {},

  calls: async () => calls,
  call: async () => call,
  callQuality: async () => ({ height: call?.own.camera ? 1080 : null, delay: 48, loss: 1 }),
  showCall: async () => {},
  placeVideo: async () => {},
  callDevices: async () => structuredClone(callDevices),
  async chooseCallDevice(kind, id) {
    callDevices[kind].chosen = id;
  },
  async startCall(contact, video) {
    const { online } = find(contact);
    call = newCall(contact, { video, own: { muted: false, camera: video }, peer: { muted: false, camera: video } });
    emit({ type: 'call', call });
    if (!online) return;
    setTimeout(() => call?.phase === 'calling' && changeCall({ phase: 'ringing' }), 600);
    setTimeout(() => call?.phase === 'ringing' && changeCall({ phase: 'active', direct: true, answeredAt: Math.floor(Date.now() / 1000) }), 2500);
  },
  acceptCall: async (_id, camera) =>
    changeCall({ phase: 'active', direct: true, answeredAt: Math.floor(Date.now() / 1000), own: { muted: false, camera } }),
  endCall: async () => changeCall({ phase: 'ended', end: 'hungUp' }),
  setCallMuted: async (_id, muted) => changeCall({ own: { camera: call?.own.camera ?? false, muted } }),
  setCallRecording: async (_id, on) => changeCall({ recording: on }),
  setCallCamera: async (_id, camera) => changeCall({ own: { muted: call?.own.muted ?? false, camera } }),
  callHistory: async (before) =>
    people
      .flatMap((entry) => conversation(entry.id).map((found) => ({ contact: entry.id, message: found })))
      .filter(({ message: found }) => found.call && (before === null || found.position < before))
      .sort((a, b) => b.message.position - a.message.position),

  backup: async () => ({ ...backup }),
  newPhrase: async () => ({ words, repeated: [1, 5, 9] }),
  forgetPhrase: async () => {},
  async confirmPhrase(typed) {
    if (typed.join(' ') !== 'winner sausage winner') throw new BackendError('wrongWords');
    Object.assign(backup, { hasPhrase: true, folder: null, last: null });
  },
  async chooseBackupFolder() {
    Object.assign(backup, { folder: 'Внешний диск', last: null });
    return true;
  },
  async backUp() {
    await count();
    backup.last = { at: Math.floor(Date.now() / 1000), unreadableFiles: 0 };
    return backup.last;
  },
  chooseRestoreFolder: async () => 'Внешний диск',
  async findBackup(phrase) {
    const wrong = phrase.trim().split(/\s+/).findIndex((word) => !words.includes(word));
    return wrong >= 0 ? { result: 'unknownWord', number: wrong + 1 } : { result: 'found', createdAt: now - 86_400, size: 1_288_490_188 };
  },
  async restoreBackup() {
    await count();
    status = { phase: 'ready', locked: false };
    emit({ type: 'status', status });
    return 0;
  },

  outgoingMove: async () => move,
  async checkMoveCode(text) {
    if (!text.trim().startsWith('connect-move:')) throw new BackendError('badMove');
  },
  async startMove() {
    const total = 3.4 * GIB;
    setMove({ phase: 'connecting', done: 0, total: 0, problem: null });
    setTimeout(() => move && setMove({ phase: 'copying', done: total / 3, total, problem: null }), 1000);
  },
  cancelMove: async () => setMove(null),
  takeBackProfile: async () => setMove(null),
  async eraseProfile() {
    status = { phase: 'new' };
    emit({ type: 'status', status });
  },
  arrival: async () => arrival,
  prepareArrival: async () => setArrival(arrivalScenes.arrival!),
  moveCode: async () => ({
    text: `connect-move:1.${'5e'.repeat(16)}.${'Ag7Hj2k9-QmXv7_tLw4'.repeat(20).slice(0, 366)}`,
    expiresAt: now + 600,
  }),
  cancelArrival: async () => setArrival(null),

  shelf: async () => structuredClone(shelf),
  async saveShelf(changedShelf) {
    shelf = changedShelf;
  },
  tellTyping: async () => {},

  settings: async () => ({ ...settings }),
  async setName(name) {
    if (!name.trim()) throw new BackendError('invalidName');
    settings.name = name;
  },
  async safetyNumber(id) {
    const known = people.find((entry) => entry.id === id);
    return known?.quantumSafe ? '30417 22985 61304 88210 04795 51267 93021 47768 10593 66402 29871 75130' : null;
  },
  // The password of the scenes is "connect".
  async unlock(password) {
    if (password !== 'connect') throw new BackendError('wrongPassword');
    status = { phase: 'ready', locked: false };
    emit({ type: 'status', status });
  },
  async lock() {
    if (!settings.protection.password) return;
    status = { phase: 'password' };
    emit({ type: 'status', status });
  },
  async setPassword(_current, next) {
    settings.protection = { password: next !== null, panic: next !== null && settings.protection.panic };
  },
  async setPanicPassword(_current, panic) {
    settings.protection = { ...settings.protection, panic: panic !== null };
  },
  async setPrivacy(privacy) {
    settings.privacy = privacy;
  },
  async setDownloadLimit(bytes) {
    settings.downloadLimit = bytes;
  },
  setTheme: async () => {},
  tray: async () => {},
  setNotices: async () => {},
  noticeAccess: async () => ({ allowed: true, awake: !matchMedia('(max-width: 819px)').matches }),
  askNoticeAccess: async () => {},
  showNotice: async () => {},
  takeOpenedTalk: async () => null,
  isPhone: () => matchMedia('(max-width: 819px)').matches,
  shareText: async () => {},
  openLink: async () => {},
};
