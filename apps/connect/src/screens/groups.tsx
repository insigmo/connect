// Groups: the invitation, a new group, its conversation and its members.

import { useEffect, useMemo, useRef, useState } from 'preact/hooks';
import type { Gap, Group, LastInGroup, Member, Message, Person, Recipient } from '../backend/types';
import { fingerprint, listTime, nowSeconds, plain } from '../format';
import { summary } from '../poll';
import { t } from '../i18n';
import { hasKeyboard } from '../platform';
import { inOrder } from '../shelf';
import { useStore, useValue } from '../store';
import { authorName, groupKey, talkIn } from '../talk';
import { MenuItem } from '../menu';
import { Confirm, Dialog, Face, Icon, IconButton, PageHead } from '../ui';
import { ChatRow, Preview, State } from './people';
import { asNew, LogDialog, RulesBox } from './rules';
import { NameField } from './person';
import { NAME_LENGTH } from './start';
import { Thread } from './thread';

/** The Rust side has the last word about it. */
const MAX_MEMBERS = 50;

/** Whom the user can invite. */
const useKnown = () => {
  const people = useValue((state) => state.overview?.people) ?? [];
  return inOrder(people.filter((person) => !person.blocked), []);
};

export const groupName = (group: Group) => (group.saved ? t.saved.title : plain(group.name ?? '') || t.group.unnamed);

const useGroup = (id: string) => useValue((state) => state.overview?.groups.find((entry) => entry.id === id));

const useLocked = () => useValue((state) => state.status.phase === 'ready' && state.status.locked);

/** Closes the page when the group is gone. */
function useOpenGroup(id: string): Group | undefined {
  const store = useStore();
  const group = useGroup(id);
  useEffect(() => {
    if (!group) store.closePages();
  }, [!group]);
  return group;
}

function lastText(last: LastInGroup | null, isAlone: boolean): string {
  if (!last) return t.people.noMessages;
  // Alone it is clear who wrote.
  const who = isAlone ? '' : last.mine ? t.people.you : `${authorName(last.author)}: `;
  if (last.hidden) return t.group.hidden;
  if (last.deleted) return t.people.deleted;
  return who + plain(summary(last.text) || (last.fileName ? t.people.file(last.fileName) : ''));
}

export function GroupCard({ group }: { group: Group }) {
  const store = useStore();
  const isOpen = useValue((state) => state.pages[0]?.kind === 'group' && state.pages[0].group === group.id);
  const { id, last, unread, standing } = group;
  const talk = useMemo(() => talkIn(store.backend, id), [id]);
  const name = groupName(group);
  return (
    <ChatRow
      name={name}
      isOpen={isOpen}
      unread={unread}
      talk={talk}
      menu={
        group.saved ? null : (
          <MenuItem icon="people" onClick={() => store.open({ kind: 'groupInfo', group: id })}>
            {t.group.title}
          </MenuItem>
        )
      }
    >
      <div class="avatar">
        <Face id={id} name={name} />
      </div>
      <div class="body">
        <h2>
          <Icon name={group.saved ? 'bookmark' : 'people'} />
          <button
            type="button"
            class="cover"
            aria-current={isOpen ? 'true' : undefined}
            onClick={() => store.open({ kind: 'group', group: id })}
          >
            <bdi>{name}</bdi>
          </button>
          {!group.saved && <span class="vh">{t.group.count(group.members.length)}</span>}
        </h2>
        <span class="when">{last && <time>{listTime(last.at, nowSeconds())}</time>}</span>
        <Preview talk={talk.key} unread={unread}>{standing === 'gone' ? t.group.gone : lastText(last, group.saved)}</Preview>
        <State talk={talk.key} unread={unread} />
      </div>
    </ChatRow>
  );
}

export const InvitationRow = ({ group, onOpen }: { group: Group; onOpen: () => void }) => (
  <li class="asked">
    <button type="button" class="req new" onClick={onOpen}>
      <span>
        <strong>
          <bdi>{groupName(group)}</bdi>
        </strong>{' '}
        {t.group.invites}
      </span>
      <Icon name="next" />
    </button>
  </li>
);

export function InvitationDialog({ group, onClose }: { group: Group; onClose: () => void }) {
  const store = useStore();
  const name = groupName(group);
  const run = async (command: Promise<void>) => {
    if (await store.attempt(command)) onClose();
  };
  return (
    <Dialog title={t.group.invitationTitle(name)} onClose={onClose}>
      <p>{t.group.invitedBy(group.invitedBy.map(authorName).join(', '))}</p>
      <MemberNames group={group} />
      <p>{t.group.joinEffect}</p>
      <div class="two">
        <button type="button" class="big quiet" onClick={() => void run(store.backend.leaveGroup(group.id))}>
          {t.group.decline}
        </button>
        <button type="button" class="big go" onClick={() => void run(store.backend.joinGroup(group.id))}>
          {t.group.join}
        </button>
      </div>
    </Dialog>
  );
}

