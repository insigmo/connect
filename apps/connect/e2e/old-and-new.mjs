// Runs an earlier version of the app together with the one of this folder: two people
// become contacts with the earlier one, then one of them updates, later the other.
//
//   npm run e2e:old-and-new -- C:/path/to/the/earlier/connect-app.exe
//
// The earlier program is built from its tag in the same way as the current one, see
// two-profiles.mjs, which also says what else is needed and what is left behind.

import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { rm } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { Computer, fail, program, startRelay, stopAll, until } from './people.mjs';

const earlier = resolve(process.argv[2] ?? fail('name the earlier program'));
const runs = join(import.meta.dirname, '.run');
mkdirSync(runs, { recursive: true });
const folder = mkdtempSync(join(runs, 'old-and-new-'));
const pictures = join(runs, 'old-and-new');
rmSync(pictures, { recursive: true, force: true });
mkdirSync(pictures, { recursive: true });

let steps = 0;
const step = (text) => console.log(`${String((steps += 1)).padStart(2)}. ${text}`);

/** `guest` follows an invite of `host`, who lets them in. */
async function meet(host, guest) {
  await host.page.getByRole('navigation').getByRole('button', { name: 'Чаты', exact: true }).click();
  const own = host.button('Показать мой контакт').or(host.button('Добавить человека'));
  // Who has contacts finds it one step further.
  if (!(await own.isVisible())) await host.button('Новый чат').click();
  await own.click();
  const link = await host.invite();
  await guest.button('У меня есть приглашение').click();
  await guest.page.getByRole('textbox').fill(link);
  await guest.button('Дальше').click();
  await guest.button('Попроситься').click();
  await host.button(new RegExp(`${guest.name} хочет добавить вас`)).click();
  await host.button('Добавить').click();
  await host.page.locator('.card', { hasText: guest.name }).waitFor();
  await guest.page.locator('.card', { hasText: host.name }).waitFor();
}

/** A message each way, read by the other. */
async function talk(one, other, topic) {
  await one.say(`${topic}: туда`);
  await other.message(`${topic}: туда`).waitFor();
  await one.message(`${topic}: туда`).getByText('прочитано').waitFor();
  await other.say(`${topic}: обратно`);
  await one.message(`${topic}: обратно`).waitFor();
}

async function call(from, to) {
  const screen = (person) => person.page.locator('.call-screen');
  await from.button('Видеозвонок').click();
  await to.button('Ответить').click();
  for (const person of [from, to]) {
    await screen(person).getByText('Напрямую').waitFor();
    await screen(person).getByText(/\d+p, задержка \d+/).waitFor();
  }
  await to.button('Завершить').click();
  await screen(from).getByText('Собеседник завершил разговор').waitFor();
  await from.button('Закрыть').click();
}

async function restart(person, app, picked) {
  await person.close();
  person.app = app;
  await person.start(picked);
}

async function run() {
  const relay = await startRelay();
  const file = join(folder, 'Смета.txt');
  const content = Buffer.from('Одинаковое содержимое. '.repeat(200_000));
  writeFileSync(file, content);
  const [ira, oleg, mila, roma] = ['Ира', 'Олег', 'Мила', 'Рома'].map(
    (name) => new Computer(name, { folder, relay, pictures, app: earlier }),
  );
  mila.app = program;
  const people = [ira, oleg, mila, roma];
  try {
    for (const person of [ira, oleg]) {
      await person.start();
      await person.createProfile();
    }
    await meet(ira, oleg);
    await ira.chat('Олег');
    await oleg.chat('Ира');
    await talk(ira, oleg, 'Оба со старым');
    const id = await oleg.contactId('Ира');
    step('two people with the earlier version are contacts');

    await restart(ira, program, file);
    await ira.chat('Олег');
    await ira.message('Оба со старым: обратно').waitFor();
    await talk(ira, oleg, 'Новое звонит старому');
    if ((await oleg.contactId('Ира')) !== id) fail('the update made another person of her');
    step('one updates: the same profile, contact and history, and messages both ways');

    await ira.button('Приложить файлы').click();
    await ira.page.locator('.picked li').waitFor();
    await ira.button('Отправить').click();
    await oleg.button('Сохранить файл Смета.txt').click();
    await oleg.page.getByText('Файл сохранён.').waitFor();
    if (!readFileSync(join(oleg.saved, 'Смета.txt')).equals(content)) fail('the saved file differs');
    step('a file goes from the new one to the earlier one');

    await call(ira, oleg);
    await call(oleg, ira);
    step('video calls in both directions');

    await restart(oleg, earlier, file);
    await oleg.chat('Ира');
    await talk(oleg, ira, 'Старое звонит новому');
    await oleg.button('Приложить файлы').click();
    await oleg.page.locator('.picked li').waitFor();
    await oleg.button('Отправить').click();
    await until('the file', async () => (await ira.button('Сохранить файл Смета.txt').count()) === 2);
    step('the earlier one starts later and connects by itself, with a file');

    for (const person of [mila, roma]) {
      await person.start();
      await person.createProfile();
    }
    await meet(oleg, mila);
    step('the new one follows an invite of the earlier one');
    await meet(ira, roma);
    step('the earlier one follows an invite of the new one');

    await restart(oleg, program);
    await oleg.chat('Ира');
    await ira.chat('Олег');
    await oleg.message('Старое звонит новому: обратно').waitFor();
    await talk(oleg, ira, 'Оба с новым');
    if ((await oleg.contactId('Ира')) !== id) fail('the update made another person of her');
    step('the other one updates as well');
    for (const person of people) person.checkErrors();
  } catch (error) {
    for (const person of people) await person.shoot(`failed-${person.name}`).catch(() => {});
    throw error;
  } finally {
    await stopAll();
    for (const person of people) person.deleteKeys();
  }
}

try {
  await run();
  console.log('all steps passed');
} finally {
  await rm(folder, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 });
}
