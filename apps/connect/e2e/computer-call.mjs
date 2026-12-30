// Two real apps on this computer have a video call and show each other's pictures.
//
//   npm run e2e:computer-call [-- --keep]
//
// Windows only. Codecs, network, page and video window are the real ones; camera,
// microphone and loudspeaker are made up, so none of them is opened. The programs:
//
//   npm run build
//   cargo build -p connect-app --features tauri/custom-protocol,test-devices
//   cargo build -p connect-app --example local_relay
//
// A program with real devices is refused before anybody calls. The page does not know
// what the video window shows, so pictures of the whole window are compared.

import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync } from 'node:fs';
import { rm } from 'node:fs/promises';
import { join } from 'node:path';
import { Computer, fail, sleep, startRelay, stopAll, until } from './people.mjs';

const runs = join(import.meta.dirname, '.run');
mkdirSync(runs, { recursive: true });
const folder = mkdtempSync(join(runs, 'computer-call-'));
const pictures = join(runs, 'computer-call');
mkdirSync(pictures, { recursive: true });

let steps = 0;
const step = (text) => console.log(`${String((steps += 1)).padStart(2)}. ${text}`);

/**
 * Takes a picture of the window with everything in it, also if another one is above it.
 * Returns how many colours a grid of points has inside of the video, and their hash.
 */
async function look(person, name) {
  const room = await person.page.evaluate(() => {
    const box = document.querySelector('.call-video')?.getBoundingClientRect();
    return box && [box.left, box.top, box.width, box.height].map((side) => Math.round(side * devicePixelRatio));
  });
  if (!room) fail(`${person.name} has no place for video`);
  const script = join(import.meta.dirname, 'window-picture.ps1');
  const file = join(pictures, `${name}.png`);
  const given = ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', script, String(person.child.pid), file, room.join(',')];
  return JSON.parse(execFileSync('powershell', given, { encoding: 'utf8' }));
}

/** The window shows moving pictures. */
async function seesVideo(person, name) {
  let last;
  await until(`video on the screen of ${person.name}`, async () => {
    const before = await look(person, name);
    await sleep(300);
    last = await look(person, name);
    return last.colours > 8 && last.hash !== before.hash;
  }, 30_000);
  return last;
}

async function run() {
  const address = await startRelay();
  const [ira, oleg] = ['Ира', 'Олег'].map((name) => new Computer(name, { folder, relay: address, pictures }));
  const people = [ira, oleg];
  const screen = (person) => person.page.locator('.call-screen');
  try {
    for (const person of people) await person.start();
    for (const person of people) {
      const devices = await person.page.evaluate(() => window.__TAURI_INTERNALS__.invoke('call_devices'));
      const names = ['camera', 'microphone', 'speaker'].flatMap((kind) => (devices?.[kind].devices ?? []).map((device) => device.name));
      const isMadeUp = names.length > 0 && names.every((name) => name.startsWith('Test '));
      if (!isMadeUp) fail('this program would open real devices; build it with the feature test-devices');
      await person.createProfile();
    }
    await ira.button('Показать мой контакт').click();
    const link = await ira.invite();
    await oleg.button('У меня есть приглашение').click();
    await oleg.page.getByRole('textbox').fill(link);
    await oleg.button('Дальше').click();
    await oleg.button('Попроситься').click();
    await ira.button(/Олег хочет добавить вас/).click();
    await ira.button('Добавить').click();
    await ira.page.locator('.card', { hasText: 'Олег' }).waitFor();
    await oleg.page.locator('.card', { hasText: 'Ира' }).waitFor();
    step('two contacts, none of whom has a real camera');

    await ira.chat('Олег');
    await ira.button('Видеозвонок').click();
    await screen(oleg).getByText('Входящий видеозвонок').waitFor();
    await oleg.button('Ответить').click();
    for (const person of people) {
      await screen(person).getByText('Напрямую').waitFor();
      const seen = await seesVideo(person, `video-${person.name}`);
      console.log(`    ${person.name}: ${JSON.stringify(seen)}`);
    }
    step('both windows show moving pictures');
    await screen(ira).getByText(/1080p/).waitFor();
    await look(ira, 'video-1080');
    step('the picture has grown to 1080 lines');

    await ira.button('Без видео').click();
    await screen(oleg).getByText('Камера собеседника выключена').waitFor();
    await sleep(500);
    await look(oleg, 'own-only');
    await oleg.button('Без видео').click();
    await until('no place for video', async () => (await screen(oleg).locator('.call-video').count()) === 0);
    await ira.button('Без видео').click();
    await seesVideo(oleg, 'video-again');
    step('cameras go off and on again');

    await oleg.button('Камера и звук').click();
    await oleg.page.getByLabel('Микрофон').selectOption('Test 2');
    await oleg.button('Камера и звук').click();
    await oleg.button('Свернуть звонок').click();
    await sleep(300);
    await oleg.picture('call-hidden');
    await oleg.button(/Вернуться/).click();
    await seesVideo(oleg, 'video-back');
    step('another microphone, and the messages during the call');

    await oleg.button('Завершить').click();
    await screen(ira).getByText('Собеседник завершил разговор').waitFor();
    await ira.button('Закрыть').click();
    for (const person of people) await person.close();
    step('the call ends, both apps close properly');
  } finally {
    // The processes must be gone before their profiles.
    await stopAll();
    for (const person of people) person.deleteKeys();
  }
}

let isDone = false;
try {
  await run();
  isDone = true;
} finally {
  if (isDone && !process.argv.includes('--keep')) {
    await rm(folder, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 });
  } else console.log(`the profiles are still in ${folder}`);
}
console.log(`all ${steps} steps passed, pictures in ${pictures}`);
process.exit(0);
