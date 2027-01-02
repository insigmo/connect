# The Connect app

One interface (`src`, TypeScript and Preact) for computers and phones, and a thin Rust side (`src-tauri`, Tauri 2) on top
of `crates/messenger`.

The working name and the identifier are in `src-tauri/tauri.conf.json`, all texts in `src/i18n/ru.ts`.

## Start

Needs Node 24, CMake, the Rust toolchain of the repository and, on Windows, a C compiler. On Linux see the packages in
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

Calls work on Android and Windows. On other systems the app cannot use camera and sound yet and says so. To try
everything around a call without any device, build it with imitated ones, which a release refuses:

```
cargo build -p connect-app --features tauri/custom-protocol,imitated-calls
```

`e2e` needs such a program. It also has a tone in place of the microphone for voice messages. Real devices are added in `src-tauri/src/calls.rs`.

On Windows `test-devices` in place of `imitated-calls` puts a test picture and a tone in place of camera, microphone and
loudspeaker, with the real codecs, network and video window. `npm run e2e:computer-call` lets two such programs call each
other and compares pictures of their windows. Like the tests of the repository, it never opens a real device. The tests
that do are marked `#[ignore = "opens the real …"]` in `crates/windows`.

`screens` takes pictures of all screens with invented people, as on Android, on an iPhone and on a computer, and checks
contrast, names and sizes. `npm run screens -- <folder> iphone` takes those of one device, and the three can run side by
side. `e2e` runs two real apps
with new profiles against a relay on this computer, on Windows only; see the top of `e2e/two-profiles.mjs`.
`npm run e2e:old-and-new -- <earlier connect-app.exe>` has an earlier version and this one talk, call and update.

## Releases

Every push to `master` builds installers for Windows, macOS, Linux and Android and publishes them as a GitHub release,
see `.github/workflows/release.yml`. The version is the major and minor number of `package.json` and the number of the
run. The iPhone is left out, because installing on one needs an account of Apple.

Set in the settings of the repository:

| Name | Kind | Meaning |
|---|---|---|
| `CONNECT_DEFAULT_RELAYS` | Variable | Relays of a release, the public development relays without it |
| `ANDROID_KEYSTORE_BASE64` | Secret | Keystore that signs the APK, in Base64 |
| `ANDROID_KEYSTORE_PASSWORD` | Secret | Its password, which is that of the key too |
| `ANDROID_KEY_ALIAS` | Secret | Name of the key in it |

Without the three secrets every APK has a key of its own and does not install over another one. The key must never
change once people have the app, so keep a copy of the keystore outside of GitHub.

## Android

A development build for phones with a 64-bit ARM processor and Android 8 or later. Needs the SDK with the platform 36 and
the build tools 36.0.0, the NDK 28.2, a JDK from 17 to 27 and `rustup target add aarch64-linux-android`. The sound codec Opus
is built from its source, which needs CMake and, on Windows, also Ninja. In `apps/connect`, with PowerShell:

```
$env:JAVA_HOME = '<folder of the JDK>'
$env:ANDROID_HOME = "$env:LOCALAPPDATA\Android\Sdk"
$env:NDK_HOME = "$env:ANDROID_HOME\ndk\28.2.13676358"
$env:ANDROID_NDK_HOME = $env:NDK_HOME
npm run tauri -- android build --debug --target aarch64 --apk
adb install --user 0 -r src-tauri/gen/android/app/build/outputs/apk/universal/debug/app-universal-debug.apk
```

`npm run tauri` warns that Gradle 9.9.2 does not run on Java 27. Gradle itself has supported it since 9.8.

On a phone and this computer at once, without any outside server: build the programs from "Start" and the example
`local_relay`, then run `powershell -ExecutionPolicy Bypass -File apps/connect/try-with-phone.ps1` from the root.

A phone has no command line, so a development build reads the settings of the table above from the file `test-settings` in
its private folder, one `NAME=value` per line. Only `adb shell run-as` can write there, and it refuses release builds,
which do not contain the code for it either.

`npm run e2e:phone -- --serial <serial>` does what two people would do, on a phone and on this computer, calls included. It
deletes the profile of the app on the phone; see the top of `e2e/phone.mjs`. `--notices` only looks at notifications. The program for the computer needs the feature
`imitated-calls`, as for `e2e`.

