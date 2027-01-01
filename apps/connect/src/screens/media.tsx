// All photos, files and links of one conversation, the newest first. A press goes to the message.

import { useEffect, useState } from 'preact/hooks';
import type { Message, MessageFile, PageStart } from '../backend/types';
import { fileSize, listTime, nowSeconds, plain } from '../format';
import { errorText, t } from '../i18n';
import { type Piece, split } from '../links';
import { useStore } from '../store';
import { talkOf } from '../talk';
import { Icon, PageHead } from '../ui';
import { isPicture } from './file';

/** As many messages are read at once as the Rust side gives. */
const READ = 200;
type Tab = 'photos' | 'files' | 'links';

const addresses = (pieces: Piece[]): string[] =>
  pieces.flatMap((piece) => {
    if (piece.kind === 'web' || piece.kind === 'invite') return [piece.text];
    return piece.kind === 'bold' || piece.kind === 'italic' ? addresses(piece.pieces) : [];
  });

interface Item {
  message: Message;
  /** A file of the message, or else an address in it. */
  file?: MessageFile;
  link?: string;
}

/** What of these messages belongs under the tab, in their order. */
export function itemsOf(messages: Message[], tab: Tab): Item[] {
  return messages.flatMap((message): Item[] => {
    if (message.deleted || message.hidden) return [];
    if (tab === 'links') return addresses(split(message.text)).map((link) => ({ message, link }));
    const isPhoto = (file: MessageFile) => file.state === 'present' && isPicture(file.name);
    return message.files.filter((file) => isPhoto(file) === (tab === 'photos')).map((file) => ({ message, file }));
  });
}

export function MediaPage({ talk: key }: { talk: string }) {
  const store = useStore();
  const [tab, setTab] = useState<Tab>('photos');
  /** The newest first. */
  const [messages, setMessages] = useState<Message[]>([]);
  /** Nothing once the beginning of the conversation has been read. */
  const [older, setOlder] = useState<PageStart | null>({ from: 'newest' });
  const [isReading, setReading] = useState(false);

  const readOn = async () => {
    if (!older) return;
    setReading(true);
    try {
      const page = await talkOf(store.backend, key).messages(older, READ);
      setMessages((known) => [...known, ...[...page].reverse()]);
      setOlder(page.length === READ ? { from: 'before', position: page[0]!.position } : null);
    } catch (error) {
      store.toast(errorText(error));
    }
    setReading(false);
  };
  useEffect(() => void readOn(), []);

  const items = itemsOf(messages, tab);
  const open = ({ position }: Message) => {
    if (key.startsWith('group:')) store.push({ kind: 'group', group: key.slice('group:'.length), at: position });
    else store.push({ kind: 'chat', contact: key, at: position });
  };
  const when = (message: Message) => listTime(message.storedAt, nowSeconds());

  return (
    <>
      <PageHead title={t.media.title} />
      <div class="scroll">
        <div class="pad">
          <div class="seg" role="group" aria-label={t.media.title}>
            {(['photos', 'files', 'links'] as const).map((value) => (
              <button key={value} type="button" aria-pressed={tab === value} onClick={() => setTab(value)}>
                {t.media[value]}
              </button>
            ))}
          </div>
          {items.length === 0 && !isReading && <p class="hint">{older ? t.media.noneYet : t.media.none}</p>}
          {tab === 'photos' ? (
            <ul class="photos">
              {items.map(({ message, file }) => (
                <li key={`${message.position}-${file!.hash}`}>
                  <button type="button" aria-label={`${plain(file!.name)}, ${when(message)}`} onClick={() => open(message)}>
                    <img src={store.backend.pictureUrl(file!.hash)} alt="" loading="lazy" />
                  </button>
                </li>
              ))}
            </ul>
          ) : (
            <ul class="found-list media-list">
              {items.map(({ message, file, link }, index) => (
                <li key={`${message.position}-${index}`}>
                  <button type="button" onClick={() => open(message)}>
                    <Icon name={file ? 'file' : 'link'} />
                    <span>
                      <strong>
                        <bdi>{plain(file ? file.name : link!)}</bdi>
                        <time>{when(message)}</time>
                      </strong>
                      {file && <span class="last">{fileSize(file.size)}</span>}
                    </span>
                  </button>
                </li>
              ))}
            </ul>
          )}
          {older && (
            <button type="button" class="big quiet" disabled={isReading} onClick={() => void readOn()}>
              {t.media.older}
            </button>
          )}
        </div>
      </div>
    </>
  );
}
