// The contract between the interface and the Rust side. The Rust half is in
// src-tauri/src/dto.rs, where tests pin the JSON to these shapes.

export type FailureCode =
  | 'keyStorageUnavailable'
  | 'keysMissing'
  | 'keysDamaged'
  | 'profileInUse'
  | 'dataDamaged'
  | 'dataTooNew'
  | 'dataUnreadable'
  | 'badConfiguration'
  | 'network'
  | 'internal';

export type Status =
  | { phase: 'starting' }
  | { phase: 'new' }
  | { phase: 'ready'; locked: boolean }
  /** Nothing of the profile is shown before the password. */
  | { phase: 'password' }
  | { phase: 'failed'; code: FailureCode };

/** Codes with which a command can fail. */
export type ErrorCode =
  | FailureCode
  | 'locked'
  | 'passwordNeeded'
  | 'wrongPassword'
  | 'weakPassword'
  | 'samePassword'
  | 'stopped'
  | 'invalidName'
  | 'invalidPhoto'
  | 'invalidAbout'
  | 'invalidRelay'
  | 'notSticker'
  | 'tooManyStickers'
  | 'noRelay'
  | 'badInvite'
  | 'inviteTooNew'
  | 'ownInvite'
  | 'fileCodeDead'
  | 'fileNotFetched'
  | 'unknownRequest'
  | 'unknownContact'
  | 'notApproved'
  | 'unknownMessage'
  | 'messageDeleted'
  | 'textTooLong'
  | 'tooManyFiles'
  | 'badFileName'
  | 'fileUnavailable'
  | 'storage'
  | 'badLink'
  | 'noCalls'
  | 'inCall'
  | 'unknownCall'
  | 'noMicrophone'
  | 'microphoneBusy'
  | 'microphoneDenied'
  /** The user has just answered the question of the system, and can begin now. */
  | 'microphoneAllowed'
  | 'noPhrase'
  | 'wordCount'
  | 'wrongWords'
  | 'wrongPhrase'
  | 'noBackupFolder'
  | 'noBackup'
  | 'backupDamaged'
  | 'backupFilesDamaged'
  | 'backupTooNew'
  | 'backupStorage'
  | 'backupInUse'
  | 'backupRunning'
  | 'moving'
  | 'noMove'
  | 'tooManyScheduled'
  | 'badMove'
  | 'moveCodeTooNew'
  | 'unknownGroup'
  | 'notInGroup'
  | 'stillInGroup'
  | 'slowMode'
  | 'fileAgainstRules'
  | 'wordAgainstRules'
  | 'banned'
  | 'alreadyMember'
  | 'groupFull'
  | 'notAllowed';

export type Delivery = 'waiting' | 'delivered' | 'read';

export interface LastMessage {
  mine: boolean;
  text: string;
  fileName: string | null;
  deleted: boolean;
  delivery: Delivery;
  call: CallRecord | null;
  at: number;
}

/**
 * What calls can do here. `unavailable`: the app cannot use camera and sound of
 * this system yet. `imitated`: only for development, nothing is heard or seen.
 * `native`: the system has a call screen of its own above this interface.
 */
export type Calls = 'unavailable' | 'imitated' | 'available' | 'native';

export type CallOutcome = 'answered' | 'unanswered' | 'declined' | 'busy' | 'cancelled' | 'failed';

/** A call in the history. */
export interface CallRecord {
  video: boolean;
  outcome: CallOutcome;
  /** Seconds. Nothing if nobody answered or if it is not known. */
  duration: number | null;
}

export type CallEnd =
  | 'hungUp'
  | 'hungUpByPeer'
  | 'declined'
  | 'declinedByPeer'
  | 'busy'
  | 'cancelled'
  | 'missed'
  | 'noAnswer'
  | 'unreachable'
  | 'unsupported'
  | 'connectionLost'
  | 'failed';

export interface CallSources {
  muted: boolean;
  camera: boolean;
}

