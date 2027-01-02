import { useEffect, useRef } from 'preact/hooks';
import { watchIdle } from './autolock';
import { t } from './i18n';
import { useKeys } from './keys';
import { unreadTotal } from './shelf';
import { useStore, useValue, type Page, type Tab } from './store';
import { Icon, IconButton, Unread, type IconName } from './ui';
import { Chat } from './screens/chat';
import { AddPage } from './screens/add';
import { BoardPage } from './screens/board';
import { GivePage } from './screens/give';
import { GroupChat, GroupPage, NewGroupPage } from './screens/groups';
import { CallsPage, CallView } from './screens/call';
import { MePage } from './screens/me';
import { MediaPage } from './screens/media';
import { MovePage } from './screens/move';
import { OutboxPage } from './screens/outbox';
import { PasswordScreen } from './screens/password';
import { PeoplePage } from './screens/people';
import { PersonPage } from './screens/person';
import { NewChatPage } from './screens/new-chat';
import { SearchPage } from './screens/search';
import { SectionPage } from './screens/sections';
import { SharePage } from './screens/share';
import { Failed, FirstLaunch, Starting } from './screens/start';

export function App() {
  const store = useStore();
  const status = useValue((state) => state.status);
  return (
    <>
      {status.phase === 'starting' && <Starting />}
      {status.phase === 'new' && <FirstLaunch />}
      {status.phase === 'failed' && <Failed code={status.code} />}
      {status.phase === 'password' && <PasswordScreen />}
      {status.phase === 'ready' && (store.solo === null ? <Main /> : <Solo />)}
      {status.phase === 'ready' && store.solo === null && <CallView />}
      <ToastView />
    </>
  );
}

function useLockWhenIdle() {
  const store = useStore();
  const isProtected = useValue((state) => state.settings?.protection.password ?? false);
  useEffect(() => {
    if (!isProtected) return;
    // A call is used without a touch.
    return watchIdle(
      () => store.state.call !== null,
      () => void store.lock(),
    );
  }, [isProtected]);
}

/** A window that is given up to one conversation. */
function Solo() {
  const store = useStore();
  const page = useValue((state) => state.pages.at(-1));
  useKeys();
  useLockWhenIdle();
  useEffect(() => store.applyTheme(), [page?.kind]);
  return (
    <div class="app has-page solo">
      <main class="main">{page ? <PageView page={page} /> : <Nothing />}</main>
    </div>
  );
}

/** A narrow window shows the list or a page, a wide one both side by side. */
function Main() {
  const tab = useValue((state) => state.tab);
  const store = useStore();
  const page = useValue((state) => state.pages.at(-1));
  useKeys();
  useLockWhenIdle();
  // The strip below the clock of a phone has the colour of the heading.
  useEffect(() => store.applyTheme(), [page?.kind]);
  return (
    <div class={page ? 'app has-page' : 'app'}>
      <div class="side">
        <Notices />
        <NetworkState />
        <div class="scroll">
          {tab === 'people' && <PeoplePage />}
          {tab === 'calls' && <CallsPage />}
          {tab === 'me' && <MePage />}
        </div>
        <Tabs current={tab} />
        <Splitter />
      </div>
      <main class="main">{page ? <PageView page={page} /> : <Nothing />}</main>
    </div>
  );
}

const SIDE_KEY = 'side';
const SIDE = { least: 280, most: 560, step: 20 };

/** The edge between the list and the conversation, which the user can move in a wide window. */
function Splitter() {
  const element = useRef<HTMLDivElement>(null);
  const width = () => element.current!.parentElement!.offsetWidth;
  const resize = (wanted: number) => {
    const value = Math.round(Math.max(SIDE.least, Math.min(SIDE.most, wanted)));
    document.documentElement.style.setProperty('--side', `${value}px`);
    element.current!.setAttribute('aria-valuenow', String(value));
    localStorage.setItem(SIDE_KEY, String(value));
  };
  useEffect(() => {
    const saved = Number(localStorage.getItem(SIDE_KEY));
    if (saved > 0) resize(saved);
  }, []);
  return (
    <div
      ref={element}
      class="splitter"
      role="separator"
      tabIndex={0}
      aria-orientation="vertical"
      aria-label={t.people.width}
      aria-valuemin={SIDE.least}
      aria-valuemax={SIDE.most}
      onPointerDown={(event) => {
        event.preventDefault();
        event.currentTarget.setPointerCapture(event.pointerId);
      }}
      onPointerMove={(event) => {
        const { currentTarget: edge, pointerId, clientX } = event;
        if (edge.hasPointerCapture(pointerId)) resize(clientX - edge.parentElement!.getBoundingClientRect().left);
      }}
      onKeyDown={(event) => {
        const by = event.key === 'ArrowLeft' ? -SIDE.step : event.key === 'ArrowRight' ? SIDE.step : 0;
        if (by === 0) return;
        event.preventDefault();
        resize(width() + by);
      }}
    />
  );
}

