import { BackendError } from '../backend/types';
import { ru, type Texts } from './ru';

/** The texts in use. There is one language so far. */
export const t: Texts = ru;

/** What to tell the user about a failed command. */
export function errorText(error: unknown): string {
  const code = error instanceof BackendError ? error.code : 'internal';
  return t.errors[code] ?? t.errorFallback;
}
