import { BackendError } from '../backend/types';
import { en } from './en';
import { ru, type Texts } from './ru';

export type Language = 'system' | 'ru' | 'en';

const KEY = 'language';

export function chosenLanguage(): Language {
  const saved = localStorage.getItem(KEY);
  return saved === 'ru' || saved === 'en' ? saved : 'system';
}

/** Russian where the system speaks it, English everywhere else. */
export const spoken = (tag: string): 'ru' | 'en' => (/^ru\b/i.test(tag) ? 'ru' : 'en');

const chosen = chosenLanguage();

/** The texts in use. They stay for as long as the window lives. */
export const t: Texts = (chosen === 'system' ? spoken(navigator.language) : chosen) === 'ru' ? ru : en;

document.documentElement.lang = t.locale;

/** Saves the choice and starts the interface again: many texts are read only once. */
export function chooseLanguage(language: Language): void {
  if (language === chosenLanguage()) return;
  if (language === 'system') localStorage.removeItem(KEY);
  else localStorage.setItem(KEY, language);
  location.reload();
}

/** What to tell the user about a failed command. */
export function errorText(error: unknown): string {
  const code = error instanceof BackendError ? error.code : 'internal';
  return t.errors[code] ?? t.errorFallback;
}
