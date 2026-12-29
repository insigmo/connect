import { useEffect, useRef } from 'preact/hooks';
import { needsHold } from './platform';

/** How long a finger stays, in milliseconds. */
export const HOLD = 450;
/** A finger that moves further, in pixels, scrolls. */
const SLACK = 10;

/**
 * A long press on iOS, whose webview has no `contextmenu`. Android and computers
 * have it, so there nothing happens here.
 */
export function useHold(onHold: () => void) {
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const start = useRef({ x: 0, y: 0 });
  const isHeld = useRef(false);
  const stop = () => clearTimeout(timer.current);
  useEffect(() => stop, []);
  return {
    onTouchStart: (event: TouchEvent) => {
      stop();
      isHeld.current = false;
      const [touch] = event.touches;
      const isLink = event.target instanceof Element && event.target.closest('.link-in-text');
      if (!needsHold() || !touch || event.touches.length > 1 || isLink) return;
      start.current = { x: touch.clientX, y: touch.clientY };
      timer.current = setTimeout(() => {
        isHeld.current = true;
        onHold();
      }, HOLD);
    },
    onTouchMove: ({ touches: [touch] }: TouchEvent) => {
      const { x, y } = start.current;
      if (!touch || Math.hypot(touch.clientX - x, touch.clientY - y) > SLACK) stop();
    },
    onTouchEnd: (event: TouchEvent) => {
      stop();
      // Otherwise the end of the press would also open the picture under the finger.
      if (isHeld.current) event.preventDefault();
    },
    onTouchCancel: stop,
  };
}
