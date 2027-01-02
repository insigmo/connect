import { useEffect, useRef, useState } from 'preact/hooks';
import type { Drawn, Stroke } from '../backend/types';
import { t } from '../i18n';
import { useStore, useValue } from '../store';
import { groupKey } from '../talk';
import { Confirm, Icon, IconButton, PageHead } from '../ui';

/** The size of the board in its own units, the same as the Rust side has. */
const WIDTH = 1600;
const HEIGHT = 1200;
const MOST_POINTS = 1000;
/** Points closer than this add nothing to a line. */
const LEAST_STEP = 4;
/** How far from a line the eraser still takes it. */
const REACH = 16;
/** The board is white in every theme, so that a line looks the same to everybody. */
export const COLORS = ['#15171a', '#d32f2f', '#1e64d8', '#2e7d32', '#e07b00', '#7b3fc4'];
const THICKNESS = [4, 10, 24];

type Point = [number, number];

const path = (points: Point[]) =>
  // A single point is drawn as a line of no length, which has round ends.
  `M${points.map(([x, y]) => `${x} ${y}`).join('L')}${points.length === 1 ? `L${points[0]![0]} ${points[0]![1]}` : ''}`;

function distance([x, y]: Point, [ax, ay]: Point, [bx, by]: Point): number {
  const [dx, dy] = [bx - ax, by - ay];
  const length = dx * dx + dy * dy;
  const along = length === 0 ? 0 : Math.max(0, Math.min(1, ((x - ax) * dx + (y - ay) * dy) / length));
  return Math.hypot(x - ax - along * dx, y - ay - along * dy);
}

const isHit = (point: Point, { points, width }: Stroke) =>
  points.some((from, index) => distance(point, from, points[index + 1] ?? from) <= REACH + width / 2);

function spot(event: PointerEvent): Point {
  const box = (event.currentTarget as Element).getBoundingClientRect();
  const within = (value: number, most: number) => Math.round(Math.min(most, Math.max(0, value * most)));
  return [within((event.clientX - box.left) / box.width, WIDTH), within((event.clientY - box.top) / box.height, HEIGHT)];
}

