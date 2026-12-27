import { useState } from 'preact/hooks';
import type { ContactRequest, Followed, Group, LastMessage, Person } from '../backend/types';
import { t } from '../i18n';
import { dateAndTime, fingerprint, listTime, nowSeconds, plain } from '../format';
import { useStore, useValue } from '../store';
import { callText } from './call';
import { GroupCard, InvitationDialog, InvitationRow } from './groups';
import { DeliveryMark, Dialog, Face, Icon, IconButton, Name } from '../ui';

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

  return (
    <>
      <div class="head">
        <h1>{t.people.title}</h1>
        <IconButton icon="search" label={t.people.search} onClick={() => store.open({ kind: 'search', contact: null })} />
        <IconButton icon="people" label={t.group.create} onClick={() => store.open({ kind: 'newGroup' })} />
        <IconButton icon="plus" class="" label={t.people.add} onClick={() => store.open({ kind: 'share' })} />
      </div>
      {isEmpty ? (
        <div class="empty">
          <Icon name="people" />
          <h2>{t.people.empty}</h2>
          <p>{t.people.emptyText}</p>
          <button type="button" class="big go" onClick={() => store.open({ kind: 'share' })}>
            {t.people.showContact}
          </button>
          <button type="button" class="big quiet" onClick={() => store.open({ kind: 'add', link: '' })}>
            {t.people.haveInvite}
          </button>
        </div>
      ) : (
        <ul class="list">
          {/* New requests need an answer, so they are not left below a long list. */}
          {requests.filter((entry) => !entry.approved).map((entry) => (
            <RequestRow key={entry.id} request={entry} onOpen={() => setOpened(entry.id)} />
          ))}
          {invitations.map((group) => (
            <InvitationRow key={group.id} group={group} onOpen={() => setOpened(group.id)} />
          ))}
          {together(people, groups).map((entry, index) =>
            'members' in entry ? (
              <GroupCard key={entry.id} group={entry} />
            ) : (
              <Card key={entry.id} person={entry} isLead={index === 0} />
            ),
          )}
          {requests.filter((entry) => entry.approved).map((entry) => (
            <RequestRow key={entry.id} request={entry} onOpen={() => setOpened(entry.id)} />
          ))}
          {followed.map((entry) => (
            <FollowedRow key={entry.id} followed={entry} onOpen={() => setOpened(entry.id)} />
          ))}
        </ul>
      )}
      {invitation && <InvitationDialog group={invitation} onClose={close} />}
      {request && <RequestDialog request={request} onClose={close} />}
      {!request && invite && <FollowedDialog followed={invite} onClose={close} />}
    </>
  );
}

function Card({ person, isLead }: { person: Person; isLead: boolean }) {
  const store = useStore();
  const isOpen = useValue((state) => state.pages[0]?.kind === 'chat' && state.pages[0].contact === person.id);
  const { id, last, unread, online } = person;
  const name = plain(person.name);
  const canCall = useValue((state) => state.calls !== 'unavailable');
  const isReady = online && canCall;
  const call = (video: boolean) => () => void store.startCall(id, video);
  return (
    <li class={`card${isLead ? ' lead' : ''}${isOpen ? ' open' : ''}`}>
      <Face id={id} name={name} />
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
          {unread > 0 && (
            <span class="unread">
              <span aria-hidden="true">{unread > 99 ? '99+' : unread}</span>
              <span class="vh">, {t.people.unread(unread)}</span>
            </span>
          )}
        </h2>
        <p class={unread > 0 ? 'last new' : 'last'}>{lastText(last)}</p>
        <Meta person={person} />
      </div>
      {isLead ? (
        <div class="acts">
          <button type="button" class={isReady ? 'big go' : 'big off'} aria-label={t.people.callTo(name)} onClick={call(false)}>
            <Icon name="phone" />
            {t.people.call}
          </button>
          <button type="button" class="call quiet" aria-label={t.people.videoTo(name)} title={t.people.videoTo(name)} onClick={call(true)}>
            <Icon name="video" />
          </button>
        </div>
      ) : (
        <button
          type="button"
          class={isReady ? 'call go' : 'call off'}
          aria-label={t.people.callTo(name)}
          title={t.people.callTo(name)}
          onClick={call(false)}
        >
          <Icon name="phone" />
        </button>
      )}
    </li>
  );
}

/** Whether the last message still waits, otherwise whether the person is there. */
function Meta({ person: { last, online } }: { person: Person }) {
  const isWaiting = last?.mine && !last.deleted && last.delivery === 'waiting';
  return (
    <p class="meta">
      {isWaiting ? (
        <>
          <DeliveryMark delivery="waiting" />
          {online ? t.people.sending : t.people.waits}
        </>
      ) : (
        <span class={online ? 'on' : ''}>{online ? t.people.online : t.people.offline}</span>
      )}
      {last && !isWaiting && <time>{listTime(last.at, nowSeconds())}</time>}
    </p>
  );
}

const RequestRow = ({ request, onOpen }: { request: ContactRequest; onOpen: () => void }) => (
  <li>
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
  <li>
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