function MemberNames({ group }: { group: Group }) {
  const others = group.members.filter((member) => !member.mine);
  return (
    <p>
      {t.group.members}: <bdi>{others.map(authorName).join(', ')}</bdi>
    </p>
  );
}

interface ChooserProps {
  people: Person[];
  chosen: string[];
  onChange: (chosen: string[]) => void;
}

const Chooser = ({ people, chosen, onChange }: ChooserProps) => (
  <ul class="choose">
    {people.map(({ id, name }) => (
      <li key={id}>
        <label>
          <input
            type="checkbox"
            checked={chosen.includes(id)}
            onChange={(event) =>
              onChange(event.currentTarget.checked ? [...chosen, id] : chosen.filter((entry) => entry !== id))
            }
          />
          <Face id={id} name={plain(name)} />
          <span>
            <bdi>{plain(name)}</bdi>
          </span>
        </label>
      </li>
    ))}
  </ul>
);

export function NewGroupPage() {
  const store = useStore();
  const people = useKnown();
  const [name, setName] = useState('');
  const [chosen, setChosen] = useState<string[]>([]);
  const [isRunning, setRunning] = useState(false);
  const isFull = chosen.length >= MAX_MEMBERS;
  const canCreate = name.trim() !== '' && chosen.length > 0 && !isFull && !isRunning;
  const create = async () => {
    if (!canCreate) return;
    setRunning(true);
    await store.attempt(
      store.backend.createGroup(name.trim(), chosen).then(async (group) => {
        await store.refresh();
        store.open({ kind: 'group', group });
      }),
    );
    setRunning(false);
  };
  return (
    <>
      <PageHead title={t.group.create} />
      <div class="scroll">
        <form
          class="pad"
          onSubmit={(event) => {
            event.preventDefault();
            void create();
          }}
        >
          <label>
            <span>{t.group.name}</span>
            <input
              type="text"
              class="field"
              maxLength={NAME_LENGTH}
              autocomplete="off"
              value={name}
              onInput={(event) => setName(event.currentTarget.value)}
            />
          </label>
          <section class="box">
            <h2>{t.group.whom}</h2>
            {people.length === 0 ? (
              <p class="hint">{t.group.nobody}</p>
            ) : (
              <Chooser people={people} chosen={chosen} onChange={setChosen} />
            )}
          </section>
          <p class="hint">{isFull ? t.group.full : t.group.createText}</p>
          <button type="submit" class="big go" disabled={!canCreate}>
            {t.group.createNow}
          </button>
        </form>
      </div>
    </>
  );
}

export function GroupChat({ group: id, at }: { group: string; at?: number | undefined }) {
  const store = useStore();
  const group = useOpenGroup(id);
  const isLocked = useLocked();
  const [picked, setPicked] = useState<string | null>(null);
  // A channel that the rules no longer have is not shown on its own.
  const channel = picked !== null && group?.rules.channels.includes(picked) ? picked : null;
  const talk = useMemo(() => talkIn(store.backend, id, channel), [id, channel]);
  const [shown, setShown] = useState<Message | null>(null);
  if (!group) return null;
  const name = groupName(group);
  const hasNobody = group.members.every((member) => member.mine);
  let stopped = null;
  if (isLocked) stopped = t.chat.locked;
  else if (group.standing === 'gone') stopped = t.group.goneText;
  else if (group.standing === 'invited') stopped = t.group.notJoined;
  return (
    <>
      <Thread
        key={channel ?? ''}
        talk={talk}
        name={name}
        isOnline={false}
        unread={channel ? 0 : group.unread}
        at={channel ? undefined : at}
        head={
          <>
            <Head group={group} />
            {group.rules.channels.length > 0 && <ChannelTabs channels={group.rules.channels} chosen={channel} onChoose={setPicked} />}
          </>
        }
        pinned={channel ? null : group.pinned}
        first={group.saved ? t.saved.first : plain(group.rules.welcome) || t.group.first}
        note={() => (hasNobody && !group.saved ? t.group.alone : null)}
        canRead={!isLocked}
        stopped={
          stopped && (
            <div class="stopped">
              <p>{stopped}</p>
            </div>
          )
        }
        onRecipients={setShown}
      />
      {shown && <RecipientsDialog group={id} message={shown.id} onClose={() => setShown(null)} />}
    </>
  );
}

