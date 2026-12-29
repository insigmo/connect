import type { ComponentChildren } from 'preact';
import { useMemo, useState } from 'preact/hooks';
import type { ContactRequest, Followed, Group, LastMessage, Person } from '../backend/types';
import { t } from '../i18n';
import { dateAndTime, fingerprint, listTime, nowSeconds, plain } from '../format';
import { useHold } from '../hold';
import { useStore, useValue } from '../store';
import { type Talk, talkWith } from '../talk';
import { callText } from './call';
import { GroupCard, groupName, InvitationDialog, InvitationRow } from './groups';
import { Messages, useSearch } from './search';
import { DeliveryMark, Dialog, Face, Icon, IconButton, Name, Unread } from '../ui';

/** Whoever wrote or was added last comes first. Blocked people are in the settings. */
export const inOrder = (people: Person[]) =>
  people
    .filter((person) => !person.blocked)
    .sort((a, b) => (b.last?.at ?? b.addedAt) - (a.last?.at ?? a.addedAt));

/** People and groups in one list, by the same order. */
const together = (people: Person[], groups: Group[]): (Person | Group)[] =>
  [...people, ...groups].sort((a, b) => (b.last?.at ?? b.addedAt) - (a.last?.at ?? a.addedAt));

export function lastText(last: LastMessage | null): string {
  if (!last) return t.people.noMessages;
  if (last.call) return callText(last.call, last.mine);
  if (last.deleted) return t.people.deleted;
  const text = last.text || (last.fileName ? t.people.file(last.fileName) : '');
  return (last.mine ? t.people.you : '') + plain(text);
}

export function PeoplePage() {
  const store = useStore();
  const overview = useValue((state) => state.overview);
  const query = useValue((state) => state.query);
  const [opened, setOpened] = useState<string | null>(null);
  if (!overview) return null;
  const people = inOrder(overview.people);
  const { requests, followed } = overview;
  const invitations = overview.groups.filter((group) => group.standing === 'invited');
  const groups = overview.groups.filter((group) => group.standing !== 'invited');
  const isEmpty = people.length + requests.length + followed.length + overview.groups.length === 0;
  const invitation = invitations.find((entry) => entry.id === opened);
  // Read again on every change, so that the dialog follows the state.
  const request = requests.find((entry) => entry.id === opened);
  const invite = followed.find((entry) => entry.id === opened);
  const close = () => setOpened(null);

  const wanted = query.trim().toLocaleLowerCase(t.locale);
  const fits = (name: string) => plain(name).toLocaleLowerCase(t.locale).includes(wanted);
  const waiting = [...requests.filter((entry) => entry.approved), ...followed];
  const cards = (entries: (Person | Group)[]) =>
    entries.map((entry) =>
      'members' in entry ? <GroupCard key={entry.id} group={entry} /> : <Card key={entry.id} person={entry} />,
    );

  return (
    <>
      <div class="head">
        <h1>{t.people.title}</h1>
        <IconButton icon="edit" class="add" label={t.people.newChat} onClick={() => store.open({ kind: 'newChat' })} />
        {!isEmpty && <SearchField label={t.people.search} value={query} onChange={(value) => store.set({ query: value })} />}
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
        <Results
          chats={cards(together(people, groups).filter((entry) => fits('members' in entry ? groupName(entry) : entry.name)))}
          query={query}
        />
      ) : (
        <>
          <ul class="list">
            {/* New requests need an answer, so they are not left below a long list. */}
            {requests.filter((entry) => !entry.approved).map((entry) => (
              <RequestRow key={entry.id} request={entry} onOpen={() => setOpened(entry.id)} />
            ))}
            {invitations.map((group) => (
              <InvitationRow key={group.id} group={group} onOpen={() => setOpened(group.id)} />
            ))}
            {cards(together(people, groups))}
            {waiting.length > 0 && (
              <li>
                {/* Nothing can be done about them now, so they stay out of the way. */}
                <details class="waiting-list" open={people.length + groups.length === 0}>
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
}

export const SearchField = ({ label, value, onChange }: SearchFieldProps) => (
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
  const [hasMenu, setMenu] = useState(false);
  const hold = useHold(() => setMenu(true));
  const markRead = async () => {
    const [newest] = await talk.messages({ from: 'newest' }, 1);
    if (newest) await talk.markRead(newest.position);
  };
  return (
    <li
      class={isOpen ? 'card open' : 'card'}
      {...hold}
      onContextMenu={(event) => {
        event.preventDefault();
        setMenu(true);
      }}
    >
      {children}
      {hasMenu && (
        <Dialog title={<bdi>{name}</bdi>} onClose={() => setMenu(false)}>
          <ul class="menu" onClick={() => setMenu(false)}>
            {menu}
            {unread > 0 && (
              <li>
                <button type="button" onClick={() => void store.attempt(markRead())}>
                  <Icon name="check" />
                  {t.people.markRead}
                </button>
              </li>
            )}
          </ul>
        </Dialog>
      )}
    </li>
  );
}

/** What was begun to write comes before what was written last. */
export function Preview({ talk, unread, children }: { talk: string; unread: number; children: string }) {
  const draft = useValue((state) => state.compositions[talk]);
  const text = draft && !draft.editing ? draft.text.trim() : '';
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
          <li>
            <button type="button" onClick={() => void store.startCall(id, false)}>
              <Icon name="phone" />
              {t.chat.call}
            </button>
          </li>
          <li>
            <button type="button" onClick={() => void store.startCall(id, true)}>
              <Icon name="video" />
              {t.chat.video}
            </button>
          </li>
          <li>
            <button type="button" onClick={() => store.open({ kind: 'person', contact: id })}>
              <Icon name="me" />
              {t.person.title}
            </button>
          </li>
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
        <Unread count={unread} />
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
