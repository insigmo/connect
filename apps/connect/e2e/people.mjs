// What the runs with real apps share: waiting, programs, and people who use the
// interface of an app through the debugging port of its webview.

import { execFileSync, spawn } from 'node:child_process';
import { existsSync, mkdirSync, readdirSync, readFileSync } from 'node:fs';
import { createServer } from 'node:net';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { chromium } from 'playwright-core';
import { checkPage } from './check-page.mjs';

export const LIMIT = 60_000;
const here = import.meta.dirname;
const target = process.env.CARGO_TARGET_DIR ?? resolve(here, '../../../target');
export const program = join(target, 'debug/connect-app.exe');
const relayProgram = join(target, 'debug/examples/local_relay.exe');
export const config = JSON.parse(readFileSync(join(here, '../src-tauri/tauri.conf.json'), 'utf8'));

export const fail = (text) => {
  throw new Error(text);
};

export const sleep = (time) => new Promise((done) => setTimeout(done, time));

export async function until(what, condition, limit = LIMIT) {
  const end = Date.now() + limit;
  let last;
  while (Date.now() < end) {
    try {
      if (await condition()) return;
      last = undefined;
    } catch (error) {
      last = error;
    }
    await sleep(200);
  }
  fail(`waited too long for ${what}${last ? `: ${last.message}` : ''}`);
}

export const freePort = () =>
  new Promise((done, reject) => {
    const server = createServer().once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      server.close(() => done(port));
    });
  });

/**
 * Speaks with `CallTrialReceiver` in a development build: the call screen of a phone
 * is not part of the page, so no browser can press its buttons.
 */
export function callScreen(shell) {
  const app = config.identifier;
  const tell = (what, extras = '') => {
    const answer = shell(`am broadcast -n ${app}/.CallTrialReceiver --es do ${what} ${extras}`);
    const [, code, data] = /result=(-?\d+)(?:, data="([\s\S]*)")?/.exec(answer) ?? [];
    if (code !== '-1') fail(`the phone refused "${what}": ${data ?? answer}`);
    return data;
  };
  const report = () => JSON.parse(tell('report'));
  const PERMISSIONS = ['CAMERA', 'RECORD_AUDIO', 'POST_NOTIFICATIONS'].map((name) => `android.permission.${name}`);
  return {
    tell,
    report,
    press: (button) => tell('press', `--es button ${button}`),
    stage: (wanted) => until(`the stage ${wanted}`, () => report().stage?.startsWith(wanted), 20_000),
    allow: () => PERMISSIONS.forEach((name) => shell(`pm grant --user 0 ${app} ${name}`)),
    forbid: () => PERMISSIONS.forEach((name) => shell(`pm revoke --user 0 ${app} ${name}`)),
  };
}

const started = [];

export function start(...given) {
  const child = spawn(...given);
  started.push(child);
  return child;
}

export const exited = (child) =>
  child.exitCode !== null ? Promise.resolve(child.exitCode) : new Promise((done) => child.once('exit', done));

/** Ends every program that this run has started. */
export async function stopAll() {
  for (const child of started) if (child.exitCode === null) child.kill();
  await Promise.all(started.map(exited));
}

/** Starts a relay on this computer and returns its address. */
export async function startRelay() {
  const relay = start(relayProgram, { stdio: ['pipe', 'pipe', 'inherit'] });
  return Promise.race([
    createInterface({ input: relay.stdout })[Symbol.asyncIterator]().next().then(({ value }) => value),
    exited(relay).then((code) => fail(`the relay ended with ${code}`)),
  ]);
}

/** Someone who uses the page of an app. */
export class Person {
  constructor(name, pictures) {
    this.name = name;
    this.pictures = pictures;
    this.errors = [];
  }