/** The call that is going on or has just ended. */
export interface Call {
  id: string;
  contact: string;
  outgoing: boolean;
  video: boolean;
  phase: 'calling' | 'ringing' | 'incoming' | 'active' | 'ended';
  /** Set once it has ended. */
  end: CallEnd | null;
  own: CallSources;
  peer: CallSources;
  /** Whether the two devices can show each other pictures. */
  canVideo: boolean;
  /** Straight to the other device, or through a server. */
  direct: boolean | null;
  /** Nothing has arrived for some seconds. */
  interrupted: boolean;
  /** The user keeps what is heard. */
  recording: boolean;
  /** The other person says that they do. */
  peerRecording: boolean;
  /** Their app can show that the user records. */
  canRecord: boolean;
  answeredAt: number | null;
}

export interface CallDevice {
  /** What is plugged in. */
  devices: { id: string; name: string }[];
  /** `null` while the system chooses. */
  chosen: string | null;
  /** Why it does not work at the moment. */
  problem: 'missing' | 'busy' | 'denied' | 'stuck' | 'silent' | 'paused' | 'failed' | null;
}

export type CallDeviceKind = 'camera' | 'microphone' | 'speaker';

export type CallDevices = Record<CallDeviceKind, CallDevice> & {
  /** No pictures of the contact come at the moment, although their camera may be on. */
  peerPaused: boolean;
};

/** Pixels of the window: left, top, width and height. */
export type Rectangle = [number, number, number, number];

export interface CallQuality {
  /** Lines of the picture that this device sends. */
  height: number | null;
  /** Milliseconds there and back. */
  delay: number | null;
  /** Percent of what this device sent lately that got lost. */
  loss?: number | null;
}

export interface Person {
  id: string;
  name: string;
  blocked: boolean;
  /** Whether they have proven the key that a quantum computer cannot forge. */
  quantumSafe: boolean;
  online: boolean;
  /** When they were last online, if this device has noticed it. */
  seenAt: number | null;
  unread: number;
  addedAt: number;
  last: LastMessage | null;
  /** Names their picture for `pictureUrl`, if they show one. */
  photo: string | null;
  /** What they say about themselves, often nothing. */
  about: string;
  /** The message that both sides see pinned. */
  pinned: Quote | null;
}

export interface ContactRequest {
  id: string;
  name: string;
  receivedAt: number;
  /** Approved already, but the person has not asked again since. */
  approved: boolean;
}

export type FollowState = 'asking' | 'refused' | 'unknownRelay';

export interface Followed {
  id: string;
  /** Nothing if the user gave none; the person's own name is not known yet. */
  name: string | null;
  state: FollowState;
  followedAt: number;
}

/** Somebody in a group. A contact has the name that the user gave them. */
export interface Author {
  id: string;
  /** Nothing if they have not told one. */
  name: string | null;
}

export type GroupRole = 'member' | 'admin' | 'creator';

export interface Member extends Author {
  mine: boolean;
  role: GroupRole;
  /** Whether they have accepted the invitation. */
  joined: boolean;
  /** There is no room for them yet. */
  waiting: boolean;
  blocked: boolean;
  /** Whether the user knows them apart from the group. */
  contact: boolean;
  /** They have signed contradicting messages. */
  split: boolean;
}

export interface LastInGroup {
  mine: boolean;
  author: Author;
  text: string;
  fileName: string | null;
  deleted: boolean;
  hidden: boolean;
  at: number;
}

export interface Group {
  id: string;
  /** Nothing if it has not arrived yet. */
  name: string | null;
  /** `gone`: the user has left or was removed. */
  standing: 'invited' | 'joined' | 'gone';
  role: GroupRole | null;
  invitedBy: Author[];
  /** Those who belong to it now. */
  members: Member[];
  unread: number;
  last: LastInGroup | null;
  addedAt: number;
  /** The group of one for what the user saves for themselves. */
  saved: boolean;
  /** The message that everyone sees pinned. */
  pinned: Quote | null;
  rules: GroupRules;
}

