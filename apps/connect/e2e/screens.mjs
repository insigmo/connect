// Takes pictures of every screen with invented people, in both themes and in a
// narrow and a wide window, and checks what a picture does not show: contrast,
// names for screen readers, and that nothing is wider than the window.
//
//   npm run screens [-- <folder for the pictures>]
//
// It needs an installed Chrome, or another Chromium in CONNECT_BROWSER.

import { mkdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { chromium } from 'playwright-core';
import { createServer } from 'vite';
import { checkPage } from './check-page.mjs';

const folder = resolve(process.argv[2] ?? 'e2e/.run/screens');
mkdirSync(folder, { recursive: true });

const server = await createServer({ mode: 'demo', logLevel: 'error', server: { port: 5199, strictPort: true } });
await server.listen();
const { CONNECT_BROWSER: executablePath } = process.env;
const browser = await chromium.launch(executablePath ? { executablePath } : { channel: 'chrome' });

const open = (name) => (page) => page.getByRole('button', { name, exact: true }).click();
const tab = (name) => (page) => page.getByRole('navigation').getByRole('button', { name }).click();
const rowMenu = async (page) => {
  const row = page.locator('.row.me').last();
  await row.hover();
  await row.getByRole('button', { name: 'Действия с сообщением' }).click();
};

/** Name, scene, the way to the screen, and the only size if phones do not have it. */
const screens = [
  ['start', 'new', async (page) => page.getByRole('textbox').fill('Ира')],
  ['start-empty', 'new'],
  ['restore', 'new', open('Восстановить по фразе'), 'wide'],
  ['restore-found', 'new', async (page) => {
    await open('Восстановить по фразе')(page);
    await open('Выбрать папку с копией')(page);
    await page.getByRole('textbox').fill('legal winner thank');
    await open('Найти копию')(page);
    await page.getByRole('button', { name: 'Восстановить', exact: true }).waitFor();
  }, 'wide'],
  ['failed', 'failed'],
  ['people', 'people'],
  ['people-empty', 'empty'],
  ['unreachable', 'unreachable'],
  ['intercepted', 'intercepted'],
  ['wrong-clock', 'wrongClock'],
  ['request', 'people', (page) => page.getByRole('button', { name: /Олег/ }).click()],
  ['followed', 'people', (page) => page.getByRole('button', { name: /Сосед снизу/ }).click()],
  ['chat', 'people', open('Марина')],
  ['chat-writing', 'people', async (page) => {
    await open('Марина')(page);
    await page.locator('.row').nth(1).hover();
    await page.locator('.row').nth(1).getByRole('button', { name: 'Действия с сообщением' }).click();
    await open('Ответить')(page);
    await open('Приложить файлы')(page);
    await page.getByRole('textbox', { name: 'Сообщение' }).fill('Беру чай, два пирожка и ноты.\nБуду в шесть');
  }],
  ['chat-menu', 'people', async (page) => {
    await open('Марина')(page);
    await rowMenu(page);
  }],
  ['chat-remove', 'people', async (page) => {
    await open('Марина')(page);
    await rowMenu(page);
    await open('Удалить у обоих')(page);
  }],
  ['chat-link', 'people', async (page) => {
    await open('Марина')(page);
    await page.getByRole('button', { name: /example\.org/ }).click();
  }],
  ['chat-picture', 'people', async (page) => {
    await open('Марина')(page);
    await page.getByRole('button', { name: /Открыть картинку/ }).click();
  }],
  ['chat-locked', 'locked', open('Марина')],
  ['search', 'people', async (page) => {
    await open('Поиск по всем сообщениям')(page);
    await page.getByRole('searchbox').fill('сооб');
    await page.locator('.found-list li').first().waitFor();
  }],
  ['person', 'people', async (page) => {
    await open('Марина')(page);
    await page.locator('.chead h1 button').click();
  }],
  ['groups', 'groups'],
  ['group-invitation', 'groups', (page) => page.getByRole('button', { name: /Хор на Пушкинской/ }).click()],
  ['group-new', 'groups', async (page) => {
    await open('Новая группа')(page);
    await page.getByRole('textbox').fill('Дача');
    await page.getByRole('checkbox').first().check();
  }],
  ['group', 'groups', open('Поход в субботу')],
  ['group-recipients', 'groups', async (page) => {
    await open('Поход в субботу')(page);
    await rowMenu(page);
    await open('Кто получил')(page);
  }],
  ['group-members', 'groups', async (page) => {
    await open('Поход в субботу')(page);
    await open('Участники: Поход в субботу')(page);
  }],
  ['group-member', 'groups', async (page) => {
    await open('Поход в субботу')(page);
    await open('Участники: Поход в субботу')(page);
    await page.locator('.members').getByRole('button', { name: /Вера/ }).click();
  }],
  ['share-qr', 'people', open('Добавить человека')],
  ['share-link', 'people', async (page) => {
    await open('Добавить человека')(page);
    await page.getByRole('tab', { name: 'Ссылка' }).click();
  }],
  ['share-nfc', 'people', async (page) => {
    await open('Добавить человека')(page);
    await page.getByRole('tab', { name: 'NFC' }).click();
  }],
  ['add', 'people', async (page) => {
    await open('Добавить человека')(page);
    await open('У меня есть приглашение')(page);
  }],
  ['add-confirm', 'people', async (page) => {
    await open('Добавить человека')(page);
    await open('У меня есть приглашение')(page);
    await page.getByRole('textbox').fill('connect://invite/Ag');
    await open('Дальше')(page);
    await page.getByRole('heading', { name: 'Попроситься в контакты?' }).waitFor();
  }],
  ['calls', 'people', tab('Звонки')],
  ['calls-unavailable', 'no-calls', tab('Звонки')],
  ['calls-empty', 'empty', tab('Звонки')],
  ['call-incoming', 'call-incoming'],
  ['call-ringing', 'call-ringing'],
  ['call-active', 'call-active'],
  ['call-server', 'call-server'],
  ['call-devices', 'call-active', open('Камера и звук')],
  ['call-problems', 'call-problems'],
  ['call-ended', 'call-ended'],
  ['call-hidden', 'call-active', async (page) => {
    await open('Свернуть звонок')(page);
    await open('Марина')(page);
  }],
  ['me', 'people', tab('Я')],
  ['backup', 'backup', tab('Я')],
  ['move', 'people', async (page) => {
    await tab('Я')(page);
    await page.getByRole('button', { name: /Перенести на новое устройство/ }).click();
  }],
  ['move-confirm', 'people', async (page) => {
    await tab('Я')(page);
    await page.getByRole('button', { name: /Перенести на новое устройство/ }).click();
    await page.locator('.link-field').fill('connect-move:1.x');
    await open('Дальше')(page);
    await page.getByRole('heading', { name: 'Перенести профиль?' }).waitFor();
  }],
  ['move-copying', 'move-copying', async (page) => {
    await tab('Я')(page);
    await page.getByRole('button', { name: /Перенести на новое устройство/ }).click();
  }],
  ['move-lost', 'move-lost', async (page) => {
    await tab('Я')(page);
    await page.getByRole('button', { name: /Перенести на новое устройство/ }).click();
  }],
  ['move-erase', 'locked', tab('Я')],
  ['arrival', 'arrival', (page) => page.locator('.qr path').waitFor()],
  ['arrival-copying', 'arrival-copying'],
  ['backup-phrase', 'people', async (page) => {
    await tab('Я')(page);
    await open('Создать фразу восстановления')(page);
    await open('Показать фразу')(page);
    await page.locator('.phrase').waitFor();
  }],
  ['backup-repeat', 'people', async (page) => {
    await tab('Я')(page);
    await open('Создать фразу восстановления')(page);
    await open('Показать фразу')(page);
    await open('Фраза записана')(page);
  }],
];

const sizes = { narrow: { width: 375, height: 760 }, wide: { width: 1280, height: 800 } };
const problems = [];
let count = 0;
let planned = 0;

async function take(size, colorScheme) {
  const context = await browser.newContext({ viewport: sizes[size], colorScheme, reducedMotion: 'reduce', locale: 'ru' });
  const page = await context.newPage();
  page.on('pageerror', (error) => problems.push(`${size}: ${error.message}`));
  page.on('console', (message) => {
    if (message.type() === 'error') problems.push(`${size}: ${message.text()}`);
  });
  for (const [name, scene, go, only] of screens) {
    if (only && only !== size) continue;
    planned += 1;
    const file = `${name}-${size}-${colorScheme}`;
    try {
      await page.goto(`http://127.0.0.1:5199/?scene=${scene}`);
      await page.locator('h1').first().waitFor();
      await go?.(page);
      await page.mouse.move(0, 0);
      await page.screenshot({ path: `${folder}/${file}.png` });
      problems.push(...(await page.evaluate(checkPage)).map((problem) => `${file}: ${problem}`));
      count += 1;
    } catch (error) {
      problems.push(`${file}: ${error.message.split('\n')[0]}`);
    }
  }
  await context.close();
}

try {
  const runs = Object.keys(sizes).flatMap((size) => ['light', 'dark'].map((scheme) => take(size, scheme)));
  await Promise.all(runs);
} finally {
  await browser.close();
  await server.close();
}
console.log(`${count} of ${planned} pictures in ${folder}`);
for (const problem of new Set(problems)) console.log(`- ${problem}`);
process.exitCode = problems.length > 0 ? 1 : 0;
