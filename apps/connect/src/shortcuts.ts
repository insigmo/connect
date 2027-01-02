// The few key combinations that the user can choose. The others are fixed, see ./keys.ts.

export type Action = 'next' | 'previous' | 'search' | 'lock';

export const ACTIONS: Action[] = ['next', 'previous', 'search', 'lock'];

/** An empty text means that nothing is set. Command and control are the same key here. */
export type Shortcuts = Record<Action, string>;

export const DEFAULTS: Shortcuts = { next: 'Alt+ArrowDown', previous: 'Alt+ArrowUp', search: 'Ctrl+KeyK', lock: 'Ctrl+KeyL' };

const KEY = 'shortcuts';
const MODIFIER = /^(Control|Shift|Alt|Meta|OS)(Left|Right)?$/;

/**
 * The combination that was pressed, or null if it cannot be one: a letter alone is
 * written, not taken as a command.
 */
export function chordOf(event: KeyboardEvent): string | null {
  const { key, altKey, shiftKey } = event;
  // Some keyboards on a screen say which arrow it was, but not where the key lies.
  const code = event.code || (/^(Arrow|F\d)/.test(key) ? key : '');
  const isCommand = event.ctrlKey || event.metaKey;
  if (!code || MODIFIER.test(code)) return null;
  if (!isCommand && !altKey && !/^F\d{1,2}$/.test(code)) return null;
  return [isCommand && 'Ctrl', altKey && 'Alt', shiftKey && 'Shift', code].filter(Boolean).join('+');
}

export function savedShortcuts(): Shortcuts {
  const shortcuts = { ...DEFAULTS };
  try {
    const saved = JSON.parse(localStorage.getItem(KEY) ?? '{}') as Partial<Record<Action, unknown>>;
    for (const action of ACTIONS) {
      const chord = saved[action];
      if (typeof chord === 'string') shortcuts[action] = chord;
    }
  } catch {
    // What cannot be read is as if nothing had been chosen.
  }
  return shortcuts;
}

export function saveShortcuts(shortcuts: Shortcuts): void {
  if (ACTIONS.every((action) => shortcuts[action] === DEFAULTS[action])) localStorage.removeItem(KEY);
  else localStorage.setItem(KEY, JSON.stringify(shortcuts));
}

/** A combination means one thing, so whoever had it before loses it. */
export function rebind(shortcuts: Shortcuts, action: Action, chord: string): Shortcuts {
  const next = { ...shortcuts };
  for (const other of ACTIONS) if (next[other] === chord) next[other] = '';
  next[action] = chord;
  return next;
}

const NAMES: Record<string, string> = { ArrowDown: '↓', ArrowUp: '↑', ArrowLeft: '←', ArrowRight: '→' };

/** As the keys are labelled, with the signs of a Mac there. */
export function spell(chord: string, isMac: boolean): string {
  return chord
    .split('+')
    .map((part) => {
      if (isMac && part === 'Ctrl') return '⌘';
      if (isMac && part === 'Alt') return '⌥';
      if (isMac && part === 'Shift') return '⇧';
      return NAMES[part] ?? part.replace(/^(Key|Digit)/, '');
    })
    .join(' ');
}