/** What the administrators ask of everyone. Zero and nothing mean no rule. */
export interface GroupRules {
  /** The least time between two messages of a member. */
  slowSeconds: number;
  maxFileBytes: number;
  words: string[];
  /** What a new member reads first. */
  welcome: string;
  /** Who is not let in again. */
  banned: Author[];
  /** What messages can be sorted into. */
  channels: string[];
}

/** One thing that was done to a group. */
export interface LogEntry {
  by: Author;
  mine: boolean;
  /** When it came to this device. */
  at: number;
  kind: 'created' | 'renamed' | 'added' | 'removed' | 'appointed' | 'dismissed' | 'left' | 'rules';
  who: Author | null;
  name: string | null;
}

export type NewRules = Omit<GroupRules, 'banned'> & { banned: string[] };

/** Who should have a message, and whether they do. */
export interface Recipient extends Author {
  received: boolean;
}

/** Messages that are missing here and that somebody else says to have. */
export interface Gap extends Author {
  count: number;
}

export interface Overview {
  people: Person[];
  requests: ContactRequest[];
  followed: Followed[];
  groups: Group[];
}

export type FileState = 'present' | 'wanted' | 'tooLarge' | 'unavailable';

export interface MessageFile {
  hash: string;
  name: string;
  size: number;
  state: FileState;
}

/** Names a message within one conversation. */
export interface MessageRef {
  mine: boolean;
  id: string;
}

export interface Quote extends MessageRef {
  state: 'known' | 'deleted' | 'unknown';
  text: string;
  fileName: string | null;
  position: number | null;
  /** Only in a group, and only if the message is known. */
  author?: Author | null;
}

export interface Message extends MessageRef {
  position: number;
  text: string;
  sentAt: number;
  storedAt: number;
  edited: boolean;
  deleted: boolean;
  delivery: Delivery;
  replyTo: Quote | null;
  reactions: { mine: boolean; reaction: string; author?: Author }[];
  files: MessageFile[];
  /** Set if this is a call and not a message. */
  call: CallRecord | null;
  /** Only in a group, as everything below. */
  author?: Author;
  /** The user has blocked the author, so the content was left out. */
  hidden?: boolean;
  /** Only in a group: why its rules hold the message back. */
  withheld?: 'tooSoon' | 'fileTooLarge' | 'word' | null;
  /** Only in a group. */
  channel?: string | null;
  /** Of the user's own message: how many of the `recipients` have it. */
  received?: number;
  recipients?: number;
}

export type PageStart = { from: 'newest' } | { from: 'before' | 'after'; position: number };

export interface Found {
  contact: string;
  message: Message;
}

export interface PickedFile {
  /** Stands for a path that only the Rust side knows. */
  token: string;
  name: string;
  size: number;
}

/** What is shown of a voice message before anybody listens. */
export interface Voice {
  millis: number;
  /** The loudness from the beginning to the end, from 0 to 31. Empty if it is not known. */
  wave: number[];
}

export interface Draft {
  text: string;
  files: string[];
  replyTo: MessageRef | null;
  /** It is to make no sound where it arrives. */
  quiet?: boolean;
  /** Only in a group: the channel it is written in. */
  channel?: string | null;
}

/** A line drawn in one go, on the board of a group. */
export interface Stroke {
  /** Which of the colours of the board. */
  color: number;
  width: number;
  points: [number, number][];
}

/** A stroke that is on a board. */
export interface Drawn extends Stroke {
  id: string;
  mine: boolean;
}

/** The code of an offered file. It holds a secret, which is there to be shown. */
export interface FileCode {
  link: string;
  expiresAt: number | null;
}

/** What the file of somebody's code is. */
export interface IncomingFile {
  name: string;
  size: number;
}

export type OfferState = 'waiting' | 'sending' | 'delivered' | 'gone';

/** A copy of a file that the user has saved. */
export interface Saved {
  /** For `showSaved`. Nothing on phones, which cannot show a file in its folder. */
  token: string | null;
}

export type InviteKind = 'oneTime' | 'permanent';