/** The board of a group, which everybody in it draws on. */
export function BoardPage({ group: id }: { group: string }) {
  const store = useStore();
  const { backend } = store;
  const group = useValue((state) => state.overview?.groups.find((entry) => entry.id === id));
  const isLocked = useValue((state) => state.status.phase === 'ready' && state.status.locked);
  const [drawn, setDrawn] = useState<Drawn[]>([]);
  /** Drawn here and not yet read back. */
  const [sent, setSent] = useState<Stroke[]>([]);
  const [color, setColor] = useState(0);
  const [thickness, setThickness] = useState(1);
  const [isErasing, setErasing] = useState(false);
  const [isClearing, setClearing] = useState(false);
  // Pointers move faster than the screen is drawn, so the line is not kept in state.
  const line = useRef<Point[] | null>(null);
  const taken = useRef<Set<string> | null>(null);
  const [, setStep] = useState(0);
  const redraw = () => setStep((step) => step + 1);

  const read = () => store.attempt(backend.groupBoard(id).then(setDrawn));
  useEffect(() => {
    void read();
    return store.onConversation((changed) => void (changed === groupKey(id) && read()));
  }, [id]);
  useEffect(() => {
    if (!group) store.closePages();
  }, [!group]);
  if (!group) return null;

  const canDraw = !isLocked && group.standing === 'joined';
  const width = THICKNESS[thickness]!;
  const shown = drawn.filter((stroke) => !taken.current?.has(stroke.id));

  const send = async (points: Point[]) => {
    const stroke = { color, width, points };
    setSent((others) => [...others, stroke]);
    await store.attempt(backend.drawOnBoard(id, stroke));
    await read();
    setSent((others) => others.filter((other) => other !== stroke));
  };
  const take = async (ids: string[]) => {
    if (ids.length) await store.attempt(backend.eraseFromBoard(id, ids));
    await read();
  };
  const eraseAt = (point: Point) => {
    for (const stroke of shown) if (isHit(point, stroke)) taken.current!.add(stroke.id);
    redraw();
  };

  const down = (event: PointerEvent) => {
    if (!canDraw || event.button !== 0) return;
    event.preventDefault();
    (event.currentTarget as Element).setPointerCapture?.(event.pointerId);
    if (isErasing) {
      taken.current = new Set();
      eraseAt(spot(event));
    } else {
      line.current = [spot(event)];
      redraw();
    }
  };
  const move = (event: PointerEvent) => {
    if (taken.current) return eraseAt(spot(event));
    const points = line.current;
    if (!points) return;
    const next = spot(event);
    const last = points[points.length - 1]!;
    if (Math.hypot(next[0] - last[0], next[1] - last[1]) < LEAST_STEP) return;
    points.push(next);
    if (points.length === MOST_POINTS) {
      void send(points);
      line.current = [next];
    }
    redraw();
  };
  const up = async () => {
    const [points, ids] = [line.current, taken.current];
    line.current = null;
    if (points) void send(points);
    if (ids) {
      await take([...ids]);
      taken.current = null;
      redraw();
    }
  };

  const lastOwn = [...drawn].reverse().find((stroke) => stroke.mine);
  return (
    <>
      <PageHead title={t.board.title} />
      <div class="board-page">
        {canDraw && (
          <div class="board-tools" role="toolbar" aria-label={t.board.tools}>
            {/* Each row is a group, so that a narrow screen breaks between them. */}
            <div>
              {COLORS.map((value, index) => (
                <button
                  key={value}
                  type="button"
                  class="sq plain"
                  aria-label={t.board.colors[index]}
                  title={t.board.colors[index]}
                  aria-pressed={!isErasing && color === index}
                  onClick={() => {
                    setColor(index);
                    setErasing(false);
                  }}
                >
                  <span class="swatch" style={{ background: value }} />
                </button>
              ))}
            </div>
            <div>
              {THICKNESS.map((value, index) => (
                <button
                  key={value}
                  type="button"
                  class="sq plain"
                  aria-label={t.board.widths[index]}
                  title={t.board.widths[index]}
                  aria-pressed={thickness === index}
                  onClick={() => setThickness(index)}
                >
                  <span class="dot" style={{ width: `${6 + index * 6}px`, height: `${6 + index * 6}px` }} />
                </button>
              ))}
              <IconButton icon="eraser" label={t.board.eraser} aria-pressed={isErasing} onClick={() => setErasing(!isErasing)} />
              <IconButton icon="undo" label={t.board.undo} disabled={!lastOwn} onClick={() => void take([lastOwn!.id])} />
              <IconButton icon="trash" label={t.board.clear} disabled={drawn.length === 0} onClick={() => setClearing(true)} />
            </div>
          </div>
        )}
        <div class="board-frame">
          <svg
            class="board"
            viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
            role="img"
            aria-label={t.board.canvas(shown.length)}
            onPointerDown={down}
            onPointerMove={move}
            onPointerUp={() => void up()}
            onPointerCancel={() => void up()}
          >
            {[...shown, ...sent, ...(line.current ? [{ color, width, points: line.current }] : [])].map((stroke, index) => (
              <path
                key={index}
                d={path(stroke.points)}
                fill="none"
                stroke={COLORS[stroke.color] ?? COLORS[0]}
                stroke-width={stroke.width}
                stroke-linecap="round"
                stroke-linejoin="round"
              />
            ))}
          </svg>
        </div>
        <p class="hint board-hint">
          <Icon name="people" />
          {t.board.hint}
        </p>
      </div>
      {isClearing && (
        <Confirm
          title={t.board.clearTitle}
          text={t.board.clearText}
          action={t.board.clear}
          onConfirm={() => void take(drawn.map((stroke) => stroke.id))}
          onClose={() => setClearing(false)}
        />
      )}
    </>
  );
}