function ChannelTabs({ channels, chosen, onChoose }: { channels: string[]; chosen: string | null; onChoose: (channel: string | null) => void }) {
  const list = useRef<HTMLDivElement>(null);
  const all = [null, ...channels];
  const move = (event: KeyboardEvent) => {
    const step = { ArrowRight: 1, ArrowLeft: -1 }[event.key];
    if (!step) return;
    event.preventDefault();
    const next = (all.indexOf(chosen) + step + all.length) % all.length;
    onChoose(all[next]!);
    list.current?.querySelectorAll('button')[next]?.focus();
  };
  return (
    <div class="seg channels" role="tablist" aria-label={t.rules.channelTabs} ref={list} onKeyDown={move}>
      {all.map((one) => (
        <button key={one ?? ''} type="button" role="tab" aria-selected={one === chosen} tabIndex={one === chosen ? 0 : -1} onClick={() => onChoose(one)}>
          <bdi>{one === null ? t.rules.everything : plain(one)}</bdi>
        </button>
      ))}
    </div>
  );
}

function Head({ group }: { group: Group }) {
  const store = useStore();
  const heading = useRef<HTMLHeadingElement>(null);
  const name = groupName(group);
  useEffect(() => {
    if (!hasKeyboard()) heading.current?.focus({ preventScroll: true });
  }, [group.id]);
  return (
    <div class="chead">
      {store.solo === null && <IconButton icon="back" class="plain back" label={t.common.back} onClick={() => store.back()} />}
      <div class="whom">
        <Face id={group.id} name={name} />
        <div class="who">
          <h1 ref={heading} tabIndex={-1}>
            {store.solo === null && !group.saved ? (
              <button
                type="button"
                title={t.group.about(name)}
                onClick={() => store.push({ kind: 'groupInfo', group: group.id })}
              >
                <bdi>{name}</bdi>
              </button>
            ) : (
              <bdi>{name}</bdi>
            )}
          </h1>
          <p>{group.saved ? t.saved.text : group.standing === 'gone' ? t.group.gone : t.group.count(group.members.length)}</p>
        </div>
      </div>
      {group.standing !== 'invited' && (
        <IconButton icon="board" class="plain" label={t.board.title} onClick={() => store.push({ kind: 'board', group: group.id })} />
      )}
      {/* Without a page about the group, its files are reached from here. */}
      {group.saved && store.solo === null && (
        <IconButton icon="file" class="plain" label={t.media.title} onClick={() => store.push({ kind: 'media', talk: groupKey(group.id) })} />
      )}
      {store.solo === null && !group.saved && (
        <IconButton
          icon="people"
          label={t.group.membersOf(name)}
          onClick={() => store.push({ kind: 'groupInfo', group: group.id })}
        />
      )}
    </div>
  );
}

function RecipientsDialog({ group, message, onClose }: { group: string; message: string; onClose: () => void }) {
  const store = useStore();
  const [recipients, setRecipients] = useState<Recipient[] | null>(null);
  useEffect(() => {
    const read = () => void store.attempt(store.backend.groupRecipients(group, message).then(setRecipients));
    read();
    return store.onConversation((changed) => changed === talkIn(store.backend, group).key && read());
  }, [group, message]);
  const part = (received: boolean) => (recipients ?? []).filter((entry) => entry.received === received);
  const list = (title: string, entries: Recipient[]) =>
    entries.length > 0 && (
      <section>
        <h3>{title}</h3>
        <ul class="names">
          {entries.map((entry) => (
            <li key={entry.id}>
              <Face id={entry.id} name={authorName(entry)} />
              <bdi>{authorName(entry)}</bdi>
            </li>
          ))}
        </ul>
      </section>
    );
  return (
    <Dialog title={t.group.recipients} onClose={onClose}>
      {recipients?.length === 0 && <p>{t.group.alone}</p>}
      {list(t.group.notReceived, part(false))}
      {list(t.group.hasReceived, part(true))}
      {part(false).length > 0 && <p class="hint">{t.group.recipientsText}</p>}
    </Dialog>
  );
}