export interface Invite {
  link: string;
  kind: InviteKind;
  expiresAt: number | null;
}

/** An invite of somebody else, read but not followed yet. */
export interface ReadInvite {
  issuer: string;
  kind: InviteKind;
  expired: boolean;
  /** Set if this person is among the contacts already. */
  knownAs: string | null;
}

/** What contacts are told about the user besides the messages. */
export interface Privacy {
  readReceipts: boolean;
  typing: boolean;
}

/** Which passwords are set. */
export interface Protection {
  password: boolean;
  /** One that wipes the profile. */
  panic: boolean;
}

export interface Settings {
  id: string;
  name: string;
  downloadLimit: number;
  privacy: Privacy;
  protection: Protection;
  notices: Notices;
  version: string;
  publicRelays: boolean;
  /** Names one's own picture for `pictureUrl`, if there is one. */
  photo: string | null;
  /** What one says about oneself to the contacts. */
  about: string;
}

export interface LastBackup {
  at: number;
  /** Files that this device could not read. */
  unreadableFiles: number;
}

export interface BackupState {
  /** Whether this system has a place for backups yet. */
  available: boolean;
  hasPhrase: boolean;
  /** Name of the folder, without the way to it. */
  folder: string | null;
  last: LastBackup | null;
}

/** A new recovery phrase. It is never kept outside of the dialog that shows it. */
export interface NewPhrase {
  words: string[];
  /** Which words to ask for, counted from 0. */
  repeated: number[];
}

/** `unknownWord`: a misspelt word, counted from 1. */
export type FoundBackup =
  | { result: 'found'; createdAt: number; size: number }
  | { result: 'unknownWord'; number: number };

/** Why a move does not go on. The devices try again by themselves, except after `codeRefused`. */
export type MoveProblem = 'unreachable' | 'interrupted' | 'codeRefused' | 'newDeviceOutdated' | 'storage' | 'unusable';

/** The move of the profile from this device to another one. */
export interface OutgoingMove {
  /**
   * `finishing`: this device has paused, but can still go on as before.
   * `handingOver`: the profile was given away, and nobody has confirmed yet.
   */
  phase: 'connecting' | 'copying' | 'finishing' | 'handingOver' | 'failed';
  done: number;
  total: number;
  problem: MoveProblem | null;
}

/** The arrival of a profile on this device. */
export interface Arrival {
  phase: 'waiting' | 'copying' | 'checking';
  /** Set once the old device has used a code. */
  from: { id: string; name: string } | null;
  done: number;
  total: number;
  problem: MoveProblem | null;
}

/** What the old device has to read. It holds a secret. */
export interface MoveCode {
  text: string;
  expiresAt: number;
}

export interface NetworkReport {
  /** The addresses of the relays in use, none with the public ones. */
  relays: string[];
  /** The public servers for development are in use. */
  public: boolean;
  /** The relays were named at the start, so the setting has no effect. */
  fixed: boolean;
  /** What the user has set, one address on each line. */
  own: string;
  /** The contacts who are connected now. */
  links: { contact: string; server: string | null; delay: number }[];
  /** The user wants to be found in the local network. */
  local: boolean;
  /** Whether contacts who have changed devices are looked for. */
  moved: boolean;
}

/**
 * `none`: no servers are configured. `intercepted`: something else answered in
 * the place of a server. `wrongClock`: a server's certificate is not valid now.
 */
export type Network = 'none' | 'connecting' | 'reachable' | 'unreachable' | 'intercepted' | 'wrongClock';