### Calls

For measurements, a development build can be told by `adb` to begin a call without profiles and contacts, with the example
program `phone_peer` of `crates/call`, which sends back what it gets. From the root and then in `apps/connect`, with
`ffprobe` in the path and the phone on its home screen in the same network:

```
cargo build -p connect-call --example phone_peer
cargo build -p connect-app --example local_relay
npm run e2e:phone-call -- --serial <serial>
```

It presses the buttons of the call screen, takes pictures of it and prints times, bitrates and formats. `--only mirror` runs
one of the steps; their names are in `e2e/phone-call.mjs`.

| Part | Where |
|---|---|
| Joins the messenger and the call screen | `src-tauri/src/calls/on_screen.rs` |
| A call as the screen sees it | `src-tauri/src/calls/screen.rs` |
| Opus, and which format a picture has | `sound.rs` and `picture.rs` in `src-tauri/src/calls` |
| Camera, sound and video on Windows | `src-tauri/src/calls/computer`, on top of `crates/windows` |
| Functions that the Kotlin side calls | `src-tauri/src/calls/screen/bridge.rs`, `CallCore.kt` |
| State of a call, its threads | `CallEngine.kt`, `CallService.kt` |
| Camera, drawing, video encoder | `CameraFeed.kt`, `Painter.kt`, `VideoEncoder.kt` |
| Video decoder | `PeerPicture.kt` |
| Microphone, loudspeaker, headsets | `CallSound.kt`, `SoundRoutes.kt` |
| The screen | `CallActivity.kt`, `res/layout/activity_call.xml` |

Voice messages are in `src-tauri/src/voice.rs` and the folder beside it, `src/voice.ts` and `src/screens/voice.tsx`. The
microphone of Android is in `VoiceSound.kt`, that of Windows is the one of calls.

The unit tests of the Kotlin side run in `src-tauri/gen/android` with `gradlew :app:testDebugUnitTest`, after a build.

### What is in `src-tauri/gen/android`

`tauri android init` has created this project once, and it is in git because it is no longer what Tauri would create:
the manifest, the rules against backups, the icon, the call screen and all classes in `dev/connect/messenger` are written by
hand. Running `init` again would overwrite some of them. Not in git, by the `.gitignore` files in it: what every build
writes again (`generated`, `tauri.settings.gradle`, `tauri.build.gradle.kts`, `tauri.properties`, `assets`, `jniLibs`),
paths of one computer (`local.properties`) and keys for signing.

### Decisions

- **Keys.** The entry with the four keys of a profile is encrypted by a key of the Android Keystore that cannot be read
  out. The encrypted entry is in a folder that Android does not back up, and the whole app is excluded from backups and
  from the transfer to another phone.
- **Files.** Android names a picked file by an address that is valid only for a while. The app copies the file to its cache
  until the message is sent. It needs no permission for storage.
- **Permissions.** Internet, the state of the network, the camera at the first scan or video call, and the microphone at the
  first call or voice message. Without the microphone a call goes on, and the user only listens.
- **`targetSdk` is 36.** From 37 on, Android blocks connections in the local network until the user allows them. That
  question needs a text of its own in the interface.
- **Back.** The button or gesture closes a dialog, then the page, then returns to the list of people, then leaves the app
  without ending it.
- **In the background** `ConnectionService` keeps the app running unless the user has switched off notices. The Rust side
  starts with the first activity of a process, so after the end of the process the app can only ask to be opened. An
  activity that comes later gets a new page, see `errands.rs`. During a call the sound goes on, but the camera rests until the call screen is back.
- **Video codecs** are those of the phone, reached through `MediaCodec`: H.265 only if a chip does it, otherwise H.264.
- **Opus** comes with the app. Android has an encoder for it only since version 10, cannot change its bitrate during a call
  and has no way to conceal a lost frame.
- **The picture is turned before it is encoded**, so the other side always gets it upright and needs no angle.
- **The call screen is an activity of its own** above the web page, and the call lives in a service. The back button returns
  to the page, where a bar leads back to the call. The permission for notifications is asked for once the profile is open.
- **An incoming call** opens its screen at once while the app is in front, still without any sound. In the background a
  notification rings, and Android opens the call screen by itself if the phone is locked.

## iPhone

