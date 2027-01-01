import { useEffect, useRef } from 'preact/hooks';
import type { Point } from './menu';
import { needsHold } from './platform';

/** How long a finger stays, in milliseconds. */
export const HOLD = 450;
/** A finger that moves further, in pixels, scrolls. */
const SLACK = 10;
/** How far a swipe goes at most, and from where on it counts. */
const REACH = 72;
const ENOUGH = 48;
/** Two taps within this time and distance are one double tap. */
export const DOUBLE_TAP = 300;
const SAME_PLACE = 30;

interface Touches {
  onSwipe?: (() => void) | undefined;
  onDoubleTap?: (() => void) | undefined;
}

/**
 * A long press on iOS, whose webview has no `contextmenu`; Android and computers
 * have it. And on every touch screen a swipe to the left and two quick taps.
 */
export function useHold(onHold: (at: Point) => void, { onSwipe, onDoubleTap }: Touches = {}) {
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const start = useRef({ x: 0, y: 0 });
  const isHeld = useRef(false);
  /** The finger has moved, or it began on something with a meaning of its own. */
  const isTap = useRef(false);
  const lastTap = useRef({ x: 0, y: 0, at: 0 });
  const pulled = useRef<number | null>(null);
  const pull = (element: EventTarget | null, by: number | null) => {
    if (by === null && pulled.current === null) return;
    pulled.current = by;
    const { style, parentElement: row } = element as HTMLElement;
    style.transform = by === null ? '' : `translateX(${by}px)`;
    // The sign beside the message appears by as much.
    row?.style.setProperty('--pulled', String(by === null ? 0 : Math.min(1, -by / ENOUGH)));
  };
  const stop = () => clearTimeout(timer.current);
  useEffect(() => stop, []);
  return {
    onTouchStart: (event: TouchEvent) => {
      stop();
      isHeld.current = false;
      const [touch] = event.touches;
      const isOn = (what: string) => event.target instanceof Element && event.target.closest(what) !== null;
      pull(event.currentTarget, null);
      isTap.current = event.touches.length === 1 && !isOn('button, [role="slider"]');
      if (!touch) return;
      start.current = { x: touch.clientX, y: touch.clientY };
      if (!needsHold() || event.touches.length > 1 || isOn('.link-in-text')) return;
      timer.current = setTimeout(() => {
        isHeld.current = true;
        onHold(start.current);
      }, HOLD);
    },
    onTouchMove: (event: TouchEvent) => {
      const [touch] = event.touches;
      const x = (touch?.clientX ?? 0) - start.current.x;
      const y = (touch?.clientY ?? 0) - start.current.y;
      if (!touch || Math.hypot(x, y) > SLACK) {
        stop();
        isTap.current = false;
      }
      if (!touch || !onSwipe || isHeld.current) return;
      // Who has begun to scroll goes on scrolling.
      if (pulled.current === null && !(x < -SLACK && Math.abs(x) > 2 * Math.abs(y))) return;
      pull(event.currentTarget, Math.max(-REACH, Math.min(0, x)));
    },
    onTouchEnd: (event: TouchEvent) => {
      stop();
      // Otherwise the end of the press would also open the picture under the finger.
      if (isHeld.current || pulled.current !== null) event.preventDefault();
      if (pulled.current !== null) {
        // After a quick swipe only the end tells how far the finger went.
        const end = event.changedTouches?.[0]?.clientX;
        const x = end === undefined ? pulled.current : end - start.current.x;
        if (x <= -ENOUGH) onSwipe?.();
      } else if (isTap.current && !isHeld.current && onDoubleTap) {
        const { x, y } = start.current;
        const { at, ...before } = lastTap.current;
        const now = Date.now();
        const isSecond = now - at < DOUBLE_TAP && Math.hypot(x - before.x, y - before.y) < SAME_PLACE;
        lastTap.current = { x, y, at: isSecond ? 0 : now };
        if (isSecond) {
          event.preventDefault();
          onDoubleTap();
        }
      }
      pull(event.currentTarget, null);
    },
    onTouchCancel: (event: TouchEvent) => {
      stop();
      pull(event.currentTarget, null);
    },
  };
}
