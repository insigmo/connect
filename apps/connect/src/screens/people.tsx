import type { ComponentChildren } from 'preact';
import { useMemo, useState } from 'preact/hooks';
import type { ContactRequest, Followed, LastMessage, Person } from '../backend/types';
import { t } from '../i18n';
import { unstyled } from '../links';
import { summary } from '../poll';
import { dateAndTime, fingerprint, listTime, nowSeconds, plain } from '../format';
import { useHold } from '../hold';
import { Menu, MenuItem, type Point, pointOf } from '../menu';
import { conversations, type Entry, inView, isGroup, pageOf, type View } from '../shelf';
import { useStore, useValue } from '../store';
import { type Talk, talkWith } from '../talk';
import { callText } from './call';
import { FolderRow, FoldersDialog } from './folders';
import { GroupCard, groupName, InvitationDialog, InvitationRow } from './groups';
import { Messages, useSearch } from './search';
import { DeliveryMark, Dialog, Face, Icon, IconButton, Name, Unread } from '../ui';

export function lastText(last: LastMessage | null): string {
  if (!last) return t.people.noMessages;
  if (last.call) return callText(last.call, last.mine);
  if (last.deleted) return t.people.deleted;
  const text = unstyled(summary(last.text)) || (last.fileName ? t.people.file(last.fileName) : '');
  return (last.mine ? t.people.you : '') + plain(text);
}

/** Says once after an update that there is something to read. */
function News() {
  const store = useStore();
  const hasNews = useValue((state) => state.hasNews);
  if (!hasNews) return null;
  return (
    <div class="news-card">
      <button type="button" class="link" onClick={() => store.open({ kind: 'settings', section: 'about' })}>
        {t.news.card}
      </button>
      <IconButton icon="close" label={t.news.hide} onClick={() => store.sawNews()} />
    </div>
  );
}

export function PeoplePage() {
  const store = useStore();
  const overview = useValue((state) => state.overview);
  const query = useValue((state) => state.query);
  const pinned = useValue((state) => state.shelf.pinned);
  const [opened, setOpened] = useState<string | null>(null);
  const folders = useValue((state) => state.shelf.folders);
  const [chosen, setView] = useState<View>('all');
  if (!overview) return null;
  // A folder that was removed leaves everything.
  const view = chosen.startsWith('folder:') && !folders.some((folder) => `folder:${folder.name}` === chosen) ? 'all' : chosen;
  const chats = conversations(overview, pinned);
  const { requests, followed } = overview;
  const invitations = overview.groups.filter((group) => group.standing === 'invited');
  const isEmpty = chats.length + requests.length + followed.length + invitations.length === 0;
  const invitation = invitations.find((entry) => entry.id === opened);
  // Read again on every change, so that the dialog follows the state.
  const request = requests.find((entry) => entry.id === opened);
  const invite = followed.find((entry) => entry.id === opened);
  const close = () => setOpened(null);

  const wanted = query.trim().toLocaleLowerCase(t.locale);
  const fits = (name: string) => plain(name).toLocaleLowerCase(t.locale).includes(wanted);
  const waiting = [...requests.filter((entry) => entry.approved), ...followed];
  const found = wanted ? chats.filter((entry) => fits(isGroup(entry) ? groupName(entry) : entry.name)) : chats;
  const cards = (entries: Entry[]) =>
    entries.map((entry) => (isGroup(entry) ? <GroupCard key={entry.id} group={entry} /> : <Card key={entry.id} person={entry} />));

  return (
    <>
      <div class="head">
        <h1>{t.people.title}</h1>
        <IconButton icon="edit" class="add" label={t.people.newChat} onClick={() => store.open({ kind: 'newChat' })} />
        {!isEmpty && (
          <SearchField
            label={t.people.search}
            value={query}
            onChange={(value) => store.set({ query: value })}
            onEnter={() => {
              const [first] = found;
              if (!wanted || !first) return;
              store.open(pageOf(first));
              store.set({ query: '' });
            }}
          />
        )}
      </div>
      {isEmpty ? (
        <div class="empty">
          <Icon name="chats" />
          <h2>{t.people.empty}</h2>
          <p>{t.people.emptyText}</p>
          <button type="button" class="big go" onClick={() => store.open({ kind: 'share' })}>
            {t.people.showContact}
          </button>
          <button type="button" class="big quiet" onClick={() => store.open({ kind: 'add', link: '' })}>
            {t.people.haveInvite}
          </button>
        </div>
      ) : wanted ? (
        <Results chats={cards(found)} query={query} />
      ) : (
        <>
          <News />
          <FolderRow view={view} onView={setView} />
          {view !== 'all' && inView(chats, view, folders).length === 0 && (
            <p class="hint views-empty">{view === 'online' ? t.folders.nobody : t.folders.empty}</p>
          )}
          <ul class="list">
            {view !== 'all' && cards(inView(chats, view, folders))}
            {/* New requests need an answer, so they are not left below a long list. */}
            {view === 'all' && requests.filter((entry) => !entry.approved).map((entry) => (
              <RequestRow key={entry.id} request={entry} onOpen={() => setOpened(entry.id)} />
            ))}
            {view === 'all' && invitations.map((group) => (
              <InvitationRow key={group.id} group={group} onOpen={() => setOpened(group.id)} />
            ))}
            {view === 'all' && cards(chats)}
            {view === 'all' && waiting.length > 0 && (
              <li>
                {/* Nothing can be done about them now, so they stay out of the way. */}
                <details class="waiting-list" open={chats.length === 0}>
                  <summary>
                    {t.people.waiting(waiting.length)}
                    <Icon name="down" />
                  </summary>
                  <ul>
                    {requests.filter((entry) => entry.approved).map((entry) => (
                      <RequestRow key={entry.id} request={entry} onOpen={() => setOpened(entry.id)} />
                    ))}
                    {followed.map((entry) => (
                      <FollowedRow key={entry.id} followed={entry} onOpen={() => setOpened(entry.id)} />
                    ))}
                  </ul>
                </details>
              </li>
            )}
          </ul>
        </>
      )}
      {invitation && <InvitationDialog group={invitation} onClose={close} />}
      {request && <RequestDialog request={request} onClose={close} />}
      {!request && invite && <FollowedDialog followed={invite} onClose={close} />}
    </>
  );
}

