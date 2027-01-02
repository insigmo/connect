// Runs the app on a phone and on this computer, with new profiles, and does what
// two people would do, calls included. The computer only imitates camera and sound.
//
//   npm run e2e:phone -- --serial <serial of adb> [--clear] [--loopback] [--notices] [--awake]
//
// Windows only, like two-profiles.mjs, and it needs the same programs. The phone
// must be unlocked and have a development build of the app. The run uses the
// app's own data on the phone, for calls and a voice message its camera and microphone, and nothing
// else:
//
// - It stops if the app has a profile there, unless `--clear` allows to delete it.
// - It sees the page of the app through the debugging port of the webview, never
//   the screen. The dialogs of the system are not opened: their answers are files
//   that only this app can see.
// - At the end the app has no profile and no test settings, and is still installed.
//
// Both sides use a relay on this computer, which the phone reaches through
// `adb reverse`. `--loopback` keeps the computer from connecting directly. `--notices`
// only looks at what the phone tells while the app is not on its screen. `--awake` does not
// let it sleep: a phone with a PIN is locked afterwards, and the run waits for its owner.

import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { rm } from 'node:fs/promises';
import { join } from 'node:path';
import { parseArgs } from 'node:util';
import { callScreen, Computer, config, fail, LIMIT, Person, sleep, startRelay, stopAll, until } from './people.mjs';

const { values: options } = parseArgs({
  options: { serial: { type: 'string' }, clear: { type: 'boolean' }, loopback: { type: 'boolean' }, notices: { type: 'boolean' }, awake: { type: 'boolean' } },
});
if (!options.serial) fail('--serial is missing, see `adb devices`');

const app = config.identifier;
const adbProgram = process.env.ADB ?? 'adb';
const adb = (args, more = {}) =>
  execFileSync(adbProgram, ['-s', options.serial, ...args], { encoding: 'utf8', timeout: 60_000, ...more });
const shell = (command, more) => adb(['shell', command], more);
/** Runs a command with the rights of the app, in its private folder. */
const asApp = (command, more) => shell(`run-as ${app} sh -c '${command}'`, more);

const here = import.meta.dirname;
const runs = join(here, '.run');
mkdirSync(runs, { recursive: true });
const folder = mkdtempSync(join(runs, 'phone-'));
const pictures = join(runs, 'phone');
rmSync(pictures, { recursive: true, force: true });
mkdirSync(pictures, { recursive: true });

const { report, press, stage, allow, forbid } = callScreen(shell);
const isOnCallScreen = () => shell("dumpsys activity activities | grep 'ResumedActivity' || true").includes('.CallActivity');

let steps = 0;
const step = (text) => console.log(`${String((steps += 1)).padStart(2)}. ${text}`);

/** Files that stand for the user's own ones. */
const document = (name) => `content://${app}.test-files/test/${encodeURIComponent(name)}`;

class Phone extends Person {
  constructor(name, relay) {
    super(name, pictures);
    this.relay = relay;
  }

  settings(more = {}) {
    const all = { CONNECT_RELAYS: this.relay, CONNECT_TEST_SAVE: document(''), KEEP_SCREEN_ON: 1, ...more };
    const text = Object.entries(all).map(([name, value]) => `${name}=${value}\n`).join('');
    asApp('mkdir -p files/test && cat > test-settings', { input: text });
  }

  put(name, content) {
    // On Windows adb changes line ends in its input and stops at some bytes.
    asApp(`mkdir -p files/test && base64 -d > "files/test/${name}"`, { input: content.toString('base64') });
  }

  read(name) {
    return adb(['exec-out', `run-as ${app} cat "files/test/${name}"`], { encoding: 'buffer', maxBuffer: 2 ** 28 });
  }

  objects() {
    return asApp('ls profile/files/objects').split(/\s+/).filter(Boolean);
  }

  pid() {
    try {
      return shell(`pidof ${app}`).trim();
    } catch {
      return '';
    }
  }

