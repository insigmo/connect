// A menu: next to the pointer where there is room, at the bottom of a small screen.

import type { ComponentChildren } from 'preact';
import { useEffect, useLayoutEffect, useRef } from 'preact/hooks';
import { t } from './i18n';
import { useStore } from './store';
import { Icon, type IconName } from './ui';

export interface Point {
  x: number;
  y: number;
}

/** Distance in pixels from the edge of the window. */
const EDGE = 8;

export const pointOf = (event: MouseEvent): Point => {
  // The menu key of a keyboard has no place of its own.
  if (event.clientX > 0 || event.clientY > 0) return { x: event.clientX, y: event.clientY };
  const { left, bottom } = (event.currentTarget as Element).getBoundingClientRect();
  return { x: left, y: bottom };
};

interface MenuProps {
  /** Says what the menu is about to those who do not see where it is. */
  label: string;
  at: Point;
  onClose: () => void;
  children: ComponentChildren;
}

/** The browser keeps the focus inside and gives it back at the end. */
export function Menu({ label, at, onClose, children }: MenuProps) {
  const element = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const dialog = element.current!;
    dialog.showModal();
    return () => dialog.close();
  }, []);
  // The size is known once it is shown, and the user sees only the result.
  useLayoutEffect(() => {
    const dialog = element.current!;
    const place = () => {
      const { offsetWidth: width, offsetHeight: height } = dialog;
      const isAbove = at.y + height + EDGE > innerHeight && at.y - height > EDGE;
      const top = isAbove ? at.y - height : Math.min(at.y, innerHeight - height - EDGE);
      dialog.style.setProperty('--left', `${Math.max(EDGE, Math.min(at.x, innerWidth - width - EDGE))}px`);
      dialog.style.setProperty('--top', `${Math.max(EDGE, top)}px`);
    };
    const observer = new ResizeObserver(place);
    observer.observe(dialog);
    return () => observer.disconnect();
  }, []);

  const step = (event: KeyboardEvent) => {
    const direction = event.key === 'ArrowDown' ? 1 : event.key === 'ArrowUp' ? -1 : 0;
    if (direction === 0) return;
    event.preventDefault();
    const items = [...element.current!.querySelectorAll<HTMLElement>('.menu button')];
    const index = items.indexOf(document.activeElement as HTMLElement);
    const next = index < 0 && direction < 0 ? items.length - 1 : (index + direction + items.length) % items.length;
    items[next]?.focus();
  };
  return (
    <dialog
      ref={element}
      class="dialog popup"
      aria-label={label}
      onKeyDown={step}
      onCancel={(event) => {
        event.preventDefault();
        onClose();
      }}
      onContextMenu={(event) => {
        event.preventDefault();
        if (event.target === element.current) onClose();
      }}
      onClick={(event) => {
        // The dialog itself is hit only outside of its content.
        if (event.target === element.current) onClose();
      }}
    >
      <div class="sheet" tabIndex={-1} autofocus>
        {children}
        <button type="button" class="vh" onClick={onClose}>
          {t.common.close}
        </button>
      </div>
    </dialog>
  );
}

interface ItemProps {
  icon: IconName;
  children: ComponentChildren;
  onClick: () => void;
  /** It takes something away. */
  isGrave?: boolean;
}

export const MenuItem = ({ icon, children, onClick, isGrave = false }: ItemProps) => (
  <li>
    <button type="button" class={isGrave ? 'grave' : undefined} onClick={onClick}>
      <Icon name={icon} />
      {children}
    </button>
  </li>
);

/** While `isOpen`, the escape key and the back button do this first. */
export function useCloser(isOpen: boolean, onClose: () => void) {
  const store = useStore();
  const latest = useRef(onClose);
  latest.current = onClose;
  // At once, because the key may follow the one that has opened it.
  useLayoutEffect(() => (isOpen ? store.onClose(() => latest.current()) : undefined), [isOpen]);
}
