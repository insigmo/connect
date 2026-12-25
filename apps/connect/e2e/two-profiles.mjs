// Runs two real apps with two new profiles on this computer and does what two
// people would do: invite, approve, talk, be away, send a file twice.
//
//   npm run e2e [-- --keep]
//
// Windows only: it talks to the webviews through the debugging port of
// WebView2. It needs the interface in `dist` and these programs:
//
//   cargo build -p connect-app --features tauri/custom-protocol
//   cargo build -p connect-app --example local_relay
//
// The profiles are in new folders and use a relay on this computer. The keys go
// to entries of the system's key storage that are named after these profiles;
// they are deleted at the end. No other profile is touched.

import { execFileSync, spawn } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { rm } from 'node:fs/promises';
import { createServer } from 'node:net';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { chromium } from 'playwright-core';
import { checkPage } from './check-page.mjs';

const LIMIT = 60_000;
const here = import.meta.dirname;
const target = process.env.CARGO_TARGET_DIR ?? resolve(here, '../../../target');
const program = join(target, 'debug/connect-app.exe');
const relayProgram = join(target, 'debug/examples/local_relay.exe');
const config = JSON.parse(readFileSync(join(here, '../src-tauri/tauri.conf.json'), 'utf8'));

const runs = join(here, '.run');
mkdirSync(runs, { recursive: true });
const folder = mkdtempSync(join(runs, 'two-profiles-'));
const pictures = join(runs, 'real');
rmSync(pictures, { recursive: true, force: true });
mkdirSync(pictures, { recursive: true });

const started = [];
let steps = 0;
const step = (text) => console.log(`${String((steps += 1)).padStart(2)}. ${text}`);
const fail = (text) => {
  throw new Error(text);
};

async function until(what, condition) {
  const end = Date.now() + LIMIT;
  let last;
  while (Date.now() < end) {
    try {
      if (await condition()) return;
      last = undefined;
    } catch (error) {
      last = error;
    }
    await new Promise((done) => setTimeout(done, 100));
  }
  fail(`waited too long for ${what}${last ? `: ${last.message}` : ''}`);
}

const freePort = () =>
  new Promise((done, reject) => {
    const server = createServer().once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      server.close(() => done(port));
    });
  });

const exited = (child) =>
  child.exitCode !== null ? Promise.resolve(child.exitCode) : new Promise((done) => child.once('exit', done));

class Person {
  constructor(name, relay) {
    this.name = name;
    this.relay = relay;
    this.folder = join(folder, name);
    this.saved = join(folder, `${name}-saved`);
    mkdirSync(this.saved);
  }

  arguments() {
    return ['--profile', this.folder, '--relays', this.relay, '--loopback'];
  }

  async start(picked = '') {
    const port = await freePort();
    this.child = spawn(program, this.arguments(), {
      stdio: ['ignore', 'inherit', 'inherit'],
      env: {
        ...process.env,
        WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
        CONNECT_TEST_PICK: picked,
        CONNECT_TEST_SAVE: this.saved,
      },
    });
    started.push(this.child);
    await until(`the window of ${this.name}`, async () => {
      if (this.child.exitCode !== null) fail(`the app ended with ${this.child.exitCode}`);
      this.browser = await chromium.connectOverCDP(`http://127.0.0.1:${port}`);
      this.page = this.browser.contexts()[0]?.pages().find((page) => page.url().includes('tauri.localhost'));
      return this.page !== undefined;
    });
    this.page.setDefaultTimeout(LIMIT);
    this.errors = [];
    this.page.on('pageerror', (error) => this.errors.push(error.message));
    this.page.on('console', (message) => message.type() === 'error' && this.errors.push(message.text()));
  }

  /** Closes the window as a user does and waits for the end of the process. */
  async close() {
    if (this.errors.length > 0) fail(`errors in the interface of ${this.name}: ${this.errors.join('; ')}`);
    await this.browser.close();
    // Without /F Windows asks the window to close.
    execFileSync('taskkill', ['/PID', String(this.child.pid)], { stdio: 'ignore' });
    const code = await Promise.race([exited(this.child), new Promise((done) => setTimeout(done, 20_000, 'timeout'))]);
    if (code !== 0) fail(`the app of ${this.name} ended with ${code}`);
  }

