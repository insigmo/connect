// The board of a group.

import { act } from 'preact/test-utils';
import { describe, expect, it } from 'vitest';
import type { Drawn, Group } from './backend/types';
import { t } from './i18n';
import { place, press, settle, show, standIn } from './stand-in';

const group: Group = {
  id: 'ee'.repeat(32),
  name: 'Поход',
  standing: 'joined',
  role: 'creator',
  invitedBy: [],
  members: [],
  unread: 0,
  last: null,
  addedAt: 1,
  saved: false,
  pinned: null,
  rules: { slowSeconds: 0, maxFileBytes: 0, words: [], welcome: '', banned: [], channels: [] },
};

const theirs: Drawn = { id: 'a1', mine: false, color: 1, width: 10, points: [[100, 100], [700, 100]] };
const own: Drawn = { id: 'b2', mine: true, color: 0, width: 10, points: [[100, 600], [700, 600]] };

async function open(standing: Group['standing'] = 'joined') {
  let board = [theirs, own];
  const { backend, sent } = standIn({ groups: [{ ...group, standing }] }, [], {
    groupBoard: async () => board,
    drawOnBoard: async (_group, stroke) => void (board = [...board, { ...stroke, id: 'c3', mine: true }]),
    eraseFromBoard: async (_group, ids) => void (board = board.filter((stroke) => !ids.includes(stroke.id))),
  });
  const store = await show(backend);
  await act(async () => store.open({ kind: 'board', group: group.id }));
  await settle();
  const canvas = place.querySelector<SVGSVGElement>('.board')!;
  // As large as its own units, so that a point of the screen is one of the board.
  canvas.getBoundingClientRect = () => ({ left: 0, top: 0, width: 1600, height: 1200 }) as DOMRect;
  const pointer = async (type: string, x: number, y: number) => {
    const name = `on${type}` in canvas ? type : `Pointer${type.slice(7).replace(/^./, (first) => first.toUpperCase())}`;
    await act(async () => void canvas.dispatchEvent(new MouseEvent(name, { bubbles: true, button: 0, clientX: x, clientY: y })));
    await settle();
  };
  const lines = () => [...canvas.querySelectorAll('path')].map((path) => path.getAttribute('d'));
  return { sent, pointer, lines };
}

describe('the board', () => {
  it('sends a line once it is drawn', async () => {
    const { sent, pointer, lines } = await open();
    expect(lines()).toHaveLength(2);
    await press(t.board.colors[2]!);
    await press(t.board.widths[2]!);
    await pointer('pointerdown', 10, 20);
    await pointer('pointermove', 11, 21);
    await pointer('pointermove', 60, 80);
    // Seen while it is drawn.
    expect(lines().at(-1)).toBe('M10 20L60 80');
    expect(sent('drawOnBoard')).toEqual([]);
    await pointer('pointerup', 60, 80);
    expect(sent('drawOnBoard')).toEqual([[group.id, { color: 2, width: 24, points: [[10, 20], [60, 80]] }]]);
    expect(lines()).toHaveLength(3);
  });

  it('erases what the eraser touches, takes back the own line and clears', async () => {
    const { sent, pointer, lines } = await open();
    await press(t.board.eraser);
    await pointer('pointerdown', 400, 105);
    await pointer('pointerup', 400, 105);
    expect(sent('eraseFromBoard')).toEqual([[group.id, ['a1']]]);
    expect(sent('drawOnBoard')).toEqual([]);
    expect(lines()).toHaveLength(1);

    await press(t.board.undo);
    expect(sent('eraseFromBoard').at(-1)).toEqual([group.id, ['b2']]);
    expect(lines()).toHaveLength(0);
  });

  it('asks before it is cleared', async () => {
    const { sent } = await open();
    await press(t.board.clear);
    expect(sent('eraseFromBoard')).toEqual([]);
    const confirm = [...place.querySelectorAll('button')].find((entry) => entry.classList.contains('strong'))!;
    await act(async () => confirm.click());
    await settle();
    expect(sent('eraseFromBoard')).toEqual([[group.id, ['a1', 'b2']]]);
  });

  it('is only looked at by somebody who has left', async () => {
    const { sent, pointer, lines } = await open('gone');
    expect(place.querySelector('.board-tools')).toBeNull();
    await pointer('pointerdown', 10, 10);
    await pointer('pointerup', 10, 10);
    expect(sent('drawOnBoard')).toEqual([]);
    expect(lines()).toHaveLength(2);
  });
});