interface SearchFieldProps {
  label: string;
  value: string;
  onChange: (value: string) => void;
  onEnter?: () => void;
}

export const SearchField = ({ label, value, onChange, onEnter }: SearchFieldProps) => (
  <div class="finder">
    <Icon name="search" />
    <input
      type="search"
      class="field"
      autocomplete="off"
      enterkeyhint="search"
      placeholder={t.people.searchShort}
      aria-label={label}
      value={value}
      onInput={(event) => onChange(event.currentTarget.value)}
      onKeyDown={(event) => {
        if (event.key === 'Enter') onEnter?.();
      }}
    />
    {value && <IconButton icon="close" label={t.people.clearSearch} onClick={() => onChange('')} />}
  </div>
);

/** Conversations by their name first, then messages by their text. */
function Results({ chats, query }: { chats: ComponentChildren[]; query: string }) {
  const search = useSearch(query, null);
  return (
    <div class="results">
      {chats.length > 0 && (
        <section>
          <h2>{t.people.foundChats}</h2>
          <ul class="list">{chats}</ul>
        </section>
      )}
      {search.found && search.found.length > 0 && (
        <section>
          <h2>{t.people.foundMessages}</h2>
          <Messages search={search} query={query} isFromList />
        </section>
      )}
      <p class="hint" role="status">
        {chats.length === 0 && search.found?.length === 0 && t.search.nothing}
      </p>
    </div>
  );
}

interface RowProps {
  name: string;
  isOpen: boolean;
  unread: number;
  talk: Talk;
  children: ComponentChildren;
  /** What else can be done with it. */
  menu: ComponentChildren;
}

