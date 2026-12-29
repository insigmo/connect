import { afterEach, expect, it, vi } from 'vitest';
import { stayAboveKeyboard } from './keyboard';

const FULL = 874;

class View extends EventTarget {
  height = FULL;
  pageTop = 0;
  scale = 1;

  change(next: Partial<View>): void {
    Object.assign(this, next);
    // As on an iPhone.
    window.innerHeight = this.height;
    this.dispatchEvent(new Event('resize'));
  }
}

const root = document.documentElement;
Object.defineProperty(root, 'clientHeight', { value: FULL });
const covered = () => [root.style.getPropertyValue('--covered'), root.hasAttribute('data-keyboard')];

afterEach(() => vi.restoreAllMocks());

it('leaves room for the keyboard while it is open', () => {
  const scrolled = vi.spyOn(window, 'scrollTo').mockImplementation(() => {});
  const view = new View();
  stayAboveKeyboard(view as unknown as VisualViewport);
  view.change({ height: FULL - 393.4, pageTop: 393 });
  expect(covered()).toEqual(['393px', true]);
  expect(scrolled).toHaveBeenCalledWith(0, 0);
  // Back from a dialog of the system, only the page is moved.
  view.pageTop = 60;
  window.dispatchEvent(new Event('scroll'));
  expect(scrolled).toHaveBeenCalledTimes(2);
  view.change({ height: FULL, pageTop: 0 });
  expect(covered()).toEqual(['0px', false]);
  expect(scrolled).toHaveBeenCalledTimes(2);
});

it('does not take magnifying for a keyboard', () => {
  const view = new View();
  stayAboveKeyboard(view as unknown as VisualViewport);
  view.change({ height: FULL / 2, scale: 2 });
  expect(covered()).toEqual(['0px', false]);
});
