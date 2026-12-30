export type Platform = 'android' | 'ios' | 'computer';

/** What the interface has to look like. An iPad says that it is a Mac, but no Mac has a touch screen. */
export function platformOf(userAgent: string, touchPoints: number): Platform {
  if (/\bAndroid\b/.test(userAgent)) return 'android';
  if (/\b(iPhone|iPad|iPod)\b/.test(userAgent)) return 'ios';
  if (/\bMacintosh\b/.test(userAgent) && touchPoints > 1) return 'ios';
  return 'computer';
}

/** Tells `styles.css` where the app runs. */
export function lookNative(): void {
  const platform = platformOf(navigator.userAgent, navigator.maxTouchPoints);
  if (platform === 'computer') return;
  document.documentElement.dataset.platform = platform;
  // Without a listener the webview of iOS never shows that something is pressed.
  document.addEventListener('touchstart', () => {}, { passive: true });
}

/** Whether the user has a mouse, and so most likely a keyboard with real keys. */
export const hasKeyboard = () => matchMedia('(pointer: fine)').matches;

/** Whether a long press opens no menu by itself. */
export const needsHold = () => document.documentElement.dataset.platform === 'ios';