export function GroupPage({ group: id }: { group: string }) {
  const store = useStore();
  const { backend } = store;
  const group = useOpenGroup(id);
  const isLocked = useLocked();
  const [opened, setOpened] = useState<string | null>(null);
  const [asked, setAsked] = useState<'leave' | 'delete' | 'add' | 'log' | null>(null);
  const [gaps, setGaps] = useState<Gap[]>([]);
  useEffect(() => {
    void backend.groupGaps(id).then(setGaps, () => {});
  }, [group]);
  if (!group) return null;
  const name = groupName(group);
  const canManage = !isLocked && (group.role === 'creator' || group.role === 'admin');
  const member = group.members.find((entry) => entry.id === opened);
  const close = () => setAsked(null);
  const rename = async (newName: string) => {
    if (await store.attempt(backend.renameGroup(id, newName))) store.toast(t.group.renamed);
  };
  return (
    <>
      <PageHead title={t.group.title} />
      <div class="scroll">
        <div class="pad">
          <div class="who large">
            <Face id={id} name={name} />
            <div>
              <h2>
                <bdi>{name}</bdi>
              </h2>
              <p class="meta">{group.standing === 'gone' ? t.group.gone : t.group.count(group.members.length)}</p>
            </div>
          </div>
          {!store.backend.isPhone() && (
            <button type="button" class="big quiet" onClick={() => void store.popOut(groupKey(id), name)}>
              {t.chat.popOut}
            </button>
          )}
          <button type="button" class="big quiet" onClick={() => store.push({ kind: 'media', talk: groupKey(id) })}>
            {t.media.title}
          </button>
          {canManage && <NameField label={t.group.name} name={group.name ?? ''} onSave={rename} />}
          <section class="box">
            <h2>{t.group.members}</h2>
            <ul class="members">
              {byRank(group.members).map((entry) => (
                <MemberRow key={entry.id} member={entry} onOpen={() => setOpened(entry.id)} />
              ))}
            </ul>
            {canManage && (
              <button type="button" class="big quiet" onClick={() => setAsked('add')}>
                {t.group.add}
              </button>
            )}
            <p class="hint">{t.group.privacy}</p>
          </section>
          {gaps.length > 0 && (
            <section class="box">
              <h2>{t.group.missing}</h2>
              <ul>
                {gaps.map((gap) => (
                  <li key={gap.id}>{t.group.missingFrom(authorName(gap), gap.count)}</li>
                ))}
              </ul>
              <p class="hint">{t.group.missingText}</p>
            </section>
          )}
          {!group.saved && group.standing === 'joined' && <RulesBox group={group} canManage={canManage} />}
          {!group.saved && (
            <button type="button" class="big quiet" onClick={() => setAsked('log')}>
              {t.log.title}
            </button>
          )}
          {!isLocked && group.standing === 'joined' && (
            <button type="button" class="big quiet" onClick={() => setAsked('leave')}>
              {t.group.leave}
            </button>
          )}
          {!isLocked && group.standing === 'gone' && (
            <button type="button" class="big quiet" onClick={() => setAsked('delete')}>
              {t.group.remove}
            </button>
          )}
        </div>
      </div>
      {asked === 'leave' && (
        <Confirm
          title={t.group.leaveTitle(name)}
          text={group.role === 'creator' ? t.group.leaveCreatorText : t.group.leaveText}
          action={t.group.leave}
          onConfirm={() => void store.attempt(backend.leaveGroup(id))}
          onClose={close}
        />
      )}
      {asked === 'delete' && (
        <Confirm
          title={t.group.removeTitle(name)}
          text={t.group.removeText}
          action={t.group.remove}
          onConfirm={() => void store.attempt(backend.deleteGroup(id).then(() => store.forgetTalk(groupKey(id))))}
          onClose={close}
        />
      )}
      {asked === 'add' && <AddDialog group={group} onClose={close} />}
      {asked === 'log' && <LogDialog group={group} onClose={close} />}
      {member && <MemberDialog group={group} member={member} isLocked={isLocked} onClose={() => setOpened(null)} />}
    </>
  );
}

const RANKS = { creator: 0, admin: 1, member: 2 };

/** The creator and the administrators first, then by name. */
const byRank = (members: Member[]) =>
  [...members].sort((a, b) => RANKS[a.role] - RANKS[b.role] || authorName(a).localeCompare(authorName(b), t.locale));

/** Everything about a member that differs from the ordinary. */
function memberNotes(member: Member): string {
  const { role, joined, waiting, blocked, contact, split, mine } = member;
  const notes = [
    role !== 'member' && t.group.roles[role],
    waiting ? t.group.noRoom : !joined && t.group.notYet,
    !mine && !contact && t.group.stranger,
    blocked && t.group.blocked,
    split && t.group.split,
  ];
  return notes.filter(Boolean).join(', ');
}

const MemberRow = ({ member, onOpen }: { member: Member; onOpen: () => void }) => {
  const notes = memberNotes(member);
  const name = member.mine ? t.chat.me : authorName(member);
  return (
    <li>
      <button type="button" class="req" disabled={member.mine} onClick={onOpen}>
        <Face id={member.id} name={authorName(member)} />
        <span>
          <strong>
            <bdi>{name}</bdi>
          </strong>
          {notes && <small> {notes}</small>}
        </span>
        {!member.mine && <Icon name="next" />}
      </button>
    </li>
  );
};

