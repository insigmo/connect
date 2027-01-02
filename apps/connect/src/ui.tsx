// Small parts that several screens use.

import type { ComponentChildren, JSX } from 'preact';
import { useEffect, useId, useMemo, useRef } from 'preact/hooks';
import { t } from './i18n';
import { initial, plain } from './format';
import type { Delivery } from './backend/types';
import { qrCode } from './qr';
import { useStore, useValue } from './store';

/** Outlines in a square of 24, drawn for this app. */
const icons = {
  board: 'M3 5h18v12H3zM8 21l4-4 4 4M7 13c2-4 3 0 5-2s2-3 5-2',
  eraser: 'M8 20h12M5 16l9-11 6 5-8 10H9zM10 10l6 5',
  undo: 'M9 7 4 12l5 5M4 12h10a6 6 0 0 1 6 6',
  phone: 'M5 3h4l2 5-2.6 1.8a12 12 0 0 0 5.8 5.8L16 13l5 2v4a2 2 0 0 1-2 2A16 16 0 0 1 3 5a2 2 0 0 1 2-2z',
  hangup: 'M3 14.5c0-6 18-6 18 0v2l-5 .8-.8-3.6a14 14 0 0 0-6.400 0L8 17.300l-5-.8z',
  mic: 'M12 3a3 3 0 0 1 3 3v5a3 3 0 0 1-6 0V6a3 3 0 0 1 3-3zM5 11.500a7 7 0 0 0 14 0M12 18.500V21',
  play: 'M8 5.500v13l11-6.500z',
  pause: 'M8.500 6v12M15.500 6v12',
  lock: 'M7 11h10a1.500 1.500 0 0 1 1.500 1.500v6A1.500 1.500 0 0 1 17 20H7a1.500 1.500 0 0 1-1.500-1.500v-6A1.500 1.500 0 0 1 7 11zM8.500 11V8a3.500 3.500 0 0 1 7 0v3',
  video: 'M5 6h8a2.5 2.5 0 0 1 2.5 2.5v7A2.5 2.5 0 0 1 13 18H5a2.500 2.500 0 0 1-2.500-2.500v-7A2.500 2.500 0 0 1 5 6zM15.500 11l6-3.500v9l-6-3.500',
  plus: 'M12 5v14M5 12h14',
  search: 'M17 10.500a6.500 6.500 0 1 1-13 0 6.500 6.500 0 0 1 13 0zM15.500 15.500l5 5',
  back: 'm14.500 5-7 7 7 7',
  next: 'm9.500 5 7 7-7 7',
  down: 'm5 9.500 7 7 7-7',
  mini: 'M4 5h16v14H4zM12 12h6v5h-6z',
  record: 'M19 12a7 7 0 1 1-14 0 7 7 0 0 1 14 0zM12 10.5a1.5 1.5 0 1 0 0 3 1.5 1.5 0 0 0 0-3z',
  send: 'M12 20V5M5.500 11 12 4.500 18.500 11',
  attach: 'm19.500 11.500-7.600 7.600a4.800 4.800 0 0 1-6.800-6.800l8-8a3.300 3.300 0 0 1 4.700 4.700l-7.900 7.900a1.700 1.700 0 0 1-2.400-2.400l7-7',
  move: 'M4 8h15M15 4l4 4-4 4M20 16H5M9 12l-4 4 4 4',
  people: 'M13 8a4 4 0 1 1-8 0 4 4 0 0 1 8 0zM2 20c0-8 14-8 14 0M16 4.500a4 4 0 0 1 0 7M18.500 14.500c2.500 1 3.500 3 3.500 5.500',
  me: 'M16.500 8a4.500 4.500 0 1 1-9 0 4.500 4.500 0 0 1 9 0zM4 21c0-9 16-9 16 0',
  qr: 'M4 4h6v6H4zM14 4h6v6h-6zM4 14h6v6H4zM14 14h2v2M20 14v6h-6v-1',
  link: 'M10 14a4 4 0 0 0 6 .4l3.500-3.500a4 4 0 0 0-6-6L12 6.500M14 10a4 4 0 0 0-6-.4l-3.500 3.500a4 4 0 0 0 6 6L12 17.500',
  nfc: 'M6 9.500a6 6 0 0 1 0 5M10 7a11 11 0 0 1 0 10M14 4.500a17 17 0 0 1 0 15',
  more: 'M6 12h.01M12 12h.01M18 12h.01',
  close: 'm6 6 12 12M18 6 6 18',
  file: 'M6 3h8l5 5v11a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2zM14 3v5h5',
  bookmark: 'M6.500 4h11a.5.5 0 0 1 .5.5V20l-6-4-6 4V4.500a.5.5 0 0 1 .5-.5z',
  poll: 'M5 20v-7M12 20V4M19 20v-10',
  globe: 'M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18zM3 12h18M12 3c3.500 3.500 3.500 14.500 0 18M12 3c-3.500 3.500-3.500 14.500 0 18',
  download: 'M12 4v11M6.500 10l5.500 5.500 5.500-5.500M5 20h14',
  reply: 'M9 6 4 11l5 5M4 11h9a7 7 0 0 1 7 7v1',
  edit: 'm4 20 1-5L16.500 3.500l4 4L9 19zM14 6l4 4',
  copy: 'M9 9h11v11H9zM15 9V4H4v11h5',
  trash: 'M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13M10 11v5M14 11v5',
  camera: 'M4 7h3.500L9 4.500h6L16.500 7H20a1.500 1.500 0 0 1 1.500 1.500v10A1.500 1.500 0 0 1 20 20H4a1.500 1.500 0 0 1-1.500-1.500v-10A1.500 1.500 0 0 1 4 7zM15.500 13a3.500 3.500 0 1 1-7 0 3.500 3.500 0 0 1 7 0z',
  chats: 'M4 5h16a1.500 1.500 0 0 1 1.500 1.500v9A1.500 1.500 0 0 1 20 17h-8l-5 4v-4H4a1.500 1.500 0 0 1-1.500-1.500v-9A1.500 1.500 0 0 1 4 5zM8 11h.01M12 11h.01M16 11h.01',
  settings: 'M4 7h9M19 7h1M4 17h1M11 17h9M16 4.500a2.500 2.500 0 1 1 0 5 2.500 2.500 0 0 1 0-5zM8 14.500a2.500 2.500 0 1 1 0 5 2.500 2.500 0 0 1 0-5z',
  look: 'M12 3a9 9 0 1 0 0 18c2 0 2-1.500 1.300-2.600-.8-1.400 0-2.900 1.700-2.900h2.500A3.500 3.500 0 0 0 21 12c0-5-4-9-9-9zM7.500 12h.01M10 7.800h.01M15 7.800h.01',
  block: 'M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0zM5.700 5.700l12.600 12.600',
  shield: 'M12 3l7.500 3v5.500c0 4.500-3 8-7.500 9.500-4.500-1.500-7.500-5-7.500-9.500V6zM8.500 12l2.500 2.500 4.500-5',
  info: 'M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0zM12 11v5M12 7.800v.1',
  bell: 'M6 10a6 6 0 0 1 12 0c0 5 2 6 2 7H4c0-1 2-2 2-7zM10 20.500h4',
  check: 'm5 12.500 5 5 9.500-11',
  warning: 'M12 4 2.500 20h19zM12 10v4.500M12 17.300v.2',
  up: 'm5 14.500 7-7 7 7',
  forward: 'm15 6 5 5-5 5M20 11h-9a7 7 0 0 0-7 7v1',
  choose: 'M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0zM8 12.200l2.800 2.800 5.200-5.800',
  pin: 'M8.500 3.500h7l-1 6.500 3.500 4h-12l3.500-4zM12 14v6.500',
  unpin: 'M8.500 3.500h7l-1 6.500 3.500 4h-12l3.500-4zM12 14v6.500M4 4l16 16',
  mute: 'M7.500 6.200A6 6 0 0 1 18 10c0 3 .7 4.900 1.300 6M16 17H4c0-1 2-2 2-7M10 20.500h4M4 4l16 16',
  smile: 'M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0zM8.500 14.500c1.500 2.300 5.500 2.300 7 0M9 9.500h.01M15 9.500h.01',
  keys: 'M4.500 6h15A1.500 1.500 0 0 1 21 7.500v9a1.500 1.500 0 0 1-1.500 1.500h-15A1.500 1.500 0 0 1 3 16.500v-9A1.500 1.500 0 0 1 4.500 6zM7 10h.01M10.300 10h.01M13.700 10h.01M17 10h.01M8 14h8',
} as const;