export type AppEvent =
  | { type: 'status'; status: Status }
  | { type: 'people' }
  | { type: 'requests' }
  | { type: 'followed' }
  | { type: 'conversation'; contact: string }
  | { type: 'presence'; contact: string; online: boolean }
  /** It comes again every few seconds while the contact goes on. */
  | { type: 'typing'; contact: string }
  | { type: 'progress'; contact: string; hash: string; received: number; size: number }
  | { type: 'groups' }
  | { type: 'group'; group: string }
  | { type: 'groupProgress'; group: string; hash: string; received: number; size: number }
  | { type: 'deviceConflict'; contact: string }
  | { type: 'unproven'; contact: string }
  | { type: 'unreadable'; contact: string }
  | { type: 'storageFailed' }
  | { type: 'network'; network: Network }
  | { type: 'inviteOpened' }
  /** `window` is the conversation of the window where this happens, nothing for the main one. */
  | { type: 'filesDropped'; files: PickedFile[]; window: string | null }
  | { type: 'filesOver'; on: boolean; window: string | null }
  | { type: 'call'; call: Call }
  /** A voice message is being recorded. `level`: how loud it is now, from 0 to 100. */
  | { type: 'recording'; millis: number; level: number }
  /** The recording has ended without the user. `finishRecording` still returns it. */
  | { type: 'recordingEnded' }
  | { type: 'backupProgress'; done: number; total: number }
  | { type: 'move'; state: OutgoingMove | null }
  | { type: 'arrival'; state: Arrival | null }
  | { type: 'visible'; on: boolean }
  | { type: 'notice'; notice: Notice }
  | { type: 'talkOpened' };

/** How the user has arranged the conversations, each named by its key. */
/** Unix seconds; `until` is the first one that is not part of it. */
export interface Period {
  since: number | null;
  until: number | null;
}

/** A message that waits for its time. */
export interface Scheduled {
  id: string;
  /** A profile, or a group after `group:`. */
  talk: string;
  text: string;
  /** Unix seconds. */
  at: number;
  repeat?: Repeat;
}

/** How often a planned message leaves again. */
export type Repeat = 'never' | 'daily' | 'weekly';

export interface Folder {
  name: string;
  talks: string[];
}

export interface TrayState {
  /** Closing the window leaves the app running. */
  closeToTray: boolean;
  unread: number;
  tooltip: string;
  /** The entries of the menu, in the language of the interface. */
  open: string;
  quit: string;
}

export interface Shelf {
  /** Above all others, in this order. */
  pinned: string[];
  /** Without notices. */
  muted: string[];
  /** What was begun to write. */
  drafts: Record<string, string>;
  /** Emoji that were used last, the latest first. */
  emoji: string[];
  /** Contacts whose safety number the user has compared. */
  verified: string[];
  /** Lists of conversations that the user has put together. */
  folders: Folder[];
}

/** How much a notice tells to whoever sees the screen. */
export type Notices = 'full' | 'plain' | 'off';

/** Something new while the user looks at something else. Phones show it by themselves. */
export interface Notice {
  /** The conversation, as everywhere else in the interface, or `request:` with an id. */
  talk: string;
  /** Somebody asks to become a contact, or invites into a group. */
  request: boolean;
  group: boolean;
  /** Nothing if the notice must not say from whom. */
  title: string | null;
  author: string | null;
  text: string | null;
  file: string | null;
  missedCall: boolean;
  /** Everything new asks to make no sound. */
  quiet: boolean;
  unread: number;
}

/** What the system lets the app do. */
export interface NoticeAccess {
  allowed: boolean;
  /** The system does not put the app to sleep to save power. */
  awake: boolean;
}

export type Theme = 'system' | 'light' | 'dark';

/** Shapes and colours. Each look has a light and a dark theme. */
export type Look = 'poster' | 'marshmallow';

export interface Backend {
  listen(handler: (event: AppEvent) => void): Promise<void>;
  status(): Promise<Status>;
  createProfile(name: string): Promise<void>;
  network(): Promise<Network>;
  retryNow(): Promise<void>;

  overview(): Promise<Overview>;
  approveRequest(id: string): Promise<void>;
  declineRequest(id: string): Promise<void>;
  forgetFollowed(id: string): Promise<void>;
  renameContact(id: string, name: string): Promise<void>;
  blockContact(id: string): Promise<void>;
  unblockContact(id: string): Promise<void>;
  /** Empties the conversation on this device. The contact keeps theirs. */
  clearChat(id: string): Promise<void>;
  removeContact(id: string): Promise<void>;

