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
folder leaves them there, in an entry named after the file `id` of the folder.

`connect://` links open the app only after an installation, because nothing registers the scheme for a development build.

## Checks

```
npm run check
npm test
npm run screens
npm run e2e
```

`screens` takes pictures of all screens with invented people and checks contrast, names and sizes. `e2e` runs two real apps
with new profiles against a relay on this computer, on Windows only; see the top of `e2e/two-profiles.mjs`.

## Phones

Not built yet. What is known to be missing:

- `SecretStorage` for the Android Keystore and the Keychain of the iPhone in `src-tauri/src/secrets.rs`. Until then the
  app says that it cannot keep the keys and stops.
- Reading files that Android names by a `content://` address instead of a path, in `src-tauri/src/commands.rs`.
- `tauri-plugin-deep-link`, whose build script adds the scheme to the Android manifest.
- `staticlib` among the crate types for the iPhone, and the camera permission of Android.
