import { convertFileSrc, invoke, type InvokeArgs, type InvokeOptions } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { type AppEvent, type Backend, BackendError, type ErrorCode } from './types';

async function call<T>(command: string, args?: InvokeArgs, options?: InvokeOptions): Promise<T> {
  try {
    return await invoke<T>(command, args, options);
  } catch (error) {
    // A code from the Rust side is one word. Anything else comes from Tauri.
    const isCode = typeof error === 'string' && /^[a-zA-Z]+$/.test(error);
    throw new BackendError(isCode ? (error as ErrorCode) : 'internal');
  }
}

/** A header holds only simple letters, and a file may have any name. */
const toHex = (text: string) => [...new TextEncoder().encode(text)].map((byte) => byte.toString(16).padStart(2, '0')).join('');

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
  clearChat: (id) => call('clear_chat', { id }),
  waiting: () => call('waiting'),
  readText: (hash) => call('read_text', { hash }),
  setPhoto: (jpeg) => call('set_photo', jpeg),
  setAbout: (about) => call('set_about', { about }),
  networkReport: () => call('network_report'),
  setRelays: (relays) => call('set_relays', { relays }),
  setLocalDiscovery: (on) => call('set_local_discovery', { on }),
  setFindMoved: (on) => call('set_find_moved', { on }),
  openChatWindow: (talk, title) => call('open_chat_window', { talk, title }),
  setCallMini: (on) => call('set_call_mini', { on }),
  savedMessages: () => call('saved_messages'),
  pinMessage: (contact, message) => call('pin_message', { contact, message }),
  pinInGroup: (group, id) => call('pin_in_group', { group, id }),
  setGroupRules: (group, rules) => call('set_group_rules', { group, rules }),
  groupHistory: (group) => call('group_history', { group }),
  stickers: () => call('stickers'),
  addSticker: (id) => call('add_sticker', { id }),
  removeSticker: (name) => call('remove_sticker', { name }),
  pickSticker: (name) => call('pick_sticker', { name }),
  pictureContent: async (id) => new Uint8Array(await call<ArrayBuffer | number[]>('picture_content', { id })),
  schedule: (talk, text, at, repeat) => call('schedule', { talk, text, at, repeat }),
  scheduled: () => call('scheduled'),
  unschedule: (id) => call('unschedule', { id }),
  exportChat: (contact, name, password) => call('export_chat', { contact, name, password }),
  openExport: (password) => call('open_export', { password }),
  removeContact: (id) => call('remove_contact', { id }),

  messages: (contact, start, limit) => call('messages', { contact, start, limit }),
  search: (query, contact, before, period) => call('search', { query, contact, before, ...period }),
  send: (contact, draft) => call('send', { contact, draft }),
  edit: (contact, id, text) => call('edit', { contact, id, text }),
  remove: (contact, id) => call('remove', { contact, id }),
  react: (contact, message, reaction) =>
    call('react', { contact, message: { mine: message.mine, id: message.id }, reaction }),
  markRead: (contact, through) => call('mark_read', { contact, through }),

  createGroup: (name, members) => call('create_group', { name, members }),
  addToGroup: (group, contact) => call('add_to_group', { group, contact }),
  removeFromGroup: (group, member) => call('remove_from_group', { group, member }),
  setGroupAdmin: (group, member, admin) => call('set_group_admin', { group, member, admin }),
  renameGroup: (group, name) => call('rename_group', { group, name }),
  joinGroup: (group) => call('join_group', { group }),
  leaveGroup: (group) => call('leave_group', { group }),
  deleteGroup: (group) => call('delete_group', { group }),
  groupMessages: (group, start, limit, channel) => call('group_messages', { group, channel, start, limit }),
  sendToGroup: (group, draft) => call('send_to_group', { group, draft }),
  editInGroup: (group, id, text) => call('edit_in_group', { group, id, text }),
  deleteInGroup: (group, id) => call('delete_in_group', { group, id }),
  reactInGroup: (group, id, reaction) => call('react_in_group', { group, id, reaction }),
  markGroupRead: (group, through) => call('mark_group_read', { group, through }),
  requestGroupFile: (group, message, hash) => call('request_group_file', { group, message, hash }),
  groupRecipients: (group, id) => call('group_recipients', { group, id }),
  groupGaps: (group) => call('group_gaps', { group }),
  setMemberBlocked: (id, blocked) => call('set_member_blocked', { id, blocked }),

  pickFiles: () => call('pick_files'),
  forgetFiles: (tokens) => call('forget_files', { tokens }),
  pickStored: (hash, name) => call('pick_stored', { hash, name }),
  pasteFile: (name, content) => call('paste_file', content, { headers: { 'x-name': toHex(name) } }),
  requestFile: (contact, message, hash) => call('request_file', { contact, message, hash }),
  saveFile: (hash, name) => call('save_file', { hash, name }),
  showSaved: (token) => call('show_saved', { token }),
  pictureUrl: (id) => convertFileSrc(id, 'picture'),

  canRecord: () => call('can_record'),
  startRecording: () => call('start_recording'),
  finishRecording: (name) => call('finish_recording', { name }),
  cancelRecording: () => call('cancel_recording'),
  voice: (id) => call('voice', { id }),
  // The webview of Apple gets numbers instead of bytes.
  voiceSound: async (id, plain) => new Uint8Array(await call<ArrayBuffer | number[]>('voice_sound', { id, plain })),

  invites: () => call('invites'),
  createInvite: (kind) => call('create_invite', { kind }),
  revokeInvite: (link) => call('revoke_invite', { link }),
  readInvite: (text) => call('read_invite', { text }),
  followInvite: (text, name) => call('follow_invite', { text, name }),
  takeOpenedInvite: () => call('take_opened_invite'),

  calls: () => call('calls'),
  call: () => call('call'),
  callQuality: (id) => call('call_quality', { id }),
  showCall: () => call('show_call'),
  placeVideo: (rectangle) => call('place_video', { rectangle }),
  callDevices: () => call('call_devices'),
  chooseCallDevice: (kind, id) => call('choose_call_device', { kind, id }),
  startCall: (contact, video) => call('start_call', { contact, video }),
  acceptCall: (id, video) => call('accept_call', { id, video }),
  endCall: (id) => call('end_call', { id }),
  setCallMuted: (id, muted) => call('set_call_muted', { id, muted }),
  setCallCamera: (id, camera) => call('set_call_camera', { id, camera }),
  setCallRecording: (id, on) => call('set_call_recording', { id, on }),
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

  shelf: () => call('shelf'),
  saveShelf: (shelf) => call('save_shelf', { shelf }),
  tellTyping: (contact) => call('tell_typing', { contact }),

  settings: () => call('settings'),
  setName: (name) => call('set_name', { name }),
  setDownloadLimit: (bytes) => call('set_download_limit', { bytes }),
  setPrivacy: (privacy) => call('set_privacy', { privacy }),
  unlock: (password) => call('unlock', { password }),
  lock: () => call('lock'),
  setPassword: (current, next) => call('set_password', { current, next }),
  setPanicPassword: (current, panic) => call('set_panic_password', { current, panic }),
  safetyNumber: (id) => call('safety_number', { id }),
  setTheme: (theme, look, chat) => call('set_theme', { theme, look, chat }),
  tray: (state) => call('tray', { state }),
  setNotices: (notices) => call('set_notices', { notices }),
  noticeAccess: () => call('notice_access'),
  askNoticeAccess: (wanted) => call('ask_notice_access', { wanted }),
  showNotice: (title, text) => call('show_notice', { title, text }),
  takeOpenedTalk: () => call('take_opened_talk'),
  openLink: (url) => call('open_link', { url }),
  isPhone: () => /\b(Android|iPhone)\b/.test(navigator.userAgent),
  shareText: (text) => call('share_text', { text }),
};
