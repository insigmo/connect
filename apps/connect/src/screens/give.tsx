import { useEffect, useRef, useState } from 'preact/hooks';
import type { FileCode, OfferState, PickedFile } from '../backend/types';
import { fileSize, plain } from '../format';
import { t } from '../i18n';
import { useStore } from '../store';
import { Icon, PageHead, QrPicture } from '../ui';

interface Offer {
  file: PickedFile;
  code: FileCode;
}

/**
 * Offers one file by a code to somebody who is not a contact. The code works while
 * this screen is open.
 */
export function GivePage() {
  const store = useStore();
  const { backend } = store;
  const [offer, setOffer] = useState<Offer | null>(null);
  const [state, setState] = useState<OfferState>('waiting');
  const [isBusy, setBusy] = useState(false);
  const shown = useRef<Offer | null>(null);
  const isLeft = useRef(false);

  const withdraw = ({ code, file }: Offer) => void backend.withdrawFile(code.link, file.token).catch(() => {});
  // Leaving the screen takes the code back.
  useEffect(
    () => () => {
      isLeft.current = true;
      if (shown.current) withdraw(shown.current);
    },
    [],
  );

  const isOver = state === 'delivered' || state === 'gone';
  useEffect(() => {
    if (!offer || isOver) return;
    const timer = setInterval(() => void backend.offerState(offer.code.link).then(setState, () => {}), 1000);
    return () => clearInterval(timer);
  }, [offer, isOver]);

  const choose = async () => {
    const [file, ...others] = await backend.pickFiles();
    if (!file) return;
    if (others.length) await backend.forgetFiles(others.map((other) => other.token));
    let code: FileCode;
    try {
      code = await backend.offerFile(file.token);
    } catch (failure) {
      await backend.forgetFiles([file.token]);
      throw failure;
    }
    if (isLeft.current) return withdraw({ file, code });
    if (shown.current) withdraw(shown.current);
    shown.current = { file, code };
    setState('waiting');
    setOffer(shown.current);
  };
  const press = async () => {
    setBusy(true);
    await store.attempt(choose());
    setBusy(false);
  };

  return (
    <>
      <PageHead title={t.give.title} />
      <div class="scroll">
        <div class="pad stack">
          {!offer ? (
            <>
              <p>{t.give.text}</p>
              <button type="button" class="big go" disabled={isBusy} onClick={() => void press()}>
                <Icon name="file" />
                {t.give.choose}
              </button>
            </>
          ) : (
            <>
              <p>
                <strong dir="auto">{plain(offer.file.name)}</strong> · {fileSize(offer.file.size)}
              </p>
              {!isOver && (
                <>
                  <QrPicture text={offer.code.link} label={t.give.qrLabel} />
                  <p>{t.give.scan}</p>
                  <p class="url" dir="ltr">
                    {offer.code.link}
                  </p>
                  {backend.isPhone() && (
                    <button
                      type="button"
                      class="big go"
                      onClick={() => void store.attempt(backend.shareText(offer.code.link))}
                    >
                      <Icon name="send" />
                      {t.share.send}
                    </button>
                  )}
                  <button
                    type="button"
                    class={backend.isPhone() ? 'big quiet' : 'big go'}
                    onClick={() => void store.copy(offer.code.link)}
                  >
                    <Icon name="copy" />
                    {t.share.copy}
                  </button>
                  <p class="hint">{t.give.once}</p>
                </>
              )}
              <p role="status">{t.give[state]}</p>
              {isOver && (
                <button type="button" class="big go" disabled={isBusy} onClick={() => void press()}>
                  {t.give.again}
                </button>
              )}
            </>
          )}
        </div>
      </div>
    </>
  );
}
