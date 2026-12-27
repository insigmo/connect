#!/bin/bash
# Builds the Rust side as a static library for the program in `Sources`. Xcode runs
# this before it links and gives the settings of the build in the environment.
#
# The usual `tauri ios xcode-script` is not used: it wants `staticlib` in
# `Cargo.toml`, which costs the builds for all other systems, and it works only
# while `tauri ios build` is running.
set -euo pipefail

app=$(cd "$SRCROOT/../../.." && pwd)
if [ ! -f "$app/dist/index.html" ]; then
  echo "error: the interface is missing. Run 'npm ci' and 'npm run build' in $app"
  exit 1
fi

# Xcode does not read the profile of the shell.
PATH="$HOME/.cargo/bin:$PATH"
if ! command -v cargo > /dev/null; then
  echo "error: Cargo is missing, see https://rustup.rs"
  exit 1
fi

release=()
profile=debug
if [ "$CONFIGURATION" = release ]; then
  release=(--release)
  profile=release
fi

cd "$app/src-tauri"
for arch in $ARCHS; do
  case "$PLATFORM_NAME-$arch" in
    iphoneos-arm64) target=aarch64-apple-ios ;;
    iphonesimulator-arm64) target=aarch64-apple-ios-sim ;;
    iphonesimulator-x86_64) target=x86_64-apple-ios ;;
    *) echo "error: no Rust target for $PLATFORM_NAME on $arch"; exit 1 ;;
  esac
  # A clean environment: with the SDK of the phone in `SDKROOT` the build scripts,
  # which run on the Mac, would be linked for the phone.
  clean=(HOME="$HOME" PATH="$PATH" TMPDIR="${TMPDIR:-/tmp}" LANG=en_US.UTF-8
    IPHONEOS_DEPLOYMENT_TARGET="$IPHONEOS_DEPLOYMENT_TARGET")
  for name in DEVELOPER_DIR CARGO_HOME RUSTUP_HOME CARGO_TARGET_DIR CARGO_BUILD_JOBS CARGO_INCREMENTAL \
    CARGO_PROFILE_DEV_DEBUG CONNECT_DEFAULT_RELAYS; do
    if [ -n "${!name:-}" ]; then clean+=("$name=${!name}"); fi
  done
  env -i "${clean[@]}" cargo rustc --locked --lib --crate-type staticlib --target "$target" \
    --features tauri/custom-protocol ${release[@]+"${release[@]}"}

  built="${CARGO_TARGET_DIR:-$app/../../target}/$target"
  built="$built/$profile/libconnect_app_lib.a"
  mkdir -p "$SRCROOT/Externals/$arch/$CONFIGURATION"
  cp -f "$built" "$SRCROOT/Externals/$arch/$CONFIGURATION/libapp.a"
done