function PageView({ page }: { page: Page }) {
  switch (page.kind) {
    case 'chat':
      return <Chat key={page.contact} contact={page.contact} at={page.at} />;
    case 'person':
      return <PersonPage key={page.contact} contact={page.contact} />;
    case 'group':
      return <GroupChat key={page.group} group={page.group} at={page.at} />;
    case 'groupInfo':
      return <GroupPage key={page.group} group={page.group} />;
    case 'newGroup':
      return <NewGroupPage />;
    case 'search':
      return <SearchPage key={page.contact ?? ''} contact={page.contact} />;
    case 'share':
      return <SharePage />;
    case 'give':
      return <GivePage />;
    case 'board':
      return <BoardPage key={page.group} group={page.group} />;
    case 'add':
      return <AddPage key={page.link} link={page.link} />;
    case 'newChat':
      return <NewChatPage />;
    case 'settings':
      return <SectionPage key={page.section} section={page.section} />;
    case 'move':
      return <MovePage />;
    case 'outbox':
      return <OutboxPage />;
    case 'media':
      return <MediaPage key={page.talk} talk={page.talk} />;
  }
}

const Nothing = () => (
  <div class="nothing">
    <svg viewBox="0 0 356 148" aria-hidden="true">
      <path class="wire-line" d="M76 84C130 10 170 150 214 84s50-30 66-10" />
      <rect class="wire-phone" x="34" y="34" width="54" height="98" rx="14" />
      <rect class="wire-phone" x="268" y="20" width="54" height="98" rx="14" />
    </svg>
    <p>{t.chat.choose}</p>
  </div>
);

const tabs: { tab: Tab; icon: IconName }[] = [
  { tab: 'people', icon: 'chats' },
  { tab: 'calls', icon: 'phone' },
  { tab: 'me', icon: 'settings' },
];

function Tabs({ current }: { current: Tab }) {
  const store = useStore();
  const unread = useValue(({ overview, shelf }) => unreadTotal(overview, shelf));
  return (
    <nav class="tabs" aria-label={t.tabs.label}>
      {tabs.map(({ tab, icon }) => (
        <button
          key={tab}
          type="button"
          aria-current={tab === current ? 'page' : undefined}
          aria-label={tab === 'people' && unread > 0 ? `${t.tabs[tab]}, ${t.people.unread(unread)}` : t.tabs[tab]}
          onClick={() => store.show(tab)}
        >
          <Icon name={icon} />
          {t.tabs[tab]}
          {tab === 'people' && <Unread count={unread} />}
        </button>
      ))}
    </nav>
  );
}

function Notices() {
  const store = useStore();
  const notices = useValue((state) => state.notices);
  return (
    <div role="alert">
      {notices.map(({ key, text }) => (
        <div key={key} class="notice">
          <Icon name="warning" />
          <p>{text}</p>
          <IconButton icon="close" label={t.notice.dismiss} onClick={() => store.dismiss(key)} />
        </div>
      ))}
    </div>
  );
}

function NetworkState() {
  const store = useStore();
  const network = useValue((state) => state.network);
  const hasNetwork = useValue((state) => state.hasNetwork);
  let content = null;
  if (!hasNetwork) {
    content = (
      <p>
        <strong>{t.network.offline}.</strong> {t.network.offlineText}
      </p>
    );
  } else if (network === 'unreachable' || network === 'intercepted' || network === 'wrongClock') {
    const problem = t.network.problems[network];
    content = (
      <>
        <p>
          <strong>{problem.title}.</strong> {problem.text}
        </p>
        <button type="button" class="link" onClick={() => void store.attempt(store.backend.retryNow())}>
          {t.common.retry}
        </button>
      </>
    );
  } else if (network === 'connecting') {
    content = <p>{t.network.connecting}</p>;
  } else if (network === 'none') {
    content = <p>{t.network.none}</p>;
  }
  return <div role="status">{content && <div class="net">{content}</div>}</div>;
}

function ToastView() {
  const store = useStore();
  const toast = useValue((state) => state.toast);
  return (
    <div class="toast-place" role="status">
      {toast && (
        <div class="toast">
          <span>{toast.text}</span>
          {toast.action && (
            <button
              type="button"
              onClick={() => {
                store.hideToast();
                toast.action?.run();
              }}
            >
              {toast.action.label}
            </button>
          )}
        </div>
      )}
    </div>
  );
}
