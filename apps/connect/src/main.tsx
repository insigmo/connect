import { render } from 'preact';
import type { Backend } from './backend/types';
import { App } from './app';
import { stayAboveKeyboard } from './keyboard';
import { lookNative } from './platform';
import { Store, setStore } from './store';
import { keepTray } from './tray';

declare const __DEMO__: boolean;

async function chooseBackend(): Promise<Backend> {
  // The build replaces the constant, so a real build does not contain the demo.
  if (__DEMO__) return (await import('./backend/fake')).backend;
  return (await import('./backend/tauri')).backend;
}

const backend = await chooseBackend();
// The app names the conversation of a window that is given up to one.
const solo = (window as { connectTalk?: string }).connectTalk ?? null;
const store = new Store(backend, solo);
setStore(store);
if (!backend.isPhone() && solo === null) keepTray(store, backend);
// Android asks this at every press of its back button or the gesture for it.
Object.assign(window, { connectBack: () => store.closeLast() });
lookNative();
stayAboveKeyboard();
render(<App />, document.getElementById('app')!);
void store.start().catch(() => store.set({ status: { phase: 'failed', code: 'internal' } }));
