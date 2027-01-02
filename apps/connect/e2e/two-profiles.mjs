// Runs two real apps with two new profiles on this computer and does what two
// people would do: invite, approve, talk, be away, send a file twice, send a voice
// message, call.
//
//   npm run e2e [-- --keep]
//
// Windows only: it talks to the webviews through the debugging port of
// WebView2. It needs the interface in `dist` and these programs:
//
//   cargo build -p connect-app --features tauri/custom-protocol,imitated-calls
//   cargo build -p connect-app --example local_relay
//
// The calls have neither camera nor sound: the program imitates them, and says so. In place
// of the microphone it has a tone, and the webviews are muted, so nothing is heard either.
//
// The profiles are in new folders and use a relay on this computer. The keys go
// to entries of the system's key storage that are named after these profiles;
// they are deleted at the end. No other profile is touched.

import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { rm } from 'node:fs/promises';
import { join } from 'node:path';
import { Computer, exited, fail, program, sleep, start, startRelay, stopAll, until } from './people.mjs';

const here = import.meta.dirname;
const runs = join(here, '.run');
mkdirSync(runs, { recursive: true });
const folder = mkdtempSync(join(runs, 'two-profiles-'));
const pictures = join(runs, 'real');
rmSync(pictures, { recursive: true, force: true });
mkdirSync(pictures, { recursive: true });

let steps = 0;
const step = (text) => console.log(`${String((steps += 1)).padStart(2)}. ${text}`);

/** Asks one window of a program to close, as its cross does. */
function closeWindow(pid, title) {
  const script = [
    "Add-Type -Namespace Test -Name User -MemberDefinition @'",
    "[DllImport(\"user32.dll\", CharSet = CharSet.Unicode)] public static extern System.IntPtr FindWindowEx(System.IntPtr parent, System.IntPtr after, string type, string title);",
    "[DllImport(\"user32.dll\")] public static extern uint GetWindowThreadProcessId(System.IntPtr window, out uint process);",
    "[DllImport(\"user32.dll\")] public static extern bool PostMessage(System.IntPtr window, uint message, System.IntPtr w, System.IntPtr l);",
    "'@",
    "$window = [System.IntPtr]::Zero",
    "$count = 0",
    "while (($window = [Test.User]::FindWindowEx([System.IntPtr]::Zero, $window, [NullString]::Value, $env:TITLE)) -ne [System.IntPtr]::Zero) {",
    "  $owner = 0",
    "  $null = [Test.User]::GetWindowThreadProcessId($window, [ref]$owner)",
    "  if ($owner -eq $env:PROCESS) { $null = [Test.User]::PostMessage($window, 0x10, [System.IntPtr]::Zero, [System.IntPtr]::Zero); $count++ }",
    "}",
    "if ($count -ne 1) { throw \"windows found: $count\" }",
  ].join('\n');
  execFileSync('powershell', ['-NoProfile', '-Command', script], { env: { ...process.env, TITLE: title, PROCESS: String(pid) } });
}