  /** Oldest first. */
  messages(contact: string, start: PageStart, limit: number): Promise<Message[]>;
  /** Newest first. */
  search(query: string, contact: string | null, before: number | null, period?: Period): Promise<Found[]>;
  /** Saves the conversation where the user chooses; false if they chose nowhere. */
  exportChat(id: string, name: string, password: string | null): Promise<boolean>;
  /** Opens a file that was saved under a password, and saves what is in it. */
  openExport(password: string): Promise<boolean>;
  /** The names of one's own stickers, the newest first. */
  stickers(): Promise<string[]>;
  /** Keeps a copy of a stored or picked picture as a sticker. */
  addSticker(id: string): Promise<void>;
  removeSticker(name: string): Promise<void>;
  /** Takes a sticker to send it. */
  pickSticker(name: string): Promise<PickedFile>;
  /** The bytes of a stored picture, or of a picked one by its token. */
  pictureContent(id: string): Promise<Uint8Array<ArrayBuffer>>;
  /** Shows this JPEG to the contacts as one's picture, or none if it is empty. */
  setPhoto(jpeg: Uint8Array): Promise<void>;
  /** Shows these words to the contacts about oneself, or nothing. */
  setAbout(about: string): Promise<void>;
  /** Which servers are in use and how the contacts are reached now. */
  networkReport(): Promise<NetworkReport>;
  /** Uses these relays from the next start on, or the usual ones if there are none. */
  setRelays(relays: string): Promise<void>;
  /** Whether to look for contacts in the local network, from the next start on. */
  setLocalDiscovery(on: boolean): Promise<void>;
  /** Takes effect after a restart. */
  setFindMoved(on: boolean): Promise<void>;
  /** The id of the group for saved messages, which is made if there is none. */
  savedMessages(): Promise<string>;
  /** Opens a conversation in a window of its own. Only on computers. */
  openChatWindow(talk: string, title: string): Promise<void>;
  /** A small window above all others for a call, and back. Computers only. */
  setCallMini(on: boolean): Promise<void>;
  /** A stored file as plain text, if it is not too long for that. */
  readText(hash: string): Promise<string>;
  /** Sends the text at this time, if the app runs then. */
  schedule(talk: string, text: string, at: number, repeat: Repeat): Promise<void>;
  /** The next one first. */
  scheduled(): Promise<Scheduled[]>;
  unschedule(id: string): Promise<void>;
  /** What has not reached its recipient yet, newest first. */
  waiting(): Promise<Found[]>;
  send(contact: string, draft: Draft): Promise<void>;
  edit(contact: string, id: string, text: string): Promise<void>;
  remove(contact: string, id: string): Promise<void>;
  react(contact: string, message: MessageRef, reaction: string | null): Promise<void>;
  /** Pins a message for both sides, or takes the pin away. */
  pinMessage(contact: string, message: MessageRef | null): Promise<void>;
  /** The same for a group and all its members. */
  pinInGroup(group: string, id: string | null): Promise<void>;
  /** What is on the board of a group, the lowest layer first. */
  groupBoard(group: string): Promise<Drawn[]>;
  drawOnBoard(group: string, stroke: Stroke): Promise<void>;
  eraseFromBoard(group: string, ids: string[]): Promise<void>;
  /** Only for an administrator. */
  setGroupRules(group: string, rules: NewRules): Promise<void>;
  /** Newest first. */
  groupHistory(group: string): Promise<LogEntry[]>;
  markRead(contact: string, through: number): Promise<void>;

