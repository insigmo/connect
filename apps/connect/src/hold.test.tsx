import { act } from 'preact/test-utils';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { HOLD } from './hold';
import { message, person, press, show, standIn } from './stand-in';

describe('a long press on a message', () => {
  afterEach(() => {
    vi.useRealTimers();
    delete document.documentElement.dataset.platform;
  });

  const touch = (type: string, x = 0) => {
    const event = new Event(type, { bubbles: true, cancelable: true });
    Object.assign(event, { touches: type === 'touchend' ? [] : [{ clientX: x, clientY: 0 }], changedTouches: [{ clientX: x, clientY: 0 }] });
    document.querySelector('.m .text')!.dispatchEvent(event);
    return event;
  };
  const open = async (platform?: string) => {
    if (platform) document.documentElement.dataset.platform = platform;
    await show(standIn({ people: [person] }, [message]).backend);
    await press('Марина');
    vi.useFakeTimers();
  };
  const wait = () => act(async () => void vi.advanceTimersByTime(HOLD));

  it('opens the menu on iOS and does not count as a tap', async () => {
    await open('ios');
    touch('touchstart');
    await wait();
    expect(document.querySelector('dialog')).not.toBeNull();
    expect(touch('touchend').defaultPrevented).toBe(true);
  });

  it('is not a scroll or a tap', async () => {
    await open('ios');
    touch('touchstart');
    touch('touchmove', 30);
    await wait();
    touch('touchstart');
    expect(touch('touchend').defaultPrevented).toBe(false);
    await wait();
    expect(document.querySelector('dialog')).toBeNull();
  });

  it('gives way to a swipe, which begins an answer', async () => {
    await open('android');
    touch('touchstart', 100);
    touch('touchmove', 40);
    expect(touch('touchend', 40).defaultPrevented).toBe(true);
    await act(async () => {});
    expect(document.querySelector('.about')!.textContent).toContain('Марина');
  });

  it.each([
    [10, true],
    [90, false],
  ])('counts where a quick swipe ends: %i', async (end, isAnswer) => {
    await open('android');
    touch('touchstart', 100);
    touch('touchmove', 80);
    await act(async () => void touch('touchend', end));
    expect(document.querySelector('.about') !== null).toBe(isAnswer);
  });

  it('is left to the system on Android', async () => {
    await open('android');
    touch('touchstart');
    await wait();
    expect(document.querySelector('dialog')).toBeNull();
  });
});
