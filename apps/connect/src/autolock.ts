// Locks the app by itself once nobody has touched it for a while.

const KEY = 'autolock';
/** When the app was last touched, shared by its windows. */
const TOUCHED = 'touchedAt';
const DEFAULT = 5;
const LOOK_EVERY_MS = 5000;

/** The choices, in minutes. Zero means never. */
export const AUTOLOCK_MINUTES = [1, 5, 15, 60, 0];

export function savedAutolock(): number {
  const saved = Number(localStorage.getItem(KEY) ?? DEFAULT);
  return AUTOLOCK_MINUTES.includes(saved) ? saved : DEFAULT;
}

export const saveAutolock = (minutes: number) => localStorage.setItem(KEY, String(minutes));

/**
 * Calls `lock` when nobody has touched the app for the chosen time, except while
 * `isBusy`. Returns how to stop.
 */
export function watchIdle(isBusy: () => boolean, lock: () => void): () => void {
  let touchedAt = 0;
  // Whoever works in another window of the app is there as well.
  const lastTouch = () => Math.max(touchedAt, Number(localStorage.getItem(TOUCHED)) || 0);
  const mark = () => {
    const now = Date.now();
    // Not at every step of the wheel.
    if (now - touchedAt > 1000) localStorage.setItem(TOUCHED, String(now));
    touchedAt = now;
  };
  mark();
  const look = () => {
    const minutes = savedAutolock();
    if (isBusy()) mark();
    else if (minutes > 0 && Date.now() - lastTouch() >= minutes * 60_000) {
      mark();
      lock();
    }
  };
  // A device that has slept must lock before the first touch counts.
  const touch = () => {
    look();
    mark();
  };
  const touches = ['pointerdown', 'keydown', 'wheel'];
  for (const type of touches) addEventListener(type, touch, true);
  document.addEventListener('visibilitychange', look);
  const timer = setInterval(look, LOOK_EVERY_MS);
  return () => {
    for (const type of touches) removeEventListener(type, touch, true);
    document.removeEventListener('visibilitychange', look);
    clearInterval(timer);
  };
}
