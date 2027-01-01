// Folders of conversations, and the row that narrows the list down to one of them.

import { useState } from 'preact/hooks';
import { t } from '../i18n';
import type { View } from '../shelf';
import { useStore, useValue } from '../store';
import { Dialog, IconButton } from '../ui';

/** A name that is longer does not fit the row. */
const NAME_LEN = 24;

export function FolderRow({ view, onView }: { view: View; onView: (view: View) => void }) {
  const folders = useValue((state) => state.shelf.folders);
  const views: [View, string][] = [
    ['all', t.folders.all],
    ['online', t.folders.online],
    ...folders.map(({ name }): [View, string] => [`folder:${name}`, name]),
  ];
  return (
    <div class="seg views" role="group" aria-label={t.folders.title}>
      {views.map(([value, label]) => (
        <button key={value} type="button" aria-pressed={value === view} onClick={() => onView(value)}>
          <bdi>{label}</bdi>
        </button>
      ))}
    </div>
  );
}

/** Puts one conversation into folders, and makes and removes them. */
export function FoldersDialog({ talk, onClose }: { talk: string; onClose: () => void }) {
  const store = useStore();
  const folders = useValue((state) => state.shelf.folders);
  const [name, setName] = useState('');
  const add = (event: Event) => {
    event.preventDefault();
    const wanted = name.trim();
    if (!wanted || folders.some((folder) => folder.name === wanted)) return;
    store.toggleInFolder(wanted, talk);
    setName('');
  };
  return (
    <Dialog title={t.folders.title} onClose={onClose}>
      {folders.map((folder) => (
        <div key={folder.name} class="toggle">
          <label>
            <input type="checkbox" checked={folder.talks.includes(talk)} onChange={() => store.toggleInFolder(folder.name, talk)} />
            <bdi>{folder.name}</bdi>
          </label>
          <IconButton icon="trash" label={t.folders.remove(folder.name)} onClick={() => store.removeFolder(folder.name)} />
        </div>
      ))}
      <form class="stack tight" onSubmit={add}>
        <input
          class="field"
          maxLength={NAME_LEN}
          aria-label={t.folders.name}
          placeholder={t.folders.name}
          value={name}
          onInput={(event) => setName(event.currentTarget.value)}
        />
        <button type="submit" class="big quiet" disabled={!name.trim()}>
          {t.folders.add}
        </button>
      </form>
    </Dialog>
  );
}
