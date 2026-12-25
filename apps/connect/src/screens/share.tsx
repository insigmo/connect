import { useEffect, useMemo, useRef, useState } from 'preact/hooks';
import type { Invite, InviteKind } from '../backend/types';
import { dateAndTime } from '../format';
import { errorText, t } from '../i18n';
import { qrCode } from '../qr';
import { useStore, useValue } from '../store';
import { Choice, Confirm, Icon, PageHead, type IconName } from '../ui';

type Way = 'qr' | 'link' | 'nfc';
const ways: { way: Way; icon: IconName }[] = [
  { way: 'qr', icon: 'qr' },
  { way: 'link', icon: 'link' },
  { way: 'nfc', icon: 'nfc' },
];

const describe = (invite: Invite) =>
  invite.expiresAt === null ? t.share.forever : t.share.until(dateAndTime(invite.expiresAt));

export function SharePage() {
  const store = useStore();
  const { backend } = store;
  // An invite is used up when a request arrives.
  const requests = useValue((state) => state.overview?.requests);
  const network = useValue((state) => state.network);
  const [way, setWay] = useState<Way>('qr');
  const [kind, setKind] = useState<InviteKind>('oneTime');
  const [invites, setInvites] = useState<Invite[] | null>(null);
  /** The link that was on the screen, by kind. */
  const [shown, setShown] = useState<Partial<Record<InviteKind, string>>>({});
  const [error, setError] = useState('');
  const [revoked, setRevoked] = useState<Invite | null>(null);
  const isCreating = useRef(false);

  const read = async () => {
    try {
      setInvites(await backend.invites());
    } catch (failure) {
      setError(errorText(failure));
    }
  };
  useEffect(() => void read(), [requests]);

  const create = async () => {
    if (isCreating.current) return;
    isCreating.current = true;
    setError('');
    try {
      const invite = await backend.createInvite(kind);
      setShown((others) => ({ ...others, [kind]: invite.link }));
      await read();
    } catch (failure) {
      setError(errorText(failure));
    } finally {
      isCreating.current = false;
    }
  };

  const link = shown[kind];
  const current = invites?.find((invite) => invite.link === link);
  // The first time an invite that is still good is shown again, or a new one made.
  useEffect(() => {
    if (!invites || link || network === 'none') return;
    const known = invites.find((invite) => invite.kind === kind);
    if (known) setShown((others) => ({ ...others, [kind]: known.link }));
    else void create();
  }, [invites, kind, link, network]);

  const revoke = async (invite: Invite) => {
    if (await store.attempt(backend.revokeInvite(invite.link))) await read();
  };
  const others = (invites ?? []).filter((invite) => invite !== current);

  return (
    <>
      <PageHead title={t.share.title} />
      <div class="scroll">
        <div class="share">
          <WayTabs way={way} onChange={setWay} />
          <div class="panel" role="tabpanel" id="way" aria-labelledby={`way-${way}`} tabIndex={0}>
            {way === 'nfc' ? (
              <Nfc />
            ) : network === 'none' ? (
              <p>{t.errors.noRelay}</p>
            ) : error ? (
              <>
                <p role="alert">{error}</p>
                <button type="button" class="big quiet" onClick={() => void create()}>
                  {t.common.retry}
                </button>
              </>
            ) : current ? (
              <Shown invite={current} way={way} />
            ) : link && invites ? (
              <>
                <p role="status">{t.share.gone}</p>
                <button type="button" class="big go" onClick={() => void create()}>
                  {t.share.renew}
                </button>
              </>
            ) : (
              <p role="status">{t.share.creating}</p>
            )}
          </div>
          <Choice
            label={t.share.term}
            value={kind}
            onChange={setKind}
            options={[
              { value: 'oneTime', label: t.share.oneTime },
              { value: 'permanent', label: t.share.permanent },
            ]}
          />
          <p class="hint" aria-live="polite">
            {kind === 'oneTime' ? t.share.oneTimeText : t.share.permanentText}
          </p>
          <p class="hint">{t.share.privacy}</p>
          {current && (
            <button type="button" class="big quiet" onClick={() => setRevoked(current)}>
              {t.share.revoke}
            </button>
          )}
          <button type="button" class="big quiet" onClick={() => store.push({ kind: 'add', link: '' })}>
            {t.share.haveInvite}
          </button>
          {others.length > 0 && (
            <section class="box">
              <h2>{t.share.active}</h2>
              <ul class="rows">
                {others.map((invite) => (
                  <li key={invite.link}>
                    <span>
                      {t.share[invite.kind]}
                      <small>{describe(invite)}</small>
                    </span>
                    <button
                      type="button"
                      class="sq plain"
                      aria-label={t.share.revokeOne(t.share[invite.kind], describe(invite))}
                      title={t.share.revoke}
                      onClick={() => setRevoked(invite)}
                    >
                      <Icon name="trash" />
                    </button>
                  </li>
                ))}
              </ul>
            </section>
          )}
        </div>
      </div>
      {revoked && (
        <Confirm
          title={t.share.revokeTitle}
          text={t.share.revokeText}
          action={t.share.revoke}
          onConfirm={() => void revoke(revoked)}
          onClose={() => setRevoked(null)}
        />
      )}
    </>
  );
}

