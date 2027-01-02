// Takes pictures of every screen with invented people, as on an Android phone, on an
// iPhone and in the window of a computer, in both looks and themes, and checks what a
// picture does not show: contrast, names for screen readers, and that nothing is
// wider than the window.
//
//   npm run screens [-- <folder for the pictures> [android|iphone|wide]]
//
// It needs an installed Chrome, or another Chromium in CONNECT_BROWSER. Several devices can be
// taken at the same time, each by a run of its own.

import { mkdirSync } from 'node:fs';
import { availableParallelism } from 'node:os';
import { resolve } from 'node:path';
import { chromium } from 'playwright-core';
import { createServer } from 'vite';
import { checkPage } from './check-page.mjs';

const folder = resolve(process.argv[2] ?? 'e2e/.run/screens');
mkdirSync(folder, { recursive: true });

const server = await createServer({ mode: 'demo', logLevel: 'error', server: { port: 5199, strictPort: false } });
await server.listen();
const { port } = server.httpServer.address();
const { CONNECT_BROWSER: executablePath } = process.env;
const browser = await chromium.launch(executablePath ? { executablePath } : { channel: 'chrome' });

const open = (name) => (page) => page.getByRole('button', { name, exact: true }).click();
const tab = (name) => (page) => page.getByRole('navigation').getByRole('button', { name }).click();
/** A row of the settings, whose name goes on with its value. */
const section = (name) => async (page) => {
  await tab('Настройки')(page);
  await page.getByRole('button', { name: new RegExp(`^${name}`) }).click();
};
const newChat = (name) => async (page) => {
  await open('Новый чат')(page);
  await open(name)(page);
};
const rowMenu = async (page) => {
  const row = page.locator('.row.me').last();
  await row.hover();
  await row.getByRole('button', { name: 'Действия с сообщением' }).click();
};