  /** Finds the page of the app behind a debugging port. */
  async attach(port) {
    await until(`the page of ${this.name}`, async () => {
      this.browser = await chromium.connectOverCDP(`http://127.0.0.1:${port}`, { noDefaults: true });
      this.page = this.browser.contexts()[0]?.pages().find((page) => page.url().includes('tauri.localhost'));
      return this.page !== undefined;
    });
    this.page.setDefaultTimeout(LIMIT);
    this.errors = [];
    this.page.on('pageerror', (error) => this.errors.push(error.message));
    this.page.on('console', (message) => message.type() === 'error' && this.errors.push(message.text()));
  }

  checkErrors() {
    if (this.errors.length > 0) fail(`errors in the interface of ${this.name}: ${this.errors.join('; ')}`);
  }

  button(name) {
    return this.page.getByRole('button', { name, exact: typeof name === 'string' });
  }

  async createProfile() {
    await this.page.getByRole('textbox').fill(this.name);
    await this.button('Начать').click();
    await this.page.getByRole('heading', { name: 'Здесь пока никого' }).waitFor();
  }

  async chat(name) {
    await this.page.locator('.card').getByRole('button', { name, exact: true }).click();
  }

  async say(text) {
    await this.page.getByRole('textbox', { name: 'Сообщение' }).fill(text);
    await this.button('Отправить').click();
    await this.message(text).waitFor();
  }

  /** The interface shows no ids, so this one comes from the app. */
  async contactId(name) {
    const overview = await this.page.evaluate(() => window.__TAURI_INTERNALS__.invoke('overview'));
    return overview.people.find((person) => person.name === name)?.id;
  }

  message(text) {
    return this.page.locator('.row', { hasText: text }).last();
  }

  async invite() {
    await this.page.locator('.qr path').waitFor();
    await this.page.getByRole('tab', { name: 'Ссылка' }).click();
    return (await this.page.locator('.url').textContent()).trim();
  }

  async shoot(name) {
    await this.page.screenshot({ path: join(this.pictures, `${name}.png`) });
  }

  /** A picture in both themes, and the checks that a picture does not show. */
  async picture(name) {
    for (const colorScheme of ['light', 'dark']) {
      await this.page.emulateMedia({ colorScheme, reducedMotion: 'reduce' });
      await this.shoot(`${name}-${colorScheme}`);
      const problems = await this.page.evaluate(checkPage);
      if (problems.length > 0) fail(`${name}, ${colorScheme}: ${problems.join('; ')}`);
    }
    await this.page.emulateMedia({ colorScheme: null, reducedMotion: null });
  }
}

/** Someone with the app for computers and a profile in `folder`. */
export class Computer extends Person {
  constructor(name, { folder, relay, pictures, loopback = true, app = program }) {
    super(name, pictures);
    this.relay = relay;
    this.loopback = loopback;
    this.app = app;
    this.folder = join(folder, name);
    this.saved = join(folder, `${name}-saved`);
    mkdirSync(this.saved);
  }

  arguments() {
    return ['--profile', this.folder, '--relays', this.relay, ...(this.loopback ? ['--loopback'] : [])];
  }

  async start(picked = '') {
    const port = await freePort();
    this.child = start(this.app, this.arguments(), {
      stdio: ['ignore', 'inherit', 'inherit'],
      env: {
        ...process.env,
        // Nobody at this computer wants to hear the test. It reads the Russian texts.
        WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port} --mute-audio --lang=ru`,
        CONNECT_TEST_PICK: picked,
        CONNECT_TEST_SAVE: this.saved,
      },
    });
    const ended = exited(this.child).then((code) => fail(`the app ended with ${code}`));
    // It also ends when it is closed on purpose.
    ended.catch(() => {});
    await Promise.race([this.attach(port), ended]);
  }

  /** Closes the window as a user does and waits for the end of the process. */
  async close() {
    this.checkErrors();
    await this.browser.close();
    // Without /F Windows asks the window to close.
    execFileSync('taskkill', ['/PID', String(this.child.pid)], { stdio: 'ignore' });
    const code = await Promise.race([exited(this.child), sleep(20_000).then(() => 'timeout')]);
    if (code !== 0) fail(`the app of ${this.name} ended with ${code}`);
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