  /**
   * The webview of a phone takes a picture when it draws the next frame, and a
   * page where nothing moves has none. So one invisible point changes meanwhile.
   */
  async shoot(name) {
    await this.page.evaluate(() => {
      const point = document.body.appendChild(document.createElement('i'));
      point.style.cssText = 'position:fixed;left:0;top:0;width:1px;height:1px;opacity:.01;background:#777';
      let isOdd = false;
      const change = () => {
        point.style.width = (isOdd = !isOdd) ? '2px' : '1px';
        window.testFrames = requestAnimationFrame(change);
      };
      window.testPoint = point;
      change();
    });
    try {
      await super.shoot(name);
    } finally {
      await this.page.evaluate(() => {
        cancelAnimationFrame(window.testFrames);
        window.testPoint.remove();
      });
    }
  }

  /** Whether our app is on the screen. Asks for nothing about other apps. */
  isInFront() {
    return shell(`dumpsys activity activities | grep -c 'ResumedActivity.*${app}/' || true`).trim() !== '0';
  }

  async open() {
    shell(`am start -n ${app}/.MainActivity`);
    await until('the app in front', () => this.isInFront());
  }

  async start() {
    await this.open();
    await this.look();
  }

  /** Connects to the page of the running app. */
  async look() {
    await this.leave();
    await until('the webview', () => shell(`grep -c webview_devtools_remote_${this.pid()} /proc/net/unix`).trim() !== '0');
    this.port = adb(['forward', 'tcp:0', `localabstract:webview_devtools_remote_${this.pid()}`]).trim();
    await this.attach(this.port);
  }

  async leave() {
    this.checkErrors();
    await this.browser?.close();
    this.browser = undefined;
    this.closePort();
  }

  closePort() {
    if (this.port) adb(['forward', '--remove', `tcp:${this.port}`]);
    this.port = undefined;
  }

  press(key) {
    if (!this.isInFront()) fail('another app is in front');
    shell(`input keyevent ${key}`);
  }

  hasKeyboard() {
    return shell("dumpsys input_method | grep -c 'mInputShown=true' || true").trim() !== '0';
  }

  /** The first press of the back button belongs to an open keyboard. */
  async closeKeyboard() {
    if (!this.hasKeyboard()) return;
    this.press('KEYCODE_BACK');
    await until('the closed keyboard', () => !this.hasKeyboard());
  }

  async kill() {
    await this.leave();
    shell(`am force-stop ${app}`);
    await until('the end of the app', () => this.pid() === '');
  }

  openLink(link) {
    // In quotes for the shell of the phone; an invite has only harmless characters.
    if (!/^connect:\/\/invite\/[\w-]+$/.test(link)) fail('not an invite');
    shell(`am start -a android.intent.action.VIEW -c android.intent.category.BROWSABLE -d '${link}'`);
  }

  async path(id) {
    return this.page.evaluate((contact) => window.__TAURI_INTERNALS__.invoke('test_path', { id: contact }), id);
  }
}

async function add(host, guest, open) {
  await host.button('Показать мой контакт').click();
  const link = await host.invite();
  await open(link);
  await guest.page.getByRole('heading', { name: 'Попроситься в контакты?' }).waitFor();
  await guest.button('Попроситься').click();
  await host.button('Назад').click();
  await host.button(new RegExp(`${guest.name} хочет добавить вас`)).click();
  await host.button('Добавить').click();
  await host.page.locator('.card', { hasText: guest.name }).waitFor();
  await guest.page.locator('.card', { hasText: host.name }).waitFor();
}

async function removeContact(person, name) {
  const id = await person.contactId(name);
  await person.page.evaluate((contact) => window.__TAURI_INTERNALS__.invoke('remove_contact', { id: contact }), id);
  await person.page.getByRole('heading', { name: 'Здесь пока никого' }).waitFor();
}