/** A conversation in the list. A long press or a right click opens its menu. */
export function ChatRow({ name, isOpen, unread, talk, children, menu }: RowProps) {
  const store = useStore();
  const [menuAt, setMenu] = useState<Point | null>(null);
  const [isFiling, setFiling] = useState(false);
  const isPinned = useValue((state) => state.shelf.pinned.includes(talk.key));
  const isMuted = useValue((state) => state.shelf.muted.includes(talk.key));
  const hold = useHold(setMenu);
  const markRead = async () => {
    const [newest] = await talk.messages({ from: 'newest' }, 1);
    if (newest) await talk.markRead(newest.position);
  };
  return (
    <>
      <li
        class={isOpen ? 'card open' : 'card'}
        {...hold}
        onContextMenu={(event) => {
          event.preventDefault();
          setMenu(pointOf(event));
        }}
      >
        {children}
      </li>
      {menuAt && (
        <Menu label={name} at={menuAt} onClose={() => setMenu(null)}>
          <ul class="menu" onClick={() => setMenu(null)}>
            {unread > 0 && (
              <MenuItem icon="check" onClick={() => void store.attempt(markRead())}>
                {t.people.markRead}
              </MenuItem>
            )}
            <MenuItem icon={isPinned ? 'unpin' : 'pin'} onClick={() => store.togglePinned(talk.key)}>
              {isPinned ? t.people.unpin : t.people.pin}
            </MenuItem>
            <MenuItem icon={isMuted ? 'bell' : 'mute'} onClick={() => store.toggleMuted(talk.key)}>
              {isMuted ? t.people.unmute : t.people.mute}
            </MenuItem>
            <MenuItem icon="chats" onClick={() => setFiling(true)}>
              {t.folders.title}
            </MenuItem>
            {menu}
          </ul>
        </Menu>
      )}
      {isFiling && <FoldersDialog talk={talk.key} onClose={() => setFiling(false)} />}
    </>
  );
}

/** At the end of the second line: how much is new, or else that it is pinned. */
export function State({ talk, unread }: { talk: string; unread: number }) {
  const isPinned = useValue((state) => state.shelf.pinned.includes(talk));
  const isMuted = useValue((state) => state.shelf.muted.includes(talk));
  // The text has the whole line then.
  if (!isMuted && !isPinned && unread === 0) return null;
  return (
    <span class="state">
      {isMuted && (
        <span class="sign" title={t.people.isMuted}>
          <Icon name="mute" />
          <span class="vh">{t.people.isMuted}</span>
        </span>
      )}
      {unread > 0 ? (
        <Unread count={unread} isQuiet={isMuted} />
      ) : (
        isPinned && (
          <span class="sign" title={t.people.isPinned}>
            <Icon name="pin" />
            <span class="vh">{t.people.isPinned}</span>
          </span>
        )
      )}
    </span>
  );
}

/** What is being written comes before what was written last. */
export function Preview({ talk, unread, children }: { talk: string; unread: number; children: string }) {
  const draft = useValue((state) => state.compositions[talk]);
  const isTyping = useValue((state) => state.typing.includes(talk));
  if (isTyping) return <p class="last typing">{t.people.typing}</p>;
  const [file] = draft?.files ?? [];
  const text = draft && !draft.editing ? draft.text.trim() || (file ? t.people.file(file.name) : '') : '';
  if (text) {
    return (
      <p class="last">
        <span class="draft">{t.people.draft}</span>
        {plain(text)}
      </p>
    );
  }
  return <p class={unread > 0 ? 'last new' : 'last'}>{children}</p>;
}

function Card({ person }: { person: Person }) {
  const store = useStore();
  const isOpen = useValue((state) => state.pages[0]?.kind === 'chat' && state.pages[0].contact === person.id);
  const { id, last, unread, online } = person;
  const name = plain(person.name);
  const talk = useMemo(() => talkWith(store.backend, id), [id]);
  return (
    <ChatRow
      name={name}
      isOpen={isOpen}
      unread={unread}
      talk={talk}
      menu={
        <>
          <MenuItem icon="phone" onClick={() => void store.startCall(id, false)}>
            {t.chat.call}
          </MenuItem>
          <MenuItem icon="video" onClick={() => void store.startCall(id, true)}>
            {t.chat.video}
          </MenuItem>
          <MenuItem icon="me" onClick={() => store.open({ kind: 'person', contact: id })}>
            {t.person.title}
          </MenuItem>
        </>
      }
    >
      <div class="avatar">
        <Face id={id} name={name} />
        {online && <span class="dot" />}
      </div>
      <div class="body">
        <h2>
          <button
            type="button"
            class="cover"
            aria-current={isOpen ? 'true' : undefined}
            onClick={() => store.open({ kind: 'chat', contact: id })}
          >
            <bdi>{name}</bdi>
          </button>
          <span class="vh">{online ? t.people.online : t.people.offline}</span>
        </h2>
        <When person={person} />
        <Preview talk={id} unread={unread}>{lastText(last)}</Preview>
        <State talk={id} unread={unread} />
      </div>
    </ChatRow>
  );
}