function WayTabs({ way, onChange }: { way: Way; onChange: (way: Way) => void }) {
  const list = useRef<HTMLDivElement>(null);
  const move = (event: KeyboardEvent) => {
    const step = { ArrowRight: 1, ArrowLeft: -1 }[event.key];
    if (!step) return;
    event.preventDefault();
    const index = ways.findIndex((entry) => entry.way === way);
    const next = (index + step + ways.length) % ways.length;
    onChange(ways[next]!.way);
    list.current?.querySelectorAll('button')[next]?.focus();
  };
  return (
    <div class="seg" role="tablist" aria-label={t.share.ways} ref={list} onKeyDown={move}>
      {ways.map((entry) => (
        <button
          key={entry.way}
          type="button"
          role="tab"
          id={`way-${entry.way}`}
          aria-controls="way"
          aria-selected={entry.way === way}
          tabIndex={entry.way === way ? 0 : -1}
          onClick={() => onChange(entry.way)}
        >
          <Icon name={entry.icon} />
          {t.share[entry.way]}
        </button>
      ))}
    </div>
  );
}

function Shown({ invite, way }: { invite: Invite; way: 'qr' | 'link' }) {
  const store = useStore();
  const code = useMemo(() => qrCode(invite.link), [invite.link]);
  if (way === 'link') {
    return (
      <>
        <p class="url" dir="ltr">
          {invite.link}
        </p>
        {store.backend.isPhone() && (
          <button type="button" class="big go" onClick={() => void store.attempt(store.backend.shareText(invite.link))}>
            <Icon name="send" />
            {t.share.send}
          </button>
        )}
        <button
          type="button"
          class={store.backend.isPhone() ? 'big quiet' : 'big go'}
          onClick={() => void store.copy(invite.link)}
        >
          <Icon name="copy" />
          {t.share.copy}
        </button>
      </>
    );
  }
  return (
    <>
      <div class="qr">
        <svg viewBox={`0 0 ${code.size} ${code.size}`} role="img" aria-label={t.share.qrLabel} shape-rendering="crispEdges">
          <path fill="#15171A" d={code.path} />
        </svg>
      </div>
      <p>{t.share.qrText}</p>
    </>
  );
}

const Nfc = () => (
  <>
    <svg class="nfc" viewBox="0 0 180 148" aria-hidden="true">
      <circle class="nfc-ring" cx="90" cy="74" r="46" />
      <circle class="nfc-ring" cx="90" cy="74" r="66" opacity=".5" />
      <rect class="nfc-dark" x="22" y="28" width="58" height="104" rx="13" transform="rotate(-10 51 80)" />
      <rect class="nfc-light" x="100" y="16" width="58" height="104" rx="13" transform="rotate(-10 129 68)" />
    </svg>
    <p>
      <strong>{t.share.nfcTitle}</strong>
    </p>
    <p>{t.share.nfcText}</p>
  </>
);