A development build for iOS 16.4 or later. Needs a Mac with Xcode and its component "iOS", Node 24, CMake and Rust. A Mac with an
Intel processor takes Xcode 26.6 in the variant "Universal", because Xcode 27 is only made for Apple silicon. The Command Line
Tools alone are not enough: they have neither the SDK of iOS nor the simulator. Xcode does not even build for a phone before
its component is there, which needs no account:

```
xcodebuild -downloadPlatform iOS -architectureVariant universal
```

In `apps/connect`, on the Mac:

```
rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios
npm ci
npm run build
```

For the simulator of the Mac's own processor, with the name of one that `xcrun simctl list devices` shows:

```
xcodebuild -project src-tauri/gen/apple/connect-app.xcodeproj -scheme connect-app_iOS -configuration debug \
  -sdk iphonesimulator -destination 'platform=iOS Simulator,name=<name>' -derivedDataPath src-tauri/gen/apple/build build
xcrun simctl boot '<name>'; open -a Simulator
xcrun simctl install booted src-tauri/gen/apple/build/Build/Products/debug-iphonesimulator/Connect.app
xcrun simctl launch booted dev.connect.messenger
```

What the app prints is lost: Tauri passes it on to the system log only if its own Swift part was built for debugging, and the
profile in `Cargo.toml` at the root builds dependencies without that.

`SIMCTL_CHILD_CONNECT_RELAYS=http://127.0.0.1:<port>` before the last command sets an option of the table above, because the
simulator shares the network of the Mac. A release ignores such settings. `xcrun simctl openurl booted '<invite>'` opens an
invite.

To see whether it builds for a real phone, without any account:

```
xcodebuild -project src-tauri/gen/apple/connect-app.xcodeproj -scheme connect-app_iOS -configuration debug \
  -sdk iphoneos -derivedDataPath src-tauri/gen/apple/build CODE_SIGNING_ALLOWED=NO build
```

To run it on a phone, open the project in Xcode, choose a team under "Signing & Capabilities" and press "Run". The free team
of any Apple account is enough for that; such an app works for seven days. Leave the team out of a commit. Do not switch
signing off for the simulator: without a signature there is no Keychain.

`npm run tauri ios` is not used, see `src-tauri/gen/apple/build-rust.sh`.

### What is in `src-tauri/gen/apple`

`project.yml` describes the project, and [XcodeGen](https://github.com/yonaskolb/XcodeGen) 2.49.1 makes
`connect-app.xcodeproj` and `Info.plist` of it. Change `project.yml` and run `xcodegen` there, not the results. Not in git:
`Externals`, where the script puts the Rust library, and `build`.

### Decisions

- **Keys.** An entry of the Keychain that can be read after the phone was unlocked once since it was switched on, that never
  leaves this phone and is not in iCloud. The reasons are in `docs/design.md`. iOS keeps the entry when the app is deleted.
- **Backups.** The folder of the profile is marked as excluded at every start.
- **Files.** The dialog of iOS copies a picked file for the app, which deletes the copy after the message is sent. A received
  file is offered in the system's sheet, from which the user saves it to Files or Photos or passes it on.
  **To be looked at on a real iPhone:** in the simulator of iOS 26.5 on a slow Mac this sheet appears as a narrow column in a
  corner, whatever way it is asked to be shown. It works there, and in the Photos app of Apple it looks right.
- **Upright only.** On its side a phone has too little height for the list of people next to a conversation.
- **Permissions.** The camera at the first scan, the microphone at the first voice message, the local network at the first connection to someone in it, and adding to
  Photos when a picture is saved there.
- **Keyboard.** iOS lays it over the page. `src/keyboard.ts` makes the page smaller by as much.
- **In the background** iOS stops the app after a few seconds and may close its connections. It connects again when it is
  back on the screen.
- **Calls** are not possible yet, and the app says so. Voice messages are, but nobody has tried the microphone yet.

### Rust tests in the simulator

With a simulator running, on a Mac with an Intel processor:

```
export CARGO_TARGET_X86_64_APPLE_IOS_RUNNER='xcrun simctl spawn booted' IPHONEOS_DEPLOYMENT_TARGET=16.4
cargo test --locked -p connect-core -p connect-store --target x86_64-apple-ios
```

On Apple silicon the target is `aarch64-apple-ios-sim`, and the variable has its name.