  button(name) {
    return this.page.getByRole('button', { name, exact: typeof name === 'string' });
  }

  async chat(name) {
    await this.page.locator('.card').getByRole('button', { name, exact: true }).click();
  }

  async say(text) {
    await this.page.getByRole('textbox', { name: 'Сообщение' }).fill(text);
    await this.button('Отправить').click();
    await this.message(text).waitFor();
  }

  message(text) {
    return this.page.locator('.row', { hasText: text }).last();
  }

  /** A picture in both themes, and the checks that a picture does not show. */
  async picture(name) {
    for (const colorScheme of ['light', 'dark']) {
      await this.page.emulateMedia({ colorScheme, reducedMotion: 'reduce' });
      await this.page.screenshot({ path: join(pictures, `${name}-${colorScheme}.png`) });
      const problems = await this.page.evaluate(checkPage);
      if (problems.length > 0) fail(`${name}, ${colorScheme}: ${problems.join('; ')}`);
    }
    await this.page.emulateMedia({ colorScheme: null, reducedMotion: null });
  }

  objects() {
    return readdirSync(join(this.folder, 'files/objects'));
  }

  deleteKeys() {
    const file = join(this.folder, 'id');
    if (!existsSync(file)) return;
    // The target that windows-native-keyring-store builds: user, dot, service.
    const entry = `${readFileSync(file, 'utf8')}.${config.identifier}`;
    execFileSync('cmdkey', [`/delete:${entry}`], { stdio: 'ignore' });
  }
}