interface MemberDialogProps {
  group: Group;
  member: Member;
  isLocked: boolean;
  onClose: () => void;
}

function MemberDialog({ group, member, isLocked, onClose }: MemberDialogProps) {
  const store = useStore();
  const { backend } = store;
  const [asked, setAsked] = useState<'remove' | 'ban' | 'block' | null>(null);
  const { id } = member;
  const name = authorName(member);
  const isCreator = group.role === 'creator';
  const canRemove = isCreator || (group.role === 'admin' && member.role === 'member');
  const run = (command: Promise<void>) => {
    onClose();
    void store.attempt(command);
  };
  if (asked === 'remove') {
    return (
      <Confirm
        title={t.group.expelTitle(name)}
        text={t.group.expelText}
        action={t.group.expel}
        onConfirm={() => void store.attempt(backend.removeFromGroup(group.id, id))}
        onClose={onClose}
      />
    );
  }
  if (asked === 'ban') {
    const ban = async () => {
      const rules = asNew(group);
      await backend.setGroupRules(group.id, { ...rules, banned: [...rules.banned, id] });
      await backend.removeFromGroup(group.id, id);
    };
    return (
      <Confirm
        title={t.group.expelTitle(name)}
        text={t.rules.banText}
        action={t.rules.ban}
        onConfirm={() => void store.attempt(ban())}
        onClose={onClose}
      />
    );
  }
  if (asked === 'block') {
    return (
      <Confirm
        title={t.person.blockTitle(name)}
        text={t.group.blockText}
        action={t.person.block}
        onConfirm={() => void store.attempt(backend.setMemberBlocked(id, true))}
        onClose={onClose}
      />
    );
  }
  const notes = memberNotes(member);
  return (
    <Dialog title={<bdi>{name}</bdi>} onClose={onClose}>
      <div class="who">
        <Face id={id} name={name} />
        <div>
          {notes && <p>{notes}</p>}
          <p class="print">{fingerprint(id)}</p>
        </div>
      </div>
      {!member.contact && <p class="hint">{t.group.strangerText}</p>}
      {member.split && <p class="hint">{t.group.splitText}</p>}
      {member.contact && !member.blocked && (
        <button
          type="button"
          class="big quiet"
          onClick={() => {
            onClose();
            store.open({ kind: 'chat', contact: id });
          }}
        >
          {t.group.write}
        </button>
      )}
      {!isLocked && isCreator && !member.waiting && member.role !== 'creator' && (
        <button
          type="button"
          class="big quiet"
          onClick={() => run(backend.setGroupAdmin(group.id, id, member.role !== 'admin'))}
        >
          {member.role === 'admin' ? t.group.dismiss : t.group.appoint}
        </button>
      )}
      {!isLocked && canRemove && (
        <button type="button" class="big quiet" onClick={() => setAsked('remove')}>
          {t.group.expel}
        </button>
      )}
      {!isLocked && canRemove && (
        <button type="button" class="big quiet" onClick={() => setAsked('ban')}>
          {t.rules.ban}
        </button>
      )}
      {!isLocked && !member.contact && (
        <button
          type="button"
          class="big quiet"
          onClick={() => (member.blocked ? run(backend.setMemberBlocked(id, false)) : setAsked('block'))}
        >
          {member.blocked ? t.person.unblock : t.person.block}
        </button>
      )}
    </Dialog>
  );
}

function AddDialog({ group, onClose }: { group: Group; onClose: () => void }) {
  const store = useStore();
  const [chosen, setChosen] = useState<string[]>([]);
  const isMember = (id: string) => group.members.some((member) => member.id === id);
  const people = useKnown().filter((person) => !isMember(person.id));
  const isTooMany = group.members.length + chosen.length > MAX_MEMBERS;
  const add = async () => {
    onClose();
    for (const id of chosen) {
      if (!(await store.attempt(store.backend.addToGroup(group.id, id)))) return;
    }
  };
  return (
    <Dialog title={t.group.add} onClose={onClose}>
      {people.length === 0 ? (
        <p>{t.group.nobodyLeft}</p>
      ) : (
        <Chooser people={people} chosen={chosen} onChange={setChosen} />
      )}
      <p class="hint">{isTooMany ? t.group.full : t.group.addText}</p>
      <button type="button" class="big go" disabled={chosen.length === 0 || isTooMany} onClick={() => void add()}>
        {t.group.addChosen}
      </button>
    </Dialog>
  );
}
