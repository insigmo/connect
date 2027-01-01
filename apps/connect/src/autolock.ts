// Locks the app by itself once nobody has touched it for a while.

const KEY = 'autolock';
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
  let touchedAt = Date.now();
  const look = () => {
    const minutes = savedAutolock();
    if (isBusy()) touchedAt = Date.now();
    else if (minutes > 0 && Date.now() - touchedAt >= minutes * 60_000) {
      touchedAt = Date.now();
      lock();
    }
  };
  // A device that has slept must lock before the first touch counts.
  const touch = () => {
    look();
    touchedAt = Date.now();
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