/** Notices that are on the phone now, of our app only. */
const notices = () =>
  shell(`dumpsys notification --noredact --package ${app}`)
    .split(/(?=NotificationRecord\()/)
    // After the last one comes the history, which begins further to the left.
    .map((part) => part.split(/\n {0,2}\S/)[0])
    .filter((part) => part.startsWith('NotificationRecord(') && part.slice(0, 200).includes(`pkg=${app} `));
const hasNotice = (...texts) => notices().some((part) => texts.every((text) => part.includes(text)));

/** Behind the lock the page has no size, and nothing there counts as read. Only the owner unlocks it. */
async function unlocked() {
  const isLocked = () => shell("dumpsys window | grep -c 'isKeyguardShowing=true' || true").trim() !== '0';
  if (isLocked()) console.log('waiting until the phone is unlocked');
  await until('the unlocked phone', () => !isLocked(), 30 * LIMIT);
}

/** What the phone tells while the app is not on its screen. */
async function away(phone, computer) {
  const id = await phone.contactId(computer.name);
  const pid = phone.pid();
  const leave = async () => {
    shell('input keyevent KEYCODE_HOME');
    await until('the app in the background', () => !phone.isInFront());
    await sleep(1000);
  };
  const wake = () => {
    shell('input keyevent KEYCODE_WAKEUP');
    shell('wm dismiss-keyguard');
  };
  const openNotice = () => shell(`am start -n ${app}/.MainActivity -a android.intent.action.VIEW -d connect://talk/${id}`);

  await until('the service', () => hasNotice('channel=connection'));
  await leave();
  await computer.say('В кармане');
  await until('a notice', () => hasNotice('channel=messages', computer.name, 'В кармане'));
  step('a message arrives in the background and is shown');

  if (options.awake) await computer.say('Во сне');
  else {
    shell('dumpsys battery unplug');
    shell('input keyevent KEYCODE_SLEEP');
    shell('dumpsys deviceidle force-idle deep');
    try {
      await computer.say('Во сне');
      await until('a notice of the sleeping phone', () => hasNotice('channel=messages', 'Во сне'));
    } finally {
      shell('dumpsys deviceidle unforce');
      shell('dumpsys battery reset');
      wake();
    }
    step('a message arrives while Android sleeps deeply');
    await unlocked();
  }

  openNotice();
  await until('the app in front', () => phone.isInFront());
  await phone.message('Во сне').waitFor();
  await until('no notice of what was read', () => !hasNotice('channel=messages'));
  step('the notice opens its conversation and goes away');

  await leave();
  await phone.leave();
  const [, task] = new RegExp(`ActivityRecord\\{[^}]*${app}/\\.MainActivity[^}]* t(\\d+)`).exec(shell('dumpsys activity activities')) ?? fail('no task');
  shell(`am stack remove ${task}`);
  await sleep(2000);
  if (phone.pid() !== pid) fail('the app ended with its window');
  await computer.say('Окна уже нет');
  await until('a notice without a window', () => hasNotice('channel=messages', 'Окна уже нет'));
  openNotice();
  await until('the app in front', () => phone.isInFront());
  await phone.look();
  await phone.message('Окна уже нет').waitFor();
  if (phone.pid() !== pid) fail('the app was started again');
  step('removed from the recent apps it goes on, and gets a new window');

  await leave();
  if (!options.awake) {
    shell('input keyevent KEYCODE_SLEEP');
    await sleep(1000);
    await computer.button('Позвонить').click();
    await until('a notice of the call', () => hasNotice('channel=incoming-calls', computer.name));
    await until('the call screen of a sleeping phone', isOnCallScreen);
    press('answer');
    await stage('Active');
    await until('the end of the ringing', () => !hasNotice('channel=incoming-calls'));
    press('end');
    await computer.button('Закрыть').click();
    await until('the closed call screen', () => !isOnCallScreen());
    step('a call wakes the screen, rings, and is answered');
    wake();
    await unlocked();
  }

  await phone.leave();
  asApp(`kill -9 ${pid}`);
  await until('the hint that the app sleeps', () => hasNotice('channel=state'));
  step('after Android has ended the app, it says that nothing arrives');
  await phone.start();
  await until('no hint', () => !hasNotice('channel=state') && hasNotice('channel=connection'));
  await phone.chat(computer.name);
}

async function run() {
  await unlocked();
  const hasProfile = asApp('ls profile/messages.db 2>/dev/null || true').trim() !== '';
  if (hasProfile && !options.clear) fail('the app on the phone has a profile; --clear deletes it');
  shell(`am force-stop ${app}`);
  shell(`pm clear ${app}`);
  // The run reads the Russian texts, whatever the language of the phone.
  shell(`cmd locale set-app-locales ${app} --user 0 --locales ru-RU`);

  const relay = await startRelay();
  const { port } = new URL(relay);
  adb(['reverse', `tcp:${port}`, `tcp:${port}`]);
  const phone = new Phone('Пиксель', relay);
  const computer = new Computer('Компьютер', { folder, relay, pictures, loopback: options.loopback ?? false });
  const people = [phone, computer];
  const content = Buffer.from('Одинаковое содержимое. '.repeat(50_000));
  const estimate = join(folder, 'Смета.txt');
  writeFileSync(estimate, content);
  const icon = join(here, '../src-tauri/icons/icon.png');
  try {
    phone.settings();
    allow();
    await phone.start();
    await computer.start(estimate);
    await phone.picture('start');
    for (const person of people) await person.createProfile();
    await phone.picture('people-empty');
    step('two profiles created, the keys of the phone are in its Keystore');

    // The phone invites.
    await add(phone, computer, async (link) => {
      await computer.button('У меня есть приглашение').click();
      await computer.page.getByRole('textbox').fill(link);
      await computer.button('Дальше').click();
    });
    step('the computer followed a link of the phone');
    await removeContact(phone, computer.name);
    await removeContact(computer, phone.name);

    // The computer invites; the phone gets the link from the system.
    await add(computer, phone, async (link) => phone.openLink(link));
    step('the phone followed a link that the system opened');

    await phone.chat(computer.name);
    await computer.chat(phone.name);
    await phone.say('Привет с телефона');
    await computer.message('Привет с телефона').waitFor();
    await phone.message('Привет с телефона').getByText('прочитано').waitFor();
    await computer.say('Привет с компьютера');
    await phone.message('Привет с компьютера').waitFor();
    step('messages both ways, delivered and read');

    await away(phone, computer);
    if (options.notices) {
      await phone.leave();
      await computer.close();
      return;
    }

    const id = await phone.contactId(computer.name);
    let path = null;
    for (let tries = 0; tries < 60 && !path?.includes('Direct'); tries += 1) {
      path = await phone.path(id);
      await sleep(250);
    }
    step(`the way between them: ${path}`);

    // To the background with the button of the phone, and back.
    await phone.closeKeyboard();
    await phone.page.getByRole('textbox', { name: 'Сообщение' }).waitFor();
    phone.press('KEYCODE_BACK');
    await phone.page.getByRole('textbox', { name: 'Сообщение' }).waitFor({ state: 'detached' });
    if (!phone.isInFront()) fail('the first press left the app');
    const pid = phone.pid();
    phone.press('KEYCODE_BACK');
    await until('the app in the background', () => !phone.isInFront());
    if (phone.pid() !== pid) fail('the app ended');
    await computer.say('Пока телефон в кармане');
    await sleep(3000);
    await phone.open();
    if (phone.pid() !== pid) fail('the app was started again');
    await phone.chat(computer.name);
    await phone.message('Пока телефон в кармане').waitFor();
    await computer.message('Пока телефон в кармане').getByText('прочитано').waitFor();
    step('the back button closes the page, then leaves the app; a message arrives after the return');

    await phone.kill();
    await computer.page.locator('.chead').getByText('был(а) в сети в').waitFor();
    await computer.say('Телефон убили?');
    await computer.message('Телефон убили?').getByText('ждёт получателя').waitFor();
    phone.settings({ CONNECT_TEST_PICK: document('Фото с телефона.png') });
    phone.put('Фото с телефона.png', readFileSync(icon));
    await phone.start();
    await phone.chat(computer.name);
    await phone.message('Телефон убили?').waitFor();
    await phone.message('Привет с компьютера').waitFor();
    step('killed and started again: the history is there, the waiting message arrives');

    for (const count of [1, 2]) {
      await computer.button('Приложить файлы').click();
      await computer.page.locator('.picked li').waitFor();
      await computer.button('Отправить').click();
      const save = phone.button('Сохранить файл Смета.txt');
      await until(`file ${count}`, async () => (await save.count()) === count);
      for (const person of people) {
        const stored = person.objects();
        if (stored.length !== 1) fail(`${person.name} keeps ${stored.length} files after ${count} messages`);
      }
    }
    await phone.button('Сохранить файл Смета.txt').last().click();
    await phone.page.getByText('Файл сохранён.').waitFor();
    if (!phone.read('Смета.txt').equals(content)) fail('the file that the phone saved differs');
    step('a file to the phone, twice: one copy on each side, saved unchanged');

    for (const count of [1, 2]) {
      await phone.button('Приложить файлы').click();
      await phone.page.locator('.picked li').waitFor();
      await phone.button('Отправить').click();
      const shown = computer.page.getByRole('button', { name: 'Открыть картинку Фото с телефона.png' }).locator('img');
      await until(`picture ${count}`, async () => (await shown.count()) === count);
      await until('the drawing', () => shown.last().evaluate((image) => image.complete && image.naturalWidth > 0));
      if (computer.objects().length !== 2 || phone.objects().length !== 2) fail('a second copy was kept');
    }
    const left = asApp('ls cache/outgoing 2>/dev/null || true').trim();
    if (left) fail(`copies of sent files are left: ${left}`);
    const own = phone.page.getByRole('button', { name: 'Открыть картинку Фото с телефона.png' }).locator('img').last();
    await until('the picture on the phone', () => own.evaluate((image) => image.complete && image.naturalWidth > 0));
    step('a picture from the phone, twice: one copy on each side');

    await phone.closeKeyboard();
    await phone.picture('chat');
    await own.click();
    await phone.page.locator('dialog[open]').waitFor();
    phone.press('KEYCODE_BACK');
    await phone.page.locator('dialog[open]').waitFor({ state: 'detached' });
    await phone.page.getByRole('textbox', { name: 'Сообщение' }).waitFor();
    step('the back button closes a dialog and leaves the page open');

    // A finger on the page itself, because `adb` cannot hold one and look at the same time.
    const finger = await phone.page.context().newCDPSession(phone.page);
    const touch = (type, ...touchPoints) => finger.send('Input.dispatchTouchEvent', { type, touchPoints });
    const { x, y, width, height } = await phone.button('Записать голосовое сообщение').boundingBox();
    const at = { x: x + width / 2, y: y + height / 2 };
    const spoken = phone.page.locator('.recording time');
    await touch('touchStart', at);
    await spoken.filter({ hasText: '0:02' }).waitFor();
    await touch('touchMove', { x: at.x - 150, y: at.y });
    await spoken.waitFor({ state: 'detached' });
    await touch('touchEnd');
    await touch('touchStart', at);
    await spoken.filter({ hasText: '0:03' }).waitFor();
    await touch('touchMove', { x: at.x, y: at.y - 90 });
    await touch('touchEnd');
    await spoken.filter({ hasText: '0:04' }).waitFor();
    await phone.button('Отправить').click();
    const voice = (person) => person.page.locator('.row:not(.me) .voice');
    const hear = async (person) => {
      await person.button('Слушать').last().click();
      await person.button('Скорость 1x').waitFor();
      await person.page.locator('.voice-time', { hasText: /^0:02 \// }).waitFor();
      await person.button('Скорость 1x').waitFor({ state: 'detached' });
    };
    await voice(computer).waitFor();
    if ((await phone.page.locator('.voice').count()) !== 1) fail('the voice message that was cancelled is there');
    await phone.picture('voice');
    await hear(computer);
    await computer.button('Записать голосовое сообщение').click();
    await computer.page.locator('.recording time', { hasText: '0:03' }).waitFor();
    await computer.button('Отправить').click();
    await voice(phone).waitFor();
    await hear(phone);
    step('a voice message is cancelled, recorded without holding, and heard on the other side, both ways');

    const screen = computer.page.locator('.call-screen');
    await phone.button('Видеозвонок').click();
    await until('the call screen', isOnCallScreen);
    await screen.getByText('Входящий видеозвонок').waitFor();
    await stage('Ringing');
    await computer.button('Ответить').click();
    await stage('Active');
    // Frames of the camera arrive: the size comes from the running call.
    await screen.getByText(/\d+p, задержка \d+/).waitFor();
    press('mute');
    await screen.getByText('Микрофон собеседника выключен').waitFor();
    press('camera');
    await screen.getByText('Камера собеседника выключена').waitFor();
    phone.press('KEYCODE_BACK');
    await until('the page below', () => phone.isInFront() && !isOnCallScreen());
    await phone.say('Пишу во время звонка');
    await phone.button(/Вернуться/).click();
    await until('the call screen again', isOnCallScreen);
    await computer.button('Завершить').click();
    await until('the closed call screen', () => !isOnCallScreen());
    step(`the phone calls, and the screen follows both sides: ${report().stage}`);

    await computer.button('Позвонить').click();
    await until('the incoming call', isOnCallScreen);
    await stage('Incoming');
    press('answer');
    await stage('Active');
    await screen.getByText(/задержка \d+/).waitFor();
    press('end');
    await screen.getByText('Собеседник завершил разговор').waitFor();
    await computer.button('Закрыть').click();
    await until('the closed call screen', () => !isOnCallScreen());
    await computer.button('Позвонить').click();
    await until('the second incoming call', isOnCallScreen);
    press('decline');
    await screen.getByText('Собеседник отклонил звонок').waitFor();
    await computer.button('Закрыть').click();
    await until('the closed call screen', () => !isOnCallScreen());
    step('the phone is called, answers and hangs up, then declines');

    const refused = await phone.page.evaluate(async () => {
      const tries = ['plugin:phone|loadSecret', 'plugin:phone|copyIn', 'plugin:dialog|open'];
      const results = await Promise.allSettled(tries.map((name) => window.__TAURI_INTERNALS__.invoke(name, { name: 'a' })));
      return results.every(({ status, reason }) => status === 'rejected' && /not allowed|not found/.test(String(reason)));
    });
    if (!refused) fail('the page can call the plugins');
    step('the page cannot call the plugins itself');

    await phone.button('Назад').click();
    await phone.picture('people');
    await phone.page.getByRole('navigation').getByRole('button', { name: 'Настройки', exact: true }).click();
    await phone.picture('me');
    await phone.leave();
    await computer.close();
    step('done');
  } finally {
    await stopAll();
    // adb does not remove a port while a connection uses it.
    await phone.browser?.close().catch(() => {});
    const last = [
      () => computer.deleteKeys(),
      () => shell(`am force-stop ${app}`),
      // Removes the profile, its keys and the test settings.
      () => shell(`pm clear ${app}`),
      forbid,
      () => phone.closePort(),
      () => adb(['reverse', '--remove', `tcp:${port}`]),
    ];
    for (const clean of last) {
      try {
        clean();
      } catch (error) {
        console.error(`not cleaned up: ${error.message}`);
      }
    }
  }
}

let isDone = false;
try {
  await run();
  isDone = true;
} finally {
  if (isDone) await rm(folder, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 });
  else console.log(`the profile of the computer is still in ${folder}`);
}
console.log(`all ${steps} steps passed, pictures in ${pictures}`);
process.exit(0);