export type IconName = keyof typeof icons;

export const Icon = ({ name }: { name: IconName }) => (
  <svg class="i" viewBox="0 0 24 24" aria-hidden="true">
    <path d={icons[name]} />
  </svg>
);

type ButtonProps = Omit<JSX.IntrinsicElements['button'], 'icon' | 'label'>;

/** A square button that shows only an icon. */
export const IconButton = ({ icon, label, class: extra = 'plain', ...rest }: ButtonProps & { icon: IconName; label: string }) => (
  <button type="button" class={`sq ${extra as string}`} aria-label={label} title={label} {...rest}>
    <Icon name={icon} />
  </button>
);

const FACES = 6;

/** The picture that somebody shows, or else their initial on a colour that depends on who they are. */
export function Face({ id, name }: { id: string; name: string }) {
  const store = useStore();
  const photo = useValue((state) =>
    state.settings?.id === id ? state.settings.photo : state.overview?.people.find((entry) => entry.id === id)?.photo,
  );
  return (
    <div class={`face face-${(Number.parseInt(id.slice(0, 6), 16) || 0) % FACES}`} aria-hidden="true">
      {photo ? <img src={store.backend.pictureUrl(photo)} alt="" draggable={false} /> : initial(name)}
    </div>
  );
}

/** The number of new messages. A quiet one is not worth a look at once. */
export const Unread = ({ count, isQuiet = false }: { count: number; isQuiet?: boolean }) =>
  count > 0 ? (
    <span class={isQuiet ? 'unread quiet' : 'unread'}>
      <span aria-hidden="true">{count > 99 ? '99+' : count}</span>
      <span class="vh">{t.people.unread(count)}</span>
    </span>
  ) : null;

