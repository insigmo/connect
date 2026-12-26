import { convertFileSrc, invoke, type InvokeArgs } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { type AppEvent, type Backend, BackendError, type ErrorCode } from './types';

async function call<T>(command: string, args?: InvokeArgs): Promise<T> {
  try {
    return await invoke<T>(command, args);
  } catch (error) {
    // A code from the Rust side is one word. Anything else comes from Tauri.
    const isCode = typeof error === 'string' && /^[a-zA-Z]+$/.test(error);
    throw new BackendError(isCode ? (error as ErrorCode) : 'internal');
  }
}

export const backend: Backend = {
  async listen(handler) {
    await listen<AppEvent>('connect', (event) => handler(event.payload));
  },
  status: () => call('status'),
  createProfile: (name) => call('create_profile', { name }),
  network: () => call('network'),
  retryNow: () => call('retry_now'),

  overview: () => call('overview'),
  approveRequest: (id) => call('approve_request', { id }),
  declineRequest: (id) => call('decline_request', { id }),
  forgetFollowed: (id) => call('forget_followed', { id }),
  renameContact: (id, name) => call('rename_contact', { id, name }),
  blockContact: (id) => call('block_contact', { id }),
  unblockContact: (id) => call('unblock_contact', { id }),
  removeContact: (id) => call('remove_contact', { id }),

  messages: (contact, start, limit) => call('messages', { contact, start, limit }),
  search: (query, contact, before) => call('search', { query, contact, before }),
  send: (contact, draft) => call('send', { contact, draft }),
  edit: (contact, id, text) => call('edit', { contact, id, text }),
  remove: (contact, id) => call('remove', { contact, id }),
  react: (contact, message, reaction) =>
    call('react', { contact, message: { mine: message.mine, id: message.id }, reaction }),
  markRead: (contact, through) => call('mark_read', { contact, through }),

  pickFiles: () => call('pick_files'),
  forgetFiles: (tokens) => call('forget_files', { tokens }),
  requestFile: (contact, message, hash) => call('request_file', { contact, message, hash }),
  saveFile: (hash, name) => call('save_file', { hash, name }),
  showSaved: (token) => call('show_saved', { token }),
  pictureUrl: (hash) => convertFileSrc(hash, 'picture'),

  invites: () => call('invites'),
  createInvite: (kind) => call('create_invite', { kind }),
  revokeInvite: (link) => call('revoke_invite', { link }),
  readInvite: (text) => call('read_invite', { text }),
  followInvite: (text, name) => call('follow_invite', { text, name }),
  takeOpenedInvite: () => call('take_opened_invite'),

  calls: () => call('calls'),
  call: () => call('call'),
  callQuality: (id) => call('call_quality', { id }),
  startCall: (contact, video) => call('start_call', { contact, video }),
  acceptCall: (id, video) => call('accept_call', { id, video }),
  endCall: (id) => call('end_call', { id }),
  setCallMuted: (id, muted) => call('set_call_muted', { id, muted }),
  setCallCamera: (id, camera) => call('set_call_camera', { id, camera }),
  callHistory: (before) => call('call_history', { before }),

  backup: () => call('backup'),
  newPhrase: () => call('new_phrase'),
  forgetPhrase: () => call('forget_phrase'),
  confirmPhrase: (words) => call('confirm_phrase', { words }),
  chooseBackupFolder: () => call('choose_backup_folder'),
  backUp: () => call('back_up'),
  chooseRestoreFolder: () => call('choose_restore_folder'),
  findBackup: (phrase) => call('find_backup', { phrase }),
  restoreBackup: (withoutDamaged) => call('restore_backup', { withoutDamaged }),

  outgoingMove: () => call('outgoing_move'),
  checkMoveCode: (text) => call('check_move_code', { text }),
  startMove: (text) => call('start_move', { text }),
  cancelMove: () => call('cancel_move'),
  takeBackProfile: () => call('take_back_profile'),
  eraseProfile: () => call('erase_profile'),
  arrival: () => call('arrival'),
  prepareArrival: () => call('prepare_arrival'),
  moveCode: () => call('move_code'),
  cancelArrival: () => call('cancel_arrival'),

  settings: () => call('settings'),
  setName: (name) => call('set_name', { name }),
  setDownloadLimit: (bytes) => call('set_download_limit', { bytes }),
  setTheme: (theme) => call('set_theme', { theme }),
  openLink: (url) => call('open_link', { url }),
  isPhone: () => /\b(Android|iPhone)\b/.test(navigator.userAgent),
  shareText: (text) => call('share_text', { text }),
};