/** The time of the last message, and what became of it if it is the user's own. */
function When({ person: { last, online } }: { person: Person }) {
  const hasMark = last?.mine && !last.deleted && !last.call;
  const state = last?.delivery === 'waiting' ? (online ? t.people.sending : t.people.waits) : last && t.chat[last.delivery];
  return (
    <span class="when">
      {hasMark && (
        <span title={state ?? undefined}>
          <DeliveryMark delivery={last.delivery} />
          <span class="vh">{state}</span>
        </span>
      )}
      {last && <time>{listTime(last.at, nowSeconds())}</time>}
    </span>
  );
}

const RequestRow = ({ request, onOpen }: { request: ContactRequest; onOpen: () => void }) => (
  <li class="asked">
    <button type="button" class={request.approved ? 'req' : 'req new'} onClick={onOpen}>
      <span>
        <strong>
          <Name>{request.name}</Name>
        </strong>{' '}
        {request.approved ? t.people.approvedWaiting : t.people.wants}
      </span>
      <Icon name="next" />
    </button>
  </li>
);

const followedText = { asking: t.people.asking, refused: t.people.refused, unknownRelay: t.people.unknownServer };

const FollowedRow = ({ followed, onOpen }: { followed: Followed; onOpen: () => void }) => (
  <li class="asked">
    <button type="button" class="req" onClick={onOpen}>
      <span>
        <strong>
          <Name>{followed.name ?? t.people.someone}</Name>
        </strong>{' '}
        {followedText[followed.state]}
      </span>
      <Icon name="next" />
    </button>
  </li>
);

function RequestDialog({ request, onClose }: { request: ContactRequest; onClose: () => void }) {
  const store = useStore();
  const name = plain(request.name);
  const run = async (command: Promise<void>) => {
    if (await store.attempt(command)) onClose();
  };
  const decline = () => void run(store.backend.declineRequest(request.id));
  return (
    <Dialog title={request.approved ? t.request.approvedTitle(name) : t.request.title(name)} onClose={onClose}>
      <div class="who">
        <Face id={request.id} name={name} />
        <div>
          <p>{t.request.received(dateAndTime(request.receivedAt))}</p>
          <p class="print">{fingerprint(request.id)}</p>
        </div>
      </div>
      {request.approved ? (
        <>
          <p>{t.request.approvedText}</p>
          <button type="button" class="big quiet" onClick={decline}>
            {t.request.withdraw}
          </button>
        </>
      ) : (
        <>
          <p>{t.request.warning}</p>
          <p>{t.request.effect}</p>
          <div class="two">
            <button type="button" class="big quiet" onClick={decline}>
              {t.request.decline}
            </button>
            <button type="button" class="big go" onClick={() => void run(store.backend.approveRequest(request.id))}>
              {t.request.approve}
            </button>
          </div>
        </>
      )}
    </Dialog>
  );
}

function FollowedDialog({ followed, onClose }: { followed: Followed; onClose: () => void }) {
  const store = useStore();
  const { state } = followed;
  const forget = async () => {
    if (await store.attempt(store.backend.forgetFollowed(followed.id))) onClose();
  };
  return (
    <Dialog title={t.followed.title[state]} onClose={onClose}>
      <div class="who">
        <Face id={followed.id} name={followed.name ?? ''} />
        <div>
          <p>
            <strong>
              <Name>{followed.name ?? t.people.someone}</Name>
            </strong>
          </p>
          <p>{t.followed.since(dateAndTime(followed.followedAt))}</p>
          <p class="print">{fingerprint(followed.id)}</p>
        </div>
      </div>
      <p>{t.followed.text[state]}</p>
      <button type="button" class="big quiet" onClick={() => void forget()}>
        {t.followed.forget[state]}
      </button>
    </Dialog>
  );
}
