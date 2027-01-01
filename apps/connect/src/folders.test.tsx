// Folders of conversations.

import { act } from 'preact/test-utils';
import { describe, expect, it } from 'vitest';
import { t } from './i18n';
import { emptyShelf, inView, withFolder, without } from './shelf';
import { person, place, press, settle, show, standIn } from './stand-in';

describe('folders', () => {
  it('holds what was put into it until it is taken out', () => {
    const made = withFolder([], 'Дом', 'a');
    expect(made).toEqual([{ name: 'Дом', talks: ['a'] }]);
    expect(withFolder(made, 'Дом', 'b')[0]!.talks).toEqual(['a', 'b']);
    expect(withFolder(made, 'Дом', 'a')[0]!.talks).toEqual([]);
    expect(without({ ...emptyShelf, folders: made }, 'a').folders[0]!.talks).toEqual([]);
    expect(inView([person], 'folder:Дом', made)).toEqual([]);
  });

  it('narrows the list down and is remembered', async () => {
    const { backend, sent } = standIn({ people: [{ ...person, online: false }] });
    const store = await show(backend);
    await press(t.folders.online);
    expect(place.textContent).toContain(t.folders.nobody);
    expect(place.textContent).not.toContain(person.name);

    await act(async () => store.toggleInFolder('Дача', person.id));
    await settle();
    await press('Дача');
    expect(place.textContent).toContain(person.name);

    await act(async () => store.saveShelf());
    expect(sent('saveShelf').at(-1)).toMatchObject([{ folders: [{ name: 'Дача', talks: [person.id] }] }]);

    // Removed while it is shown, it leaves everything.
    await act(async () => store.removeFolder('Дача'));
    await settle();
    expect(place.textContent).toContain(person.name);
  });
});
