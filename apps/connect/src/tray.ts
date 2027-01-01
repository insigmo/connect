// Tells the icon beside the clock of a computer what it has to show.

import type { Backend } from './backend/types';
import { t } from './i18n';
import { unreadTotal } from './shelf';
import type { State, Store } from './store';

export function keepTray(store: Store, backend: Backend): () => void {
  let seen: Pick<State, 'overview' | 'shelf' | 'closeToTray'> | undefined;
  let told = '';
  const tell = () => {
    const { overview, shelf, closeToTray } = store.state;
    // Most changes of the state, such as a typed letter, cannot change the icon.
    if (seen && seen.overview === overview && seen.shelf === shelf && seen.closeToTray === closeToTray) return;
    seen = { overview, shelf, closeToTray };
    const unread = unreadTotal(overview, shelf);
    const tooltip = unread > 0 ? `Connect: ${t.people.unread(unread)}` : 'Connect';
    const state = { closeToTray, unread, tooltip, open: t.tray.open, quit: t.tray.quit };
    const said = JSON.stringify(state);
    if (said === told) return;
    told = said;
    // A system without a place for such icons is not a fault to report.
    void backend.tray(state).catch(() => {});
  };
  tell();
  return store.subscribe(tell);
}