async function run() {
  const address = await startRelay();
  step(`relay at ${address}`);

  const ira = new Computer('Ира', { folder, relay: address, pictures });
  const oleg = new Computer('Олег', { folder, relay: address, pictures });
  const people = [ira, oleg];
  const content = Buffer.from('Одинаковое содержимое. '.repeat(50_000));
  const file = join(folder, 'Смета.txt');
  writeFileSync(file, content);
  try {
    await ira.start(file);
    await oleg.start();
    await ira.picture('start');
    for (const person of people) await person.createProfile();
    await ira.picture('people-empty');
    step('two profiles created');

    const second = start(program, [...ira.arguments(), 'connect://invite/x'], { stdio: 'ignore' });
    if ((await exited(second)) !== 0) fail('the second start failed');
    await ira.page.getByRole('heading', { name: 'Приглашение' }).waitFor();
    await ira.page.getByText('Это не приглашение').waitFor();
    await ira.button('Назад').click();
    step('a second start ends and hands its link to the first');

    await ira.button('Показать мой контакт').click();
    await ira.page.locator('.qr path').waitFor();
    await ira.picture('share-qr');
    const link = await ira.invite();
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

    const field = (person) => person.page.getByRole('textbox', { name: 'Сообщение' });
    // The other side is told once in three seconds, and was with the message before.
    await sleep(3_000);
    await field(oleg).fill('Я ещё не допи');
    await ira.page.locator('.chead').getByText('печатает…').waitFor();
    await ira.page.locator('.card').getByText('печатает…').waitFor();
    // It ends by itself.
    await ira.page.locator('.chead').getByText('в сети', { exact: true }).waitFor();
    step('one sees that the other is writing');

    await oleg.close();
    await ira.page.locator('.chead').getByText('был(а) в сети в').waitFor();
    await ira.say('Ты куда пропал?');
    await ira.message('Ты куда пропал?').getByText('ждёт получателя').waitFor();
    await ira.page.getByText('Олег не в сети. Сообщение хранится у вас').waitFor();
    await ira.picture('chat-waiting');
    step('a message waits while the other app is closed');

    await oleg.start(join(here, '../src-tauri/icons/icon.png'));
    await oleg.chat('Ира');
    await oleg.message('Ты куда пропал?').waitFor();
    await ira.message('Ты куда пропал?').getByText('прочитано').waitFor();
    if ((await field(oleg).inputValue()) !== 'Я ещё не допи') fail('the draft is lost');
    await field(oleg).fill('');
    step('it arrives after a new start, the profile, the history and the draft are still there');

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

    // The clipboard of this computer belongs to its user, so the page gets a made up one.
    await field(oleg).evaluate(async (input) => {
      const canvas = Object.assign(document.createElement('canvas'), { width: 300, height: 200 });
      canvas.getContext('2d').fillRect(0, 0, 300, 100);
      const blob = await new Promise((done) => canvas.toBlob(done));
      const clipboardData = new DataTransfer();
      clipboardData.items.add(new File([blob], 'image.png', { type: 'image/png' }));
      input.dispatchEvent(new ClipboardEvent('paste', { clipboardData, bubbles: true, cancelable: true }));
    });
    const isShown = (image) => image.evaluate((element) => element.complete && element.naturalWidth === 300);
    await until('the pasted picture before it is sent', () => isShown(oleg.page.locator('.picked img')));
    await field(oleg).fill('Смотри');
    await oleg.button('Отправить').click();
    const pasted = ira.message('Смотри');
    await until('the pasted picture', () => isShown(pasted.locator('.picture img')));
    await pasted.hover();
    await pasted.getByRole('button', { name: 'Действия с сообщением' }).click();
    await ira.page.locator('.popup').waitFor();
    await ira.picture('chat-menu');
    await ira.button('Переслать').click();
    await ira.page.getByRole('checkbox').first().check();
    await ira.button('Переслать').click();
    await until('the picture that was passed on', () => isShown(oleg.page.locator('.row:not(.me)').last().locator('.picture img')));
    step('a picture is pasted, sent and passed on');

    await oleg.button('Записать голосовое сообщение').click();
    await oleg.page.locator('.recording time', { hasText: '0:03' }).waitFor();
    await oleg.picture('voice-recording');
    await oleg.button('Отправить').click();
    const voice = (person) => person.page.locator('.row', { has: person.page.locator('.voice') }).last();
    const length = voice(ira).locator('.voice-time');
    await length.filter({ hasText: /^0:0[3-9]$/ }).waitFor();
    // The made-up voice becomes louder and louder, so the picture is not flat.
    const bars = await voice(ira).locator('.wave path').first().getAttribute('d');
    if (new Set(bars.match(/v[\d.]+/g)).size < 5) fail(`the picture of the voice message is ${bars}`);
    await ira.button('Слушать').click();
    await length.filter({ hasText: /^0:01 \/ / }).waitFor();
    await ira.button('Пауза').click();
    await ira.button('Скорость 1x').click();
    await ira.button('Скорость 1,5x').click();
    await voice(ira).getByRole('slider').click({ position: { x: 5, y: 20 } });
    await length.filter({ hasText: /^0:00 \/ / }).waitFor();
    await ira.button('Пауза').click();
    await ira.picture('voice');
    await ira.button('Слушать').click();
    // At its end the speed is no longer offered.
    await ira.button('Скорость 2x').waitFor({ state: 'hidden' });
    step('a voice message is recorded, sent and heard at other speeds');

    await voice(ira).hover();
    await voice(ira).getByRole('button', { name: 'Действия с сообщением' }).click();
    await ira.button('Сохранить как файл').click();
    await ira.page.getByText('Файл сохранён.').waitFor();
    const [saved] = readdirSync(ira.saved).filter((name) => /^voice-\d{8}-\d{6}\.ogg$/.test(name));
    const sound = readFileSync(join(ira.saved, saved));
    if (sound.toString('latin1', 0, 4) !== 'OggS' || !sound.includes('OpusHead')) fail('the saved voice message is no sound');
    // What an older webview of Apple gets instead.
    const plain = await ira.page.evaluate(async (bytes) => {
      const { invoke } = window.__TAURI_INTERNALS__;
      const digest = async (data) => [...new Uint8Array(await crypto.subtle.digest('SHA-256', data))].join();
      const overview = await invoke('overview');
      const messages = await invoke('messages', { contact: overview.people[0].id, start: { from: 'newest' }, limit: 9 });
      const { hash } = messages.flatMap(({ files }) => files).findLast(({ name }) => name.endsWith('.ogg'));
      const isSame = (await digest(await invoke('voice_sound', { id: hash, plain: false }))) === (await digest(new Uint8Array(bytes)));
      const url = URL.createObjectURL(new Blob([await invoke('voice_sound', { id: hash, plain: true })], { type: 'audio/wav' }));
      const audio = new Audio(url);
      await new Promise((done, stop) => Object.assign(audio, { onloadedmetadata: done, onerror: () => stop(audio.error) }));
      return { isSame, seconds: audio.duration };
    }, [...sound]);
    if (!plain.isSame || !(plain.seconds > 3 && plain.seconds < 20)) fail(`the sound differs: ${JSON.stringify(plain)}`);
    await voice(ira).hover();
    await voice(ira).getByRole('button', { name: 'Действия с сообщением' }).click();
    await ira.button('Переслать').click();
    await ira.page.getByRole('checkbox').first().check();
    await ira.button('Переслать').click();
    await until('the voice message that was passed on', () => oleg.page.locator('.row:not(.me) .voice').isVisible());
    step('it is saved as a file, can be heard without its codec and is passed on');

    await ira.message('Как дела?').hover();
    await ira.message('Как дела?').getByRole('button', { name: 'Действия с сообщением' }).click();
    await ira.button('Изменить').click();
    await ira.page.getByRole('textbox', { name: 'Сообщение' }).fill('Привет! Всё хорошо?');
    await ira.button('Сохранить изменение').click();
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

    // The end of one call is still on the screen when the next one begins.
    const screen = (person) => person.page.locator('.call-screen');
    const events = (person) => person.page.locator('.event');
    await ira.button('Видеозвонок').click();
    await screen(oleg).getByText('Входящий видеозвонок').waitFor();
    await screen(ira).getByText('Ждём ответа').waitFor();
    await oleg.picture('call-incoming');
    await ira.picture('call-ringing');
    await oleg.button('Ответить').click();
    for (const person of people) {
      await screen(person).getByText('Напрямую').waitFor();
      // Frames really travel: the numbers come from the running call.
      await screen(person).getByText(/\d+p, задержка \d+/).waitFor();
      await screen(person).getByText('камера и звук не настоящие').waitFor();
    }
    step('a video call rings, is answered and runs over the direct path');

    await ira.button('Без звука').click();
    await screen(oleg).getByText('Микрофон собеседника выключен').waitFor();
    await ira.button('Без видео').click();
    await screen(oleg).getByText('Камера собеседника выключена').waitFor();
    await oleg.picture('call-active');
    const width = () => ira.page.evaluate(() => innerWidth);
    const full = await width();
    await ira.button('Маленькое окно поверх всех').click();
    await until('a small window', async () => (await width()) < 400, 10_000);
    await ira.picture('call-small');
    await ira.button('Вернуть окно').click();
    await until('the window as before', async () => (await width()) === full, 10_000);
    await ira.button('Записать разговор').click();
    await screen(oleg).getByText('Собеседник записывает разговор').waitFor();
    await oleg.picture('call-recorded');
    await ira.button('Остановить запись').click();
    await screen(oleg).getByText('Собеседник записывает разговор').waitFor({ state: 'detached' });
    await ira.button('Свернуть звонок').click();
    await ira.say('Пишу во время звонка');
    await ira.picture('call-hidden');
    await ira.button(/Вернуться/).click();
    await oleg.button('Завершить').click();
    await screen(ira).getByText('Собеседник завершил разговор').waitFor();
    await ira.button('Закрыть').click();
    await oleg.message('Пишу во время звонка').waitFor();
    await events(ira).getByText(/Исходящий видеозвонок, \d+/).waitFor();
    await events(oleg).getByText(/Входящий видеозвонок, \d+/).waitFor();
    step('microphone and camera states, a message during the call, and the history');

    await oleg.button('Позвонить').click();
    await screen(ira).getByText('Входящий звонок').waitFor();
    await ira.button('Отклонить').click();
    await screen(oleg).getByText('Собеседник отклонил звонок').waitFor();
    await oleg.button('Закрыть').click();
    await oleg.button('Позвонить').click();
    await screen(ira).getByText('Входящий звонок').waitFor();
    await oleg.button('Отменить').click();
    await events(ira).getByText('Пропущенный звонок').waitFor();
    await events(ira).getByText('Вы отклонили звонок').waitFor();
    await until('the end of the call', async () => (await screen(ira).count()) === 0, 10_000);
    step('a call is declined, another one missed');

    // A click that waits until the button is free would find the call of the other on it.
    await Promise.all([ira, oleg].map((person) => person.button('Позвонить').dispatchEvent('click')));
    for (const person of people) await screen(person).getByText('Напрямую').waitFor();
    await ira.button('Завершить').click();
    await screen(oleg).getByText('Собеседник завершил разговор').waitFor();
    await oleg.button('Закрыть').click();
    step('both call at once and get one call');

    await ira.page.getByRole('navigation').getByRole('button', { name: 'Чаты', exact: true }).click();
    await ira.chat('Олег');
    await field(ira).fill('Начато в главном окне');
    await ira.page.locator('.chead').getByRole('button', { name: 'Олег', exact: true }).click();
    await ira.button('Открыть в отдельном окне').click();
    const pages = () => ira.browser.contexts()[0].pages();
    await until('the second window', () => pages().length === 2);
    const own = pages().find((page) => page !== ira.page);
    own.on('pageerror', (error) => ira.errors.push(error.message));
    await own.locator('.app.solo .chead').getByText('Олег').waitFor();
    const written = own.getByRole('textbox', { name: 'Сообщение' });
    await until('the draft in the window', async () => (await written.inputValue()) === 'Начато в главном окне');
    await written.fill('Из отдельного окна');
    await own.getByRole('button', { name: 'Отправить' }).click();
    await oleg.message('Из отдельного окна').waitFor();
    await oleg.say('Вижу');
    await own.locator('.row', { hasText: 'Вижу' }).waitFor();
    // Closing it must leave the app and its main window as they were.
    closeWindow(ira.child.pid, 'Олег');
    await until('the window to be gone', () => pages().length === 1);
    await ira.chat('Олег');
    await oleg.say('А главное окно?');
    await ira.message('А главное окно?').waitFor();
    step('a conversation in a window of its own, which closes without the app');

    // The real commands have names of their own for what the interface passes.
    await field(ira).fill('Пришло тихо');
    await ira.page.locator('.holds').click({ button: 'right' });
    await ira.button('Отправить без звука').click();
    await oleg.message('Пришло тихо').waitFor();
    await ira.message('Пришло тихо').click({ button: 'right' });
    await ira.button('Закрепить').click();
    const pinned = (person) => person.page.locator('.pinned-bar');
    await pinned(oleg).getByText('Пришло тихо').waitFor();
    await pinned(oleg).getByRole('button', { name: 'Открепить' }).click();
    await until('no pin', async () => (await pinned(ira).count()) === 0);
    step('a message is sent without sound, pinned for both and unpinned by the other');

    await ira.button('Новый чат').click();
    await ira.button('Избранное').click();
    await field(ira).fill('Заметка себе');
    await ira.page.getByRole('button', { name: 'Отправить' }).click();
    await ira.message('Заметка себе').waitFor();
    await ira.message('Заметка себе').click({ button: 'right' });
    await ira.button('Закрепить').click();
    await ira.page.locator('.pinned-bar').getByText('Заметка себе').waitFor();
    step('a note is saved for oneself and pinned in its group');

    await ira.button('Доска').click();
    const canvas = ira.page.locator('.board');
    const box = await canvas.boundingBox();
    await ira.page.mouse.move(box.x + box.width * 0.2, box.y + box.height * 0.3);
    await ira.page.mouse.down();
    await ira.page.mouse.move(box.x + box.width * 0.5, box.y + box.height * 0.5, { steps: 8 });
    await ira.page.mouse.move(box.x + box.width * 0.8, box.y + box.height * 0.3, { steps: 8 });
    await ira.page.mouse.up();
    // Read back from the database, not only shown while it is sent.
    await ira.button('Назад').click();
    await ira.button('Доска').click();
    await until('the line after opening again', async () => (await ira.page.locator('.board path').count()) === 1);
    await ira.picture('board');
    await ira.button('Убрать свою последнюю линию').click();
    await until('no line', async () => (await ira.page.locator('.board path').count()) === 0);
    await ira.button('Назад').click();
    step('a line is drawn on the board, read back and taken off');

    await ira.button('Новый чат').click();
    await ira.button('Передать файл без контакта').click();
    await ira.button('Выбрать файл').click();
    const offered = await ira.page.locator('.url').innerText();
    await ira.picture('give');
    await oleg.button('Новый чат').click();
    await oleg.button('У меня есть приглашение').click();
    await oleg.page.getByRole('textbox').fill(offered);
    await oleg.button('Дальше').click();
    await oleg.button('Получить').click();
    await oleg.page.getByText('Файл сохранён в «Избранном».').waitFor();
    await ira.page.getByText('Файл получен.').waitFor();
    await oleg.button('Сохранить файл Смета.txt').last().waitFor();
    step('a file is handed over by its code and lands in the saved messages');

    await ira.page.getByRole('navigation').getByRole('button', { name: 'Звонки', exact: true }).click();
    await until('all calls in the list', async () => (await ira.page.locator('.calls li').count()) === 4);
    await ira.picture('calls');
    await ira.page.getByRole('navigation').getByRole('button', { name: 'Настройки', exact: true }).click();
    await ira.picture('me');
    for (const person of people) await person.close();
    step('both apps close properly');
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
    // The processes of the webview outlive the app for a moment.
    await rm(folder, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 });
  } else console.log(`the profiles are still in ${folder}`);
}
console.log(`all ${steps} steps passed, pictures in ${pictures}`);
process.exit(0);
