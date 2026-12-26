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
  | { phase: 'failed'; code: FailureCode };

/** Codes with which a command can fail. */
export type ErrorCode =
  | FailureCode
  | 'locked'
  | 'stopped'
  | 'invalidName'
  | 'noRelay'
  | 'badInvite'
  | 'inviteTooNew'
  | 'ownInvite'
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
  | 'badMove'
  | 'moveCodeTooNew';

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
 */
export type Calls = 'unavailable' | 'imitated' | 'available';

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
  answeredAt: number | null;
}

export interface CallQuality {
  /** Lines of the picture that this device sends. */
  height: number | null;
  /** Milliseconds there and back. */
  delay: number | null;
}

export interface Person {
  id: string;
  name: string;
  blocked: boolean;
  online: boolean;
  unread: number;
  addedAt: number;
  last: LastMessage | null;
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

export interface Overview {
  people: Person[];
  requests: ContactRequest[];
  followed: Followed[];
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
  reactions: { mine: boolean; reaction: string }[];
  files: MessageFile[];
  /** Set if this is a call and not a message. */
  call: CallRecord | null;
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

export interface Draft {
  text: string;
  files: string[];
  replyTo: MessageRef | null;
}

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

export interface Settings {
  id: string;
  name: string;
  downloadLimit: number;
  version: string;
  publicRelays: boolean;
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
  | { type: 'progress'; contact: string; hash: string; received: number; size: number }
  | { type: 'deviceConflict'; contact: string }
  | { type: 'unreadable'; contact: string }
  | { type: 'storageFailed' }
  | { type: 'network'; network: Network }
  | { type: 'inviteOpened' }
  | { type: 'filesDropped'; files: PickedFile[] }
  | { type: 'call'; call: Call }
  | { type: 'backupProgress'; done: number; total: number }
  | { type: 'move'; state: OutgoingMove | null }
  | { type: 'arrival'; state: Arrival | null };

export type Theme = 'system' | 'light' | 'dark';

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
  removeContact(id: string): Promise<void>;

  /** Oldest first. */
  messages(contact: string, start: PageStart, limit: number): Promise<Message[]>;
  /** Newest first. */
  search(query: string, contact: string | null, before: number | null): Promise<Found[]>;
  send(contact: string, draft: Draft): Promise<void>;
  edit(contact: string, id: string, text: string): Promise<void>;
  remove(contact: string, id: string): Promise<void>;
  react(contact: string, message: MessageRef, reaction: string | null): Promise<void>;
  markRead(contact: string, through: number): Promise<void>;

  pickFiles(): Promise<PickedFile[]>;
  forgetFiles(tokens: string[]): Promise<void>;
  requestFile(contact: string, message: string, hash: string): Promise<void>;
  /** Asks where to put a copy. Returns nothing if the user cancelled. */
  saveFile(hash: string, name: string): Promise<Saved | null>;
  showSaved(token: string): Promise<void>;
  /** Address of a stored picture for `<img>`. */
  pictureUrl(hash: string): string;

  invites(): Promise<Invite[]>;
  createInvite(kind: InviteKind): Promise<Invite>;
  revokeInvite(link: string): Promise<void>;
  readInvite(text: string): Promise<ReadInvite>;
  followInvite(text: string, name: string | null): Promise<void>;
  /** The invite with which the app was opened, once. */
  takeOpenedInvite(): Promise<string | null>;

  calls(): Promise<Calls>;
  /** The call that is going on. */
  call(): Promise<Call | null>;
  callQuality(id: string): Promise<CallQuality | null>;
  startCall(contact: string, video: boolean): Promise<void>;
  acceptCall(id: string, video: boolean): Promise<void>;
  /** Declines, gives up or hangs up, depending on the phase. */
  endCall(id: string): Promise<void>;
  setCallMuted(id: string, muted: boolean): Promise<void>;
  setCallCamera(id: string, camera: boolean): Promise<void>;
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

  settings(): Promise<Settings>;
  setName(name: string): Promise<void>;
  setDownloadLimit(bytes: number): Promise<void>;
  setTheme(theme: Theme): Promise<void>;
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