async function run() {
  const relay = spawn(relayProgram, { stdio: ['pipe', 'pipe', 'inherit'] });
  started.push(relay);
  const [address] = await Promise.race([
    createInterface({ input: relay.stdout })[Symbol.asyncIterator]().next().then(({ value }) => [value]),
    exited(relay).then((code) => fail(`the relay ended with ${code}`)),
  ]);
  step(`relay at ${address}`);

  const ira = new Person('Ира', address);
  const oleg = new Person('Олег', address);
  const people = [ira, oleg];
  const content = Buffer.from('Одинаковое содержимое. '.repeat(50_000));
  const file = join(folder, 'Смета.txt');
  writeFileSync(file, content);
  try {
    await ira.start(file);
    await oleg.start();
    await ira.picture('start');
    for (const person of people) {
      await person.page.getByRole('textbox').fill(person.name);
      await person.button('Начать').click();
      await person.page.getByRole('heading', { name: 'Здесь пока никого' }).waitFor();
    }
    await ira.picture('people-empty');
    step('two profiles created');

    const second = spawn(program, [...ira.arguments(), 'connect://invite/x'], { stdio: 'ignore' });
    started.push(second);
    if ((await exited(second)) !== 0) fail('the second start failed');
    await ira.page.getByRole('heading', { name: 'Приглашение' }).waitFor();
    await ira.page.getByText('Это не приглашение').waitFor();
    await ira.button('Назад').click();
    step('a second start ends and hands its link to the first');

    await ira.button('Показать мой контакт').click();
    await ira.page.locator('.qr path').waitFor();
    await ira.picture('share-qr');
    await ira.page.getByRole('tab', { name: 'Ссылка' }).click();
    const link = (await ira.page.locator('.url').textContent()).trim();
    await oleg.button('У меня есть приглашение').click();
    await oleg.page.getByRole('textbox').fill(` ${link}\n`);
    await oleg.button('Дальше').click();
    await oleg.picture('add-confirm');
    await oleg.button('Попроситься').click();
    await oleg.button(/ждём ответа/).waitFor();
    step('invite followed');

    await ira.button(/Олег хочет добавить вас/).click();
    await ira.picture('request');
    await ira.button('Добавить').click();
    // The guest asks again by itself after some seconds.
    await ira.page.locator('.card', { hasText: 'Олег' }).waitFor();
    await oleg.page.locator('.card', { hasText: 'Ира' }).waitFor();
    await ira.page.getByText('Этим приглашением уже воспользовались').waitFor();
    step('request approved, both are contacts');

    await ira.chat('Олег');
    await oleg.chat('Ира');
    await ira.say('Привет! <b>Как дела?</b>');
    await oleg.message('Привет! <b>Как дела?</b>').waitFor();
    await ira.message('Привет!').getByText('прочитано').waitFor();
    await oleg.say('Хорошо, а у тебя?');
    await ira.message('Хорошо, а у тебя?').waitFor();
    step('messages both ways, delivered and read');

    await oleg.close();
    await ira.page.locator('.chead').getByText('не в сети').waitFor();
    await ira.say('Ты куда пропал?');
    await ira.message('Ты куда пропал?').getByText('ждёт получателя').waitFor();
    await ira.page.getByText('Олег не в сети. Сообщение хранится у вас').waitFor();
    await ira.picture('chat-waiting');
    step('a message waits while the other app is closed');

    await oleg.start(join(here, '../src-tauri/icons/icon.png'));
    await oleg.chat('Ира');
    await oleg.message('Ты куда пропал?').waitFor();
    await ira.message('Ты куда пропал?').getByText('прочитано').waitFor();
    step('it arrives after a new start, the profile and history are still there');

    for (const count of [1, 2]) {
      await ira.button('Приложить файлы').click();
      await ira.page.locator('.picked li').waitFor();
      await ira.button('Отправить').click();
      const save = oleg.button('Сохранить файл Смета.txt');
      await until(`file ${count}`, async () => (await save.count()) === count);
      for (const person of people) {
        const stored = person.objects();
        if (stored.length !== 1) fail(`${person.name} keeps ${stored.length} files after ${count} messages`);
      }
    }
    await oleg.button('Сохранить файл Смета.txt').last().click();
    await oleg.page.getByText('Файл сохранён.').waitFor();
    if (!readFileSync(join(oleg.saved, 'Смета.txt')).equals(content)) fail('the saved file differs');
    step('a file, and the same file again: one copy on each side');

    await oleg.button('Приложить файлы').click();
    await oleg.page.locator('.picked li').waitFor();
    await oleg.button('Отправить').click();
    const picture = ira.page.getByRole('button', { name: 'Открыть картинку icon.png' }).locator('img');
    await until('the picture', () => picture.evaluate((image) => image.complete && image.naturalWidth > 0));
    await picture.click();
    await ira.picture('chat-picture');
    await ira.button('Закрыть').click();
    step('a picture is shown');

    await ira.message('Как дела?').hover();
    await ira.message('Как дела?').getByRole('button', { name: 'Действия с сообщением' }).click();
    await ira.button('Изменить').click();
    await ira.say('Привет! Всё хорошо?');
    await oleg.message('Привет! Всё хорошо?').getByText('изменено').waitFor();
    await oleg.message('Привет! Всё хорошо?').hover();
    await oleg.message('Привет! Всё хорошо?').getByRole('button', { name: 'Действия с сообщением' }).click();
    await oleg.button('Поставить реакцию 👍').click();
    await ira.page.getByRole('img', { name: 'Реакция собеседника: 👍' }).waitFor();
    await ira.message('Ты куда пропал?').hover();
    await ira.message('Ты куда пропал?').getByRole('button', { name: 'Действия с сообщением' }).click();
    await ira.button('Удалить у обоих').click();
    await ira.button('Удалить у обоих').click();
    await oleg.message('Сообщение удалено').waitFor();
    await ira.picture('chat');
    await ira.picture('people');
    step('edit, reaction and removal arrive');

    await ira.page.getByRole('navigation').getByRole('button', { name: 'Я', exact: true }).click();
    await ira.picture('me');
    for (const person of people) await person.close();
    step('both apps close properly');
  } finally {
    // The processes must be gone before their profiles.
    for (const child of started) if (child.exitCode === null) child.kill();
    await Promise.all(started.map(exited));
    for (const person of people) person.deleteKeys();
  }
}

let isDone = false;
try {
  await run();
  isDone = true;
} finally {
  if (isDone && !process.argv.includes('--keep')) {
    // The processes of the webview outlive the app for a moment.
    await rm(folder, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 });
  } else console.log(`the profiles are still in ${folder}`);
}
console.log(`all ${steps} steps passed, pictures in ${pictures}`);
process.exit(0);