  /** Returns the id of the new group. */
  createGroup(name: string, members: string[]): Promise<string>;
  addToGroup(group: string, contact: string): Promise<void>;
  removeFromGroup(group: string, member: string): Promise<void>;
  setGroupAdmin(group: string, member: string, admin: boolean): Promise<void>;
  renameGroup(group: string, name: string): Promise<void>;
  joinGroup(group: string): Promise<void>;
  /** Declines an invitation as well. */
  leaveGroup(group: string): Promise<void>;
  /** Only after leaving. */
  deleteGroup(group: string): Promise<void>;
  /** Oldest first. */
  /** Only those of `channel`, if one is named. */
  groupMessages(group: string, start: PageStart, limit: number, channel?: string | null): Promise<Message[]>;
  sendToGroup(group: string, draft: Draft): Promise<void>;
  editInGroup(group: string, id: string, text: string): Promise<void>;
  deleteInGroup(group: string, id: string): Promise<void>;
  reactInGroup(group: string, id: string, reaction: string | null): Promise<void>;
  markGroupRead(group: string, through: number): Promise<void>;
  requestGroupFile(group: string, message: string, hash: string): Promise<void>;
  groupRecipients(group: string, id: string): Promise<Recipient[]>;
  groupGaps(group: string): Promise<Gap[]>;
  /** For members who are no contacts. */
  setMemberBlocked(id: string, blocked: boolean): Promise<void>;

  pickFiles(): Promise<PickedFile[]>;
  forgetFiles(tokens: string[]): Promise<void>;
  /** Takes a file of a message, to send it once more. */
  pickStored(hash: string, name: string): Promise<PickedFile>;
  /** Takes what the user has pasted. */
  pasteFile(name: string, content: Uint8Array): Promise<PickedFile>;
  requestFile(contact: string, message: string, hash: string): Promise<void>;
  /** Asks where to put a copy. Returns nothing if the user cancelled. */
  saveFile(hash: string, name: string): Promise<Saved | null>;
  showSaved(token: string): Promise<void>;
  /** Address for `<img>`, `<audio>` or `<video>` of a stored file, or of a picked picture by its token. */
  pictureUrl(id: string): string;

  /** Whether voice messages can be made here. They can be heard everywhere. */
  canRecord(): Promise<boolean>;
  /** Returns once the microphone works. */
  startRecording(): Promise<void>;
  /** Returns the file, which then waits to be sent like a pasted one. */
  finishRecording(name: string): Promise<PickedFile>;
  cancelRecording(): Promise<void>;
  /** A stored voice message by its hash, or a picked one by its token. Nothing if it is none. */
  voice(id: string): Promise<Voice | null>;
  /** Its sound in Ogg, or `plain`, as a WAV file. */
  voiceSound(id: string, plain: boolean): Promise<Uint8Array<ArrayBuffer>>;

  invites(): Promise<Invite[]>;
  createInvite(kind: InviteKind): Promise<Invite>;
  revokeInvite(link: string): Promise<void>;
  readInvite(text: string): Promise<ReadInvite>;
  followInvite(text: string, name: string | null): Promise<void>;
  /** The invite with which the app was opened, once. */
  takeOpenedInvite(): Promise<string | null>;

  /** Offers a picked file to whoever is shown the code, until it is withdrawn. */
  offerFile(token: string): Promise<FileCode>;
  offerState(link: string): Promise<OfferState>;
  /** Takes the code back and forgets the picked file. */
  withdrawFile(link: string, token: string): Promise<void>;
  /** Asks whoever shows a code what their file is. Nothing of it comes yet. */
  askForFile(link: string): Promise<IncomingFile>;
  /** Takes the file that was asked about into the saved messages: their group. */
  takeFile(): Promise<string>;
  leaveFile(): Promise<void>;

  calls(): Promise<Calls>;
  /** The call that is going on. */
  call(): Promise<Call | null>;
  callQuality(id: string): Promise<CallQuality | null>;
  /** Brings a call screen of the system back. */
  showCall(): Promise<void>;
  /** Where the page leaves room for the video of a call, which the system draws. */
  placeVideo(rectangle: Rectangle | null): Promise<void>;
  /** `null` if there is nothing to choose from. */
  callDevices(): Promise<CallDevices | null>;
  chooseCallDevice(kind: CallDeviceKind, id: string | null): Promise<void>;
  startCall(contact: string, video: boolean): Promise<void>;
  acceptCall(id: string, video: boolean): Promise<void>;
  /** Declines, gives up or hangs up, depending on the phase. */
  endCall(id: string): Promise<void>;
  setCallMuted(id: string, muted: boolean): Promise<void>;
  setCallCamera(id: string, camera: boolean): Promise<void>;
  /** Keeps what is heard in the call. The other side is told first. */
  setCallRecording(id: string, on: boolean): Promise<void>;
  /** Newest first. */
  callHistory(before: number | null): Promise<Found[]>;

