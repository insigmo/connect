# The Connect app

One interface (`src`, TypeScript and Preact) for computers and phones, and a thin Rust side (`src-tauri`, Tauri 2) on top
of `crates/messenger`.

The working name and the identifier are in `src-tauri/tauri.conf.json`, all texts in `src/i18n/ru.ts`.

## Start

Needs Node 24, the Rust toolchain of the repository and, on Windows, a C compiler. On Linux see the packages in
`.github/workflows/ci.yml`. Run in `apps/connect`:

```
npm ci
npm run tauri dev
```

`npm run dev:demo` shows the interface in a browser with invented people, without Rust.

With `tauri dev` use the environment for options, for example `CONNECT_PROFILE`; relative folders start at `src-tauri`.

For two profiles side by side, build the program once and start it twice, from the root of the repository:

```
npm --prefix apps/connect run build
cargo build -p connect-app --features tauri/custom-protocol
target/debug/connect-app --profile .profiles/first
target/debug/connect-app --profile .profiles/second
```

Without `--profile` the app uses the usual folder of the user.

Two profiles that find each other without any outside server, on Windows: build the example `local_relay` as well and run
`powershell -ExecutionPolicy Bypass -File apps/connect/try-two-profiles.ps1` from the root.

| Option | Environment | Meaning |
|---|---|---|
| `--profile <folder>` | `CONNECT_PROFILE` | Another profile. Two profiles can run side by side |
| `--relays <list>` | `CONNECT_RELAYS` | Addresses with commas, `none` or `public-for-development` (default) |
| `--loopback` | `CONNECT_LOOPBACK=1` | Direct connections only on this computer |

`CONNECT_DEFAULT_RELAYS` during compilation sets the relays of a release.

The keys of a profile are in the key storage of the system: Credential Manager, Keychain or Secret Service. Deleting the
folder leaves them there, in an entry named after the file `id` of the folder. The secret of the backup has an entry of its own with `.backup` at
the end, and so have the keys of a device that waits for a profile, with `.arriving`. Erasing a profile after a move in the app deletes the
entries too.

`connect://` links open the app only after an installation, because nothing registers the scheme for a development build.

## Checks

```
npm run check
npm test
npm run screens
npm run e2e
```

Calls need a camera, a microphone and codecs, which the app cannot use on any system yet. A program without them says so.
To try everything around a call, build it with imitated devices, which a release refuses:

```
cargo build -p connect-app --features tauri/custom-protocol,imitated-calls
```

`e2e` needs such a program. Real devices are added in `src-tauri/src/calls.rs`.

`screens` takes pictures of all screens with invented people and checks contrast, names and sizes. `e2e` runs two real apps
with new profiles against a relay on this computer, on Windows only; see the top of `e2e/two-profiles.mjs`.

## Android

A development build for phones with a 64-bit ARM processor and Android 8 or later. Needs the SDK with the platform 36 and
the build tools 36.0.0, the NDK 28.2, a JDK from 17 to 27 and `rustup target add aarch64-linux-android`. In `apps/connect`,
with PowerShell:

```
$env:JAVA_HOME = '<folder of the JDK>'
$env:ANDROID_HOME = "$env:LOCALAPPDATA\Android\Sdk"
$env:NDK_HOME = "$env:ANDROID_HOME\ndk\28.2.13676358"
npm run tauri -- android build --debug --target aarch64 --apk
adb install --user 0 -r src-tauri/gen/android/app/build/outputs/apk/universal/debug/app-universal-debug.apk
```

`npm run tauri` warns that Gradle 9.9.2 does not run on Java 27. Gradle itself has supported it since 9.8.

On a phone and this computer at once, without any outside server: build the programs from "Start" and the example
`local_relay`, then run `powershell -ExecutionPolicy Bypass -File apps/connect/try-with-phone.ps1` from the root.

A phone has no command line, so a development build reads the settings of the table above from the file `test-settings` in
its private folder, one `NAME=value` per line. Only `adb shell run-as` can write there, and it refuses release builds,
which do not contain the code for it either.

`npm run e2e:phone -- --serial <serial>` does what two people would do, on a phone and on this computer. It deletes the
profile of the app on the phone; see the top of `e2e/phone.mjs`.

### What is in `src-tauri/gen/android`

`tauri android init` has created this project once, and it is in git because it is no longer what Tauri would create:
the manifest, the rules against backups, the icon and the classes `MainActivity`, `PhonePlugin` and `KeyVault` are written
by hand. Running `init` again would overwrite some of them. Not in git, by the `.gitignore` files in it: what every build
writes again (`generated`, `tauri.settings.gradle`, `tauri.build.gradle.kts`, `tauri.properties`, `assets`, `jniLibs`),
paths of one computer (`local.properties`) and keys for signing.

### Decisions

- **Keys.** The entry with the four keys of a profile is encrypted by a key of the Android Keystore that cannot be read
  out. The encrypted entry is in a folder that Android does not back up, and the whole app is excluded from backups and
  from the transfer to another phone.
- **Files.** Android names a picked file by an address that is valid only for a while. The app copies the file to its cache
  until the message is sent. It needs no permission for storage.
- **Permissions.** Internet, the state of the network, and the camera at the first scan.
- **`targetSdk` is 36.** From 37 on, Android blocks connections in the local network until the user allows them. That
  question needs a text of its own in the interface.
- **Back.** The button or gesture closes a dialog, then the page, then returns to the list of people, then leaves the app
  without ending it.
- **In the background** nothing keeps the app running. Android stops it soon, and messages arrive after the return.

## iPhone

Not built yet. Known to be missing: `SecretStorage` for the Keychain, `staticlib` among the crate types, and the other half
of `src-tauri/src/phone.rs`.
