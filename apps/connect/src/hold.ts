import { useEffect, useRef } from 'preact/hooks';
import { needsHold } from './platform';

/** How long a finger stays, in milliseconds. */
export const HOLD = 450;
/** A finger that moves further, in pixels, scrolls. */
const SLACK = 10;
/** How far a swipe goes at most, and from where on it counts. */
const REACH = 72;
const ENOUGH = 48;

/**
 * A long press on iOS, whose webview has no `contextmenu`; Android and computers
 * have it. And a swipe to the left, on every touch screen.
 */
export function useHold(onHold: () => void, onSwipe?: () => void) {
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const start = useRef({ x: 0, y: 0 });
  const isHeld = useRef(false);
  const pulled = useRef<number | null>(null);
  const letGo = (element: EventTarget | null) => {
    if (pulled.current !== null) (element as HTMLElement).style.transform = '';
    pulled.current = null;
  };
  const stop = () => clearTimeout(timer.current);
  useEffect(() => stop, []);
  return {
    onTouchStart: (event: TouchEvent) => {
      stop();
      isHeld.current = false;
      const [touch] = event.touches;
      const isLink = event.target instanceof Element && event.target.closest('.link-in-text');
      letGo(event.currentTarget);
      if (!touch) return;
      start.current = { x: touch.clientX, y: touch.clientY };
      if (!needsHold() || event.touches.length > 1 || isLink) return;
      timer.current = setTimeout(() => {
        isHeld.current = true;
        onHold();
      }, HOLD);
    },
    onTouchMove: (event: TouchEvent) => {
      const [touch] = event.touches;
      const x = (touch?.clientX ?? 0) - start.current.x;
      const y = (touch?.clientY ?? 0) - start.current.y;
      if (!touch || Math.hypot(x, y) > SLACK) stop();
      if (!touch || !onSwipe || isHeld.current) return;
      // Who has begun to scroll goes on scrolling.
      if (pulled.current === null && !(x < -SLACK && Math.abs(x) > 2 * Math.abs(y))) return;
      pulled.current = Math.max(-REACH, Math.min(0, x));
      (event.currentTarget as HTMLElement).style.transform = `translateX(${pulled.current}px)`;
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
      }
      letGo(event.currentTarget);
    },
    onTouchCancel: (event: TouchEvent) => {
      stop();
      letGo(event.currentTarget);
    },
  };
}