const record = (name) => page => page.getByRole('button', { name }).click();
/** Begins a voice message as a finger does, which then stays on the button. */
const hold = async (page) => {
  const { x, y, width, height } = await page.getByRole('button', { name: 'Записать голосовое сообщение' }).boundingBox();
  const touchPoints = [{ x: x + width / 2, y: y + height / 2 }];
  const session = await page.context().newCDPSession(page);
  await session.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints });
  await page.locator('.record.held').waitFor();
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
  ['followed', 'people', async (page) => {
    await page.locator('.waiting-list summary').click();
    await page.getByRole('button', { name: /Сосед снизу/ }).click();
  }],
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
  ['chat-pinned', 'people', async (page) => {
    await open('Марина')(page);
    await rowMenu(page);
    await open('Закрепить')(page);
    await page.locator('.pinned-bar').waitFor();
  }],
  ['chat-choose', 'people', async (page) => {
    await open('Марина')(page);
    await rowMenu(page);
    await open('Выбрать')(page);
    await page.locator('.pick').nth(-3).click();
  }],
  ['chat-forward', 'groups', async (page) => {
    await open('Марина')(page);
    await rowMenu(page);
    await open('Переслать')(page);
    await page.getByRole('checkbox').first().check();
  }],
  ['chat-find', 'people', async (page) => {
    await open('Тимур')(page);
    await page.keyboard.press('Control+f');
    await page.getByRole('searchbox', { name: 'Поиск в переписке' }).fill('сообщ');
    await page.locator('.find-bar p').getByText('1 из').waitFor();
  }],
  ['chat-unread', 'unread', async (page) => {
    await open('Тимур')(page);
    await page.locator('.news').waitFor();
  }],
  ['chat-emoji', 'people', async (page) => {
    await open('Марина')(page);
    await open('Эмодзи')(page);
  }, 'wide'],
  ['chat-typing', 'shelf', async (page) => {
    await open('Тимур')(page);
    await page.locator('.chead .typing').waitFor();
  }],
  ['chat-album', 'people', async (page) => {
    await open('Марина')(page);
    await page.locator('.album').scrollIntoViewIfNeeded();
  }],
  ['chat-voice', 'people', async (page) => {
    await open('Дедушка')(page);
    await page.getByRole('button', { name: 'Слушать' }).nth(1).click();
    await page.getByRole('slider', { name: 'Место в сообщении' }).nth(1).click();
    await page.getByRole('button', { name: 'Пауза' }).click();
  }],
  ['chat-recording', 'people', async (page) => {
    await open('Дедушка')(page);
    await record('Записать голосовое сообщение')(page);
    await page.locator('.recording time', { hasText: '0:02' }).waitFor();
  }],
  ['chat-recording-held', 'people', async (page) => {
    await open('Дедушка')(page);
    await hold(page);
    await page.locator('.recording time', { hasText: '0:01' }).waitFor();
  }, 'phone'],
  ['chat-recording-kept', 'people', async (page) => {
    await open('Дедушка')(page);
    await record('Записать голосовое сообщение')(page);
    await page.locator('.recording time', { hasText: '0:01' }).waitFor();
    await page.evaluate(() => window.connectFake.emit({ type: 'recordingEnded' }));
    await page.locator('.picked .voice').waitFor();
  }],
  ['chat-attach', 'people', async (page) => {
    await open('Марина')(page);
    await page.getByRole('button', { name: 'Приложить файлы' }).click();
    await page.locator('.toggle.shrink').waitFor();
  }],
  ['chat-stickers', 'people', async (page) => {
    await open('Марина')(page);
    await page.locator('.smile').click();
    await page.locator('.stickers img').first().waitFor();
  }],
  ['shelf', 'shelf', (page) => page.locator('.card .typing').waitFor()],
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
    await page.getByRole('button', { name: 'Открыть картинку чайник.png' }).click();
  }],
  ['chat-locked', 'locked', open('Марина')],
  ['search', 'people', async (page) => {
    await page.getByRole('searchbox').fill('сооб');
    await page.locator('.found-list li').first().waitFor();
  }],
  ['person', 'people', async (page) => {
    await open('Марина')(page);
    await page.locator('.chead h1 button').click();
  }],
  ['search-dates', 'people', async (page) => {
    await open('Марина')(page);
    await page.locator('.chead h1 button').click();
    await open('Поиск')(page);
    await page.getByLabel('С даты').fill('2020-01-01');
    await page.locator('.found-list').waitFor();
  }],
  ['send-later', 'people', async (page) => {
    await open('Марина')(page);
    await page.locator('.compose textarea').fill('С днём рождения!');
    await page.locator('.compose button[type=submit]').dispatchEvent('contextmenu');
    await page.locator('dialog[open] input').fill('2099-01-01T09:00');
  }],
  ...['Фото', 'Файлы', 'Ссылки'].map((tabName, index) => [['media-photos', 'media-files', 'media-links'][index], 'people', async (page) => {
    await open('Марина')(page);
    await page.locator('.chead h1 button').click();
    await open('Фото, файлы и ссылки')(page);
    await open(tabName)(page);
  }]),
  ['groups', 'groups'],
  ['group-invitation', 'groups', (page) => page.getByRole('button', { name: /Хор на Пушкинской/ }).click()],
  ['group-new', 'groups', async (page) => {
    await newChat('Новая группа')(page);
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
  ['group-rules', 'groups', async (page) => {
    await open('Поход в субботу')(page);
    await open('Участники: Поход в субботу')(page);
    await open('Изменить правила')(page);
  }],
  ['group-log', 'groups', async (page) => {
    await open('Поход в субботу')(page);
    await open('Участники: Поход в субботу')(page);
    await open('Журнал действий')(page);
  }],
  ['group-member', 'groups', async (page) => {
    await open('Поход в субботу')(page);
    await open('Участники: Поход в субботу')(page);
    await page.locator('.members').getByRole('button', { name: /Вера/ }).click();
  }],
  ['board', 'groups', async (page) => {
    await open('Поход в субботу')(page);
    await open('Доска')(page);
    await page.locator('.board path').first().waitFor();
  }],
  ['new-chat', 'people', open('Новый чат')],
  ['chat-row-menu', 'people', (page) => page.locator('.card').nth(1).dispatchEvent('contextmenu')],
  ['share-qr', 'people', newChat('Добавить человека')],
  ['share-link', 'people', async (page) => {
    await newChat('Добавить человека')(page);
    await page.getByRole('tab', { name: 'Ссылка' }).click();
  }],
  ['share-nfc', 'people', async (page) => {
    await newChat('Добавить человека')(page);
    await page.getByRole('tab', { name: 'NFC' }).click();
  }],
  ['add', 'people', async (page) => {
    await newChat('У меня есть приглашение')(page);
  }],
  ['add-confirm', 'people', async (page) => {
    await newChat('У меня есть приглашение')(page);
    await page.getByRole('textbox').fill('connect://invite/Ag');
    await open('Дальше')(page);
    await page.getByRole('heading', { name: 'Попроситься в контакты?' }).waitFor();
  }],
  ['give', 'people', newChat('Передать файл без контакта')],
  ['give-code', 'people', async (page) => {
    await newChat('Передать файл без контакта')(page);
    await open('Выбрать файл')(page);
    await page.getByText('Ждём получателя…').waitFor();
  }],
  ['take', 'people', async (page) => {
    await newChat('У меня есть приглашение')(page);
    await page.getByRole('textbox').fill('connect://file/Ag');
    await open('Дальше')(page);
    await page.getByRole('button', { name: 'Получить', exact: true }).waitFor();
  }],
  ['calls', 'people', tab('Звонки')],
  ['calls-unavailable', 'no-calls', tab('Звонки')],
  ['calls-empty', 'empty', tab('Звонки')],
  ['call-incoming', 'call-incoming'],
  ['call-ringing', 'call-ringing'],
  ['call-active', 'call-active'],
  ['call-server', 'call-server'],
  ['call-recording', 'call-recording'],
  ['call-devices', 'call-active', open('Камера и звук')],
  ['call-problems', 'call-problems'],
  ['call-ended', 'call-ended'],
  ['call-hidden', 'call-active', async (page) => {
    await open('Свернуть звонок')(page);
    await open('Марина')(page);
  }],
  ['me', 'people', tab('Настройки')],
  ['me-profile', 'people', section('Имя и отпечаток|Ваше имя')],
  ['me-notices', 'people', section('Уведомления')],
  ['me-privacy', 'people', section('Приватность')],
  ['me-protected', 'protected', section('Приватность')],
  ['outbox', 'people', async (page) => {
    await tab('Настройки')(page);
    await page.getByRole('button', { name: /^Очередь отправки/ }).click();
  }],
  ['password', 'password'],
  ['me-look', 'people', section('Оформление')],
  ['me-files', 'people', section('Загрузка файлов')],
  ['me-keys', 'people', section('Горячие клавиши'), 'wide'],
  ['me-blocked', 'people', section('Заблокированные')],
  ['me-backup', 'people', section('Резервная копия')],
  ['me-network', 'people', section('Сеть')],
  ['me-about', 'people', section('О приложении')],
  ['backup', 'backup', section('Резервная копия')],
  ['move', 'people', async (page) => {
    await tab('Настройки')(page);
    await page.getByRole('button', { name: /Перенести на новое устройство/ }).click();
  }],
  ['move-confirm', 'people', async (page) => {
    await tab('Настройки')(page);
    await page.getByRole('button', { name: /Перенести на новое устройство/ }).click();
    await page.locator('.link-field').fill('connect-move:1.x');
    await open('Дальше')(page);
    await page.getByRole('heading', { name: 'Перенести профиль?' }).waitFor();
  }],
  ['move-copying', 'move-copying', async (page) => {
    await tab('Настройки')(page);
    await page.getByRole('button', { name: /Перенести на новое устройство/ }).click();
  }],
  ['move-lost', 'move-lost', async (page) => {
    await tab('Настройки')(page);
    await page.getByRole('button', { name: /Перенести на новое устройство/ }).click();
  }],
  ['move-erase', 'locked', tab('Настройки')],
  ['arrival', 'arrival', (page) => page.locator('.qr path').waitFor()],
  ['arrival-copying', 'arrival-copying'],
  ['backup-phrase', 'people', async (page) => {
    await section('Резервная копия')(page);
    await open('Создать фразу восстановления')(page);
    await open('Показать фразу')(page);
    await page.locator('.phrase').waitFor();
  }],
  ['backup-repeat', 'people', async (page) => {
    await section('Резервная копия')(page);
    await open('Создать фразу восстановления')(page);
    await open('Показать фразу')(page);
    await open('Фраза записана')(page);
  }],
  // These change what the app remembers, so each has a context of its own: `own-`.
  ['own-dense', 'people', async (page) => {
    await section('Оформление')(page);
    await page.getByRole('checkbox', { name: 'Плотный список чатов' }).check();
    await page.getByRole('button', { name: 'Зелёный' }).click();
    await page.reload();
  }],
  ['own-news', 'people', async (page) => {
    await page.evaluate(() => localStorage.setItem('seenNews', '0'));
    await page.reload();
    await page.locator('.news-card').waitFor();
  }],
  ['own-window', 'people', async (page) => {
    await page.addInitScript(() => (window.connectTalk = 'b4c1f07be2'.repeat(7).slice(0, 64)));
    await page.reload();
    await page.locator('.app.solo .chead').waitFor();
  }],
  ['saved', 'people', async (page) => {
    await open('Новый чат')(page);
    await page.getByRole('button', { name: 'Избранное', exact: true }).click();
    await page.locator('.chead').waitFor();
  }],
  ['new-poll', 'groups', async (page) => {
    await open('Поход в субботу')(page);
    await page.getByRole('button', { name: 'Опрос', exact: true }).click();
    await page.getByRole('textbox', { name: 'Вопрос' }).fill('Что берём с собой?');
    await page.getByRole('textbox', { name: 'Вариант 1' }).fill('Палатку');
    await page.getByRole('textbox', { name: 'Вариант 2' }).fill('Только термос');
  }],
  // Longer words than the Russian ones must fit too. The names start with `en-`.
  ['en-start-empty', 'new'],
  ['en-people', 'people'],
  ['en-chat', 'people', open('Марина')],
  ['en-me', 'people', tab('Settings')],
  ['en-me-look', 'people', async (page) => {
    await tab('Settings')(page);
    await page.getByRole('button', { name: /^Appearance/ }).click();
  }],
  ['en-me-privacy', 'people', async (page) => {
    await tab('Settings')(page);
    await page.getByRole('button', { name: /^Privacy/ }).click();
  }],
];

// The width of small phones of both kinds.
const phone = { viewport: { width: 375, height: 760 }, hasTouch: true, isMobile: true };
const devices = {
  android: { ...phone, userAgent: 'Mozilla/5.0 (Linux; Android 16; Pixel 9) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Mobile Safari/537.36' },
  iphone: { ...phone, userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_7 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148' },
  wide: { viewport: { width: 1280, height: 800 } },
};
const problems = [];
let count = 0;

/** Android has all colours. The others have each look and each theme once. */
const variants = {
  android: [['poster', 'light'], ['poster', 'dark'], ['marshmallow', 'light'], ['marshmallow', 'dark']],
  iphone: [['poster', 'light'], ['marshmallow', 'dark']],
  wide: [['poster', 'dark'], ['marshmallow', 'light']],
};
const chosen = Object.keys(devices).filter((device) => !process.argv[3] || device === process.argv[3]);
const jobs = chosen.flatMap((device) =>
  variants[device].flatMap(([look, colorScheme]) =>
    screens
      .filter(([, , , only]) => !only || only === device || (only === 'phone' && device !== 'wide'))
      .map((screen) => ({ device, variant: { look, colorScheme }, screen })),
  ),
);
const planned = jobs.length;

/** Pages of one context share what they have loaded, which saves most of the time. */
const contexts = new Map();
const contextOf = (device, { look, colorScheme }, name) => {
  const english = name.startsWith('en-');
  const own = name.startsWith('own-') ? name : '';
  const key = [device, look, colorScheme, english, own].join();
  const open = async () => {
    const context = await browser.newContext({ ...devices[device], colorScheme, reducedMotion: 'reduce', locale: 'ru' });
    await context.addInitScript((value) => localStorage.setItem('look', value), look);
    // The card about an update would cover every list; one scene shows it.
    await context.addInitScript(() => localStorage.getItem('seenNews') ?? localStorage.setItem('seenNews', '999'));
    if (english) await context.addInitScript(() => localStorage.setItem('language', 'en'));
    return context;
  };
  if (!contexts.has(key)) contexts.set(key, open());
  return contexts.get(key);
};

async function take({ device, variant, screen: [name, scene, go] }) {
  const file = `${name}-${device}-${variant.look}-${variant.colorScheme}`;
  const page = await (await contextOf(device, variant, name)).newPage();
  page.on('pageerror', (error) => problems.push(`${file}: ${error.message}`));
  page.on('console', (message) => {
    if (message.type() === 'error') problems.push(`${file}: ${message.text()}`);
  });
  try {
    await page.goto(`http://127.0.0.1:${port}/?scene=${scene}`);
    await page.locator('h1').first().waitFor();
    await go?.(page);
    await page.mouse.move(0, 0);
    await page.screenshot({ path: `${folder}/${file}.png` });
    problems.push(...(await page.evaluate(checkPage)).map((problem) => `${file}: ${problem}`));
    count += 1;
  } catch (error) {
    problems.push(`${file}: ${error.message.split('\n')[0]}`);
  }
  await page.close();
}

const work = async () => {
  for (let job = jobs.shift(); job; job = jobs.shift()) await take(job);
};

try {
  await Promise.all(Array.from({ length: Math.min(8, Math.max(2, availableParallelism() >> 1)) }, work));
} finally {
  await browser.close();
  await server.close();
}
console.log(`${count} of ${planned} pictures in ${folder}`);
for (const problem of new Set(problems)) console.log(`- ${problem}`);
process.exitCode = problems.length > 0 ? 1 : 0;
