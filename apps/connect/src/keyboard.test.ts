import { afterEach, expect, it, vi } from 'vitest';
import { stayAboveKeyboard } from './keyboard';

class View extends EventTarget {
  height = window.innerHeight;
  offsetTop = 0;
  scale = 1;

  change(next: Partial<View>): void {
    Object.assign(this, next);
    this.dispatchEvent(new Event('resize'));
  }
}

const root = document.documentElement;
const covered = () => [root.style.getPropertyValue('--covered'), root.hasAttribute('data-keyboard')];

afterEach(() => vi.restoreAllMocks());

it('leaves room for the keyboard while it is open', () => {
  const scrolled = vi.spyOn(window, 'scrollTo').mockImplementation(() => {});
  const view = new View();
  stayAboveKeyboard(view as unknown as VisualViewport);
  view.change({ height: window.innerHeight - 336.4, offsetTop: 120 });
  expect(covered()).toEqual(['336px', true]);
  expect(scrolled).toHaveBeenCalledWith(0, 0);
  view.change({ height: window.innerHeight, offsetTop: 0 });
  expect(covered()).toEqual(['0px', false]);
  expect(scrolled).toHaveBeenCalledTimes(1);
});

it('does not take magnifying for a keyboard', () => {
  const view = new View();
  stayAboveKeyboard(view as unknown as VisualViewport);
  view.change({ height: window.innerHeight / 2, scale: 2 });
  expect(covered()).toEqual(['0px', false]);
});