  backup(): Promise<BackupState>;
  /** It counts only after `confirmPhrase`. */
  newPhrase(): Promise<NewPhrase>;
  forgetPhrase(): Promise<void>;
  /** Takes the words asked for, in their order. */
  confirmPhrase(words: string[]): Promise<void>;
  /** Asks for a folder. Returns `false` if the user cancelled. */
  chooseBackupFolder(): Promise<boolean>;
  /** Returns when the backup is complete. */
  backUp(): Promise<LastBackup>;
  /** Returns the name of the folder, or nothing if the user cancelled. */
  chooseRestoreFolder(): Promise<string | null>;
  findBackup(phrase: string): Promise<FoundBackup>;
  /** Restores what was found. Returns how many files could not be had. */
  restoreBackup(withoutDamaged: boolean): Promise<number>;

  /** The move that is going on, or the last one if it has failed. */
  outgoingMove(): Promise<OutgoingMove | null>;
  /** Fails if the text is no code. Nothing is sent. */
  checkMoveCode(text: string): Promise<void>;
  startMove(text: string): Promise<void>;
  cancelMove(): Promise<void>;
  /** Makes this device the one of the profile again after it was given away. */
  takeBackProfile(): Promise<void>;
  /** Deletes everything here after the profile has moved away. */
  eraseProfile(): Promise<void>;
  /** The profile that this device waits for. */
  arrival(): Promise<Arrival | null>;
  prepareArrival(): Promise<void>;
  /** The code before stops working. */
  moveCode(): Promise<MoveCode>;
  cancelArrival(): Promise<void>;

  shelf(): Promise<Shelf>;
  saveShelf(shelf: Shelf): Promise<void>;
  /** Tells a contact that the user is writing. */
  tellTyping(contact: string): Promise<void>;

  settings(): Promise<Settings>;
  setName(name: string): Promise<void>;
  setDownloadLimit(bytes: number): Promise<void>;
  setPrivacy(privacy: Privacy): Promise<void>;
  /** Opens what the password closes. The panic password wipes it instead. */
  unlock(password: string): Promise<void>;
  /** Hides everything behind the password, if there is one. */
  lock(): Promise<void>;
  /** Sets, changes or removes the password. `current` is needed if there is one. */
  setPassword(current: string | null, next: string | null): Promise<void>;
  setPanicPassword(current: string, panic: string | null): Promise<void>;
  /** The number to compare with a contact. Null until they have proven their second key. */
  safetyNumber(id: string): Promise<string | null>;
  /** `chat` says that the heading of a conversation is below the clock of a phone. */
  setTheme(theme: Theme, look: Look, chat: boolean): Promise<void>;
  /** The icon beside the clock of a computer. */
  tray(state: TrayState): Promise<void>;
  setNotices(notices: Notices): Promise<void>;
  noticeAccess(): Promise<NoticeAccess>;
  /** Opens the page of the system where the user decides. */
  askNoticeAccess(wanted: keyof NoticeAccess): Promise<void>;
  /** Only on a computer. */
  showNotice(title: string, text: string): Promise<void>;
  /** The conversation of a notice that was pressed, once. */
  takeOpenedTalk(): Promise<string | null>;
  /** Opens a web address in the browser. */
  openLink(url: string): Promise<void>;
  /** A phone can pass a text to another app, and it stops apps in the background. */
  isPhone(): boolean;
  shareText(text: string): Promise<void>;
}

export class BackendError extends Error {
  readonly code: ErrorCode;

  constructor(code: ErrorCode) {
    super(code);
    this.code = code;
  }
}