/** A QR code. The text next to it has to say what to do with it. */
export function QrPicture({ text, label }: { text: string; label: string }) {
  const code = useMemo(() => qrCode(text), [text]);
  return (
    <div class="qr">
      <svg viewBox={`0 0 ${code.size} ${code.size}`} role="img" aria-label={label} shape-rendering="crispEdges">
        <path fill="#15171A" d={code.path} />
      </svg>
    </div>
  );
}

/** Text of another person that cannot affect what stands next to it. */
export const Name = ({ children }: { children: string }) => <bdi>{plain(children)}</bdi>;

/** A clock until it is delivered, then one tick, and two once it was read. The text next to it says the same. */
export const DeliveryMark = ({ delivery }: { delivery: Delivery }) => (
  <svg class="tick" viewBox="0 0 18 12" aria-hidden="true">
    {delivery === 'waiting' && <path d="M14 6A5 5 0 1 1 4 6a5 5 0 0 1 10 0zM9 3.200V6l1.900 1.200" />}
    {delivery === 'delivered' && <path d="m4 6.500 3.200 3.200L14 2.300" />}
    {delivery === 'read' && <path d="m1 6.500 3.200 3.200L11 2.300M7.600 9.300l.4.4 6.800-7.400" />}
  </svg>
);

interface DialogProps {
  title: ComponentChildren;
  onClose: () => void;
  children: ComponentChildren;
  /** Takes the whole window, for pictures. */
  wide?: boolean;
}

/** The browser keeps the focus inside and gives it back at the end. */
export function Dialog({ title, onClose, children, wide = false }: DialogProps) {
  const element = useRef<HTMLDialogElement>(null);
  const heading = useId();
  useEffect(() => {
    const dialog = element.current!;
    dialog.showModal();
    return () => dialog.close();
  }, []);
  return (
    <dialog
      ref={element}
      class={wide ? 'dialog wide' : 'dialog'}
      aria-labelledby={heading}
      onCancel={(event) => {
        event.preventDefault();
        onClose();
      }}
      onClick={(event) => {
        // The dialog itself is hit only outside of its content.
        if (event.target === element.current) onClose();
      }}
    >
      <div class="sheet">
        <header>
          <h2 id={heading} tabIndex={-1} autofocus>
            {title}
          </h2>
          <IconButton icon="close" label={t.common.close} onClick={onClose} />
        </header>
        {children}
      </div>
    </dialog>
  );
}

interface ConfirmProps {
  title: string;
  text: string;
  action: string;
  onConfirm: () => void;
  onClose: () => void;
}

export const Confirm = ({ title, text, action, onConfirm, onClose }: ConfirmProps) => (
  <Dialog title={title} onClose={onClose}>
    <p>{text}</p>
    <div class="two">
      <button type="button" class="big quiet" onClick={onClose}>
        {t.common.cancel}
      </button>
      <button
        type="button"
        class="big strong"
        onClick={() => {
          onClose();
          onConfirm();
        }}
      >
        {action}
      </button>
    </div>
  </Dialog>
);

interface ChoiceProps<T extends string> {
  label: string;
  options: { value: T; label: string }[];
  value: T;
  onChange: (value: T) => void;
}

/** One of a few options, all visible. */
export const Choice = <T extends string>({ label, options, value, onChange }: ChoiceProps<T>) => (
  <div class="seg" role="group" aria-label={label}>
    {options.map((option) => (
      <button
        key={option.value}
        type="button"
        aria-pressed={option.value === value}
        onClick={() => onChange(option.value)}
      >
        {option.label}
      </button>
    ))}
  </div>
);

/** Heading of a page with the way back. */
export function PageHead({ title, children }: { title: ComponentChildren; children?: ComponentChildren }) {
  const store = useStore();
  const heading = useRef<HTMLHeadingElement>(null);
  // Someone who does not see the page has to learn that another one is open.
  useEffect(() => heading.current?.focus({ preventScroll: true }), []);
  return (
    <div class="head page">
      <IconButton icon="back" label={t.common.back} onClick={() => store.back()} />
      <h1 ref={heading} tabIndex={-1}>
        {title}
      </h1>
      {children}
    </div>
  );
}
