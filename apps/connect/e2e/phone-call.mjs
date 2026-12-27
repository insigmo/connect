// A real call between a phone and this computer: camera, codecs, sound and the
// call screen of the phone, without any signalling.
//
//   npm run e2e:phone-call -- --serial <serial of adb> [--only <name>] [--pictures] [--keep]
//
// Needs a development build of the app on the phone and, from the root,
//   cargo build -p connect-call --example phone_peer
//   cargo build -p connect-app --example local_relay
//
// The phone must be unlocked, show its home screen and be in the same network. The
// other side sends back what it gets, so the phone calls itself. The run
//
// - grants the app the camera and the microphone, and takes both back at the end;
// - never starts while another app is in front, and stops if one appears;
// - writes what the camera saw to a file on this computer only to look at its
//   format with `ffprobe`, and deletes it at once.
//
// `--pictures` also keeps pictures of the call screen on this computer. They show
// whoever is in front of the phone, so delete them afterwards.
//
// It prints numbers. Whether they are good is for people to judge; the run fails
// only if something does not work at all.

import { execFileSync, spawnSync } from 'node:child_process';
import { mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { parseArgs } from 'node:util';
import { callScreen, config, exited, fail, sleep, start, startRelay, stopAll, until } from './people.mjs';

const { values: options } = parseArgs({
  options: { serial: { type: 'string' }, only: { type: 'string' }, keep: { type: 'boolean' }, pictures: { type: 'boolean' } },
});
if (!options.serial) fail('--serial is missing, see `adb devices`');

const app = config.identifier;
const here = import.meta.dirname;
const target = process.env.CARGO_TARGET_DIR ?? resolve(here, '../../../target');
const peerProgram = join(target, 'debug/examples/phone_peer.exe');
const pictures = join(here, '.run', 'phone-call');
mkdirSync(pictures, { recursive: true });

const adb = (args, more = {}) =>
  execFileSync(process.env.ADB ?? 'adb', ['-s', options.serial, ...args], { encoding: 'utf8', timeout: 60_000, ...more });
const shell = (command, more) => adb(['shell', command], more);
const { tell, report, press, stage, allow, forbid } = callScreen(shell);

const front = () => shell("dumpsys activity activities | grep 'ResumedActivity' || true").trim();
const isOurs = () => front().includes(`${app}/`);
const isFree = () => {
  const isLocked = shell("dumpsys window | grep -c 'isKeyguardShowing=true' || true").trim() !== '0';
  const isAwake = shell('dumpsys power | grep -c mWakefulness=Awake || true').trim() !== '0';
  return isAwake && !isLocked && (isOurs() || /launcher/i.test(front()));
};

async function openApp() {
  if (!isFree()) fail('the phone is locked or in use');
  shell(`am start -n ${app}/.MainActivity`);
  await until('the app in front', isOurs);
  // Until the Rust side has started.
  await sleep(2500);
}

/** Begins a trial on the phone and returns the ticket. */
async function begin(extras = '') {
  if (!isOurs()) fail('another app is in front');
  tell('begin', extras);
  let ticket;
  await until('the ticket', () => {
    const { ticket: got, error } = report();
    if (error) fail(error);
    return (ticket = got) != null;
  });
  return ticket;
}

/** Runs the other side and collects its lines. */
function answer(ticket, more) {
  const peer = start(peerProgram, [ticket, ...more], { stdio: ['ignore', 'pipe', 'inherit'] });
  const lines = [];
  createInterface({ input: peer.stdout }).on('line', (line) => lines.push(JSON.parse(line)));
  return { peer, lines };
}

async function over() {
  await until('the closed call screen', () => report().screen === 'closed' && !front().includes('CallActivity'), 10_000);
}

function shoot(name) {
  if (!options.pictures) return;
  if (!isOurs()) fail('another app is in front');
  const picture = adb(['exec-out', 'screencap -p'], { encoding: 'buffer', maxBuffer: 2 ** 27 });
  writeFileSync(join(pictures, `${name}.png`), picture);
}

const middle = (values) => [...values].sort((a, b) => a - b)[Math.floor(values.length / 2)];

/** Format, size and number of the recorded pictures. */
function look(file) {
  const fields = 'stream=codec_name,profile,width,height';
  const probe = (...args) => spawnSync('ffprobe', ['-v', 'error', ...args, file], { encoding: 'utf8' }).stdout.trim();
  const stream = probe('-show_entries', fields, '-of', 'csv=p=0');
  const sizes = probe('-show_entries', 'frame=width,height,pict_type', '-of', 'csv=p=0').split(/\r?\n/);
  const count = {};
  for (const size of sizes) count[size] = (count[size] ?? 0) + 1;
  return { stream, frames: count };
}

const steps = {
  /** The phone sees itself. Buttons, texts, format, times. */
  async mirror() {
    const file = join(pictures, 'camera.h265');
    const { peer, lines } = answer(await begin(), ['--echo', '--seconds', '40', '--record', file]);
    await stage('Active');
    await sleep(12_000);
    report();
    await sleep(8_000);
    const { ticket: _, ...steady } = report();
    console.log(JSON.stringify(steady, null, 1));
    shoot('call');
    report();
    press('switch');
    await sleep(4000);
    const back = report();
    console.log('back camera:', JSON.stringify(back.timings));
    if (!back.timings['camera to drawn']) fail('the other camera gives no pictures');
    shoot('back-camera');
    press('mute');
    press('speaker');
    press('camera');
    await sleep(1500);
    const quiet = report();
    console.log(quiet.screen);
    shoot('camera-off');
    for (const wanted of ['isMuted=true', 'isCameraOn=false', 'route=EARPIECE']) {
      if (!quiet.screen.includes(wanted)) fail(`the buttons did not lead to ${wanted}`);
    }
    press('camera');
    await sleep(2500);
    const again = report();
    if (!again.screen.includes('isCameraOn=true') || !again.timings['camera to drawn']) fail('the camera did not come back');
    press('end');
    await over();
    await exited(peer);
    console.log('at the peer:', JSON.stringify(lines.slice(8, 20)));
    console.log(JSON.stringify(look(file)));
    rmSync(file);
  },

  /** The same with the older format. */
  async h264() {
    const file = join(pictures, 'camera.h265');
    const { peer } = answer(await begin('--ez h264 true'), ['--echo', '--seconds', '12', '--record', file]);
    await stage('Active');
    await sleep(9000);
    console.log(JSON.stringify(report().timings));
    await exited(peer);
    await over();
    console.log(JSON.stringify(look(file)));
    rmSync(file);
  },

  /** The link becomes narrow and wide again. */
  async narrow() {
    const file = join(pictures, 'camera.h265');
    const rates = ['--rates', '0:20,15:1.5,30:0.4,45:20', '--round-trip', '40'];
    const { peer, lines } = answer(await begin(), ['--seconds', '70', '--record', file, ...rates]);
    await stage('Active');
    await exited(peer);
    await over();
    for (const line of lines) console.log(JSON.stringify(line));
    console.log(JSON.stringify(look(file)));
    rmSync(file);
    if (!lines.slice(-10).some((line) => line.pictures >= 10)) fail('the video did not come back on the wide link');
  },

  /** Losses on the way. */
  async loss() {
    const bad = ['--rates', '0:20', '--round-trip', '60', '--loss', '5'];
    const { peer, lines } = answer(await begin(), ['--echo', '--seconds', '30', ...bad]);
    await stage('Active');
    await sleep(24_000);
    const { stats } = report();
    console.log(JSON.stringify(stats));
    await exited(peer);
    await over();
    for (const line of lines) console.log(JSON.stringify(line));
    const good = lines.filter((line) => line.pictures >= 10).length;
    console.log(`${good} of ${lines.length} seconds with video`);
    if (good < lines.length / 2) fail('the losses stopped the video');
  },

  /** How long sound takes, through the network and back. */
  async sound() {
    const { peer } = answer(await begin('--ez video false'), ['--echo', '--seconds', '28']);
    await stage('Active');
    await sleep(4000);
    tell('click', '--ei way 2');
    await sleep(20_000);
    const { clicks, timings, stats } = report();
    console.log('there and back, middle:', middle(clicks.delays_ms), JSON.stringify({ clicks, timings, stats }));
    if (clicks.delays_ms.length < 5) fail('the clicks did not come back');
    await exited(peer);
    await over();
  },

  /**
   * From the loudspeaker into the microphone. Without the filters of Android this
   * is the delay of the devices, with them it shows what is left of the echo.
   */
  async air() {
    for (const raw of [true, false]) {
      const { peer } = answer(await begin(`--ez video false --ez raw ${raw}`), ['--seconds', '24']);
      await stage('Active');
      press('speaker');
      await sleep(3000);
      tell('click', '--ei way 1');
      await sleep(17_000);
      const { clicks, timings } = report();
      console.log(raw ? 'raw:' : 'filtered:', middle(clicks.delays_ms), JSON.stringify({ clicks, timings }));
      await exited(peer);
      await over();
    }
  },

  /** The call goes on behind the home screen, and nobody is filmed. */
  async background() {
    const { peer, lines } = answer(await begin(), ['--seconds', '30']);
    await stage('Active');
    await sleep(6000);
    shell('input keyevent KEYCODE_HOME');
    await sleep(12_000);
    const hidden = lines.at(-1);
    const services = shell(`dumpsys activity services ${app} | grep -E 'isForeground|foregroundServiceType' || true`);
    console.log('hidden:', JSON.stringify(hidden), services.trim());
    // What keeps the processor and the radio awake now.
    console.log(shell(`dumpsys power | grep -E '(PARTIAL|PROXIMITY)[A-Z_]*WAKE_LOCK' || true`).trim());
    console.log(shell(`dumpsys wifi | grep -iE 'connect:call|Current operation mode|UidRec' | head || true`).trim());
    if (hidden.sounds < 40) {
      for (const line of lines) console.log(JSON.stringify(line));
      fail('the sound stopped in the background');
    }
    if (hidden.pictures > 0) fail('the camera goes on in the background');
    if (!isFree()) fail('the phone is in use');
    // The way the icon opens it.
    shell(`am start -a android.intent.action.MAIN -c android.intent.category.LAUNCHER -n ${app}/.MainActivity`);
    await until('the call screen', () => front().includes('CallActivity'), 10_000);
    await sleep(5000);
    console.log('back:', JSON.stringify(lines.at(-1)));
    for (const line of lines) console.log(JSON.stringify(line));
    if (lines.at(-1).pictures < 10) fail('the camera did not come back');
    await exited(peer);
    await over();
  },

  /** An incoming call is answered, then one is declined. */
  async incoming() {
    const ticket = await begin('--ez incoming true');
    await sleep(1500);
    shoot('incoming');
    press('answer');
    const { peer } = answer(ticket, ['--echo', '--seconds', '8']);
    await stage('Active');
    // The peer goes without a word: that is a lost connection.
    await exited(peer);
    await over();
    await begin('--ez incoming true');
    await sleep(1000);
    press('decline');
    await over();
  },

  /** Through a server, which the screen says without its technical name. */
  async server() {
    const { peer } = answer(await begin(), ['--echo', '--seconds', '14', '--relay']);
    await stage('Active');
    await sleep(9000);
    const { texts, stats } = report();
    console.log(texts, stats.path);
    shoot('server');
    if (!texts.includes('Через сервер, зашифровано')) fail('the screen does not name the server');
    await exited(peer);
    await over();
  },
};

const relay = await startRelay();
const { port } = new URL(relay);
const isInstalled = shell(`pm list packages --user 0 ${app}`).includes(app);
if (!isInstalled) fail('the app is not installed');
const names = options.only ? options.only.split(',') : Object.keys(steps);
let isSetUp = false;
try {
  if (!isFree()) fail('the phone is locked or in use');
  isSetUp = true;
  shell(`am force-stop ${app}`);
  adb(['reverse', `tcp:${port}`, `tcp:${port}`]);
  adb(['shell', `run-as ${app} sh -c 'cat > test-settings'`], { input: `CONNECT_RELAYS=${relay}\nKEEP_SCREEN_ON=1\n` });
  allow();
  await openApp();
  for (const name of names) {
    console.log(`\n== ${name}`);
    await steps[name]();
  }
  console.log(`\nall ${names.length} steps passed`);
} finally {
  await stopAll();
  rmSync(join(pictures, 'camera.h265'), { force: true });
  // Wireless debugging breaks off at times, and the camera must not stay allowed.
  if (isSetUp) spawnSync(process.env.ADB ?? 'adb', ['-s', options.serial, 'wait-for-device'], { timeout: 300_000 });
  const last = isSetUp && !options.keep ? [
    () => shell(`am force-stop ${app}`),
    () => shell(`run-as ${app} rm -f test-settings`),
    forbid,
    () => adb(['reverse', '--remove', `tcp:${port}`]),
  ] : [];
  for (const clean of last) {
    try {
      clean();
    } catch (error) {
      console.error(`not cleaned up: ${error.message}`);
    }
  }
}
process.exit(0);
