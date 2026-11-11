# Omarchy Mail for macOS

A native SwiftUI app (macOS 15+) built on the same Rust core as the Linux
app (`core/`), reached through the C bridge in `ffi/`. Mail, sync, calendars,
todos, settings and backups behave the same on both platforms, and a backup
made on one restores on the other.

Data lives in `~/Library/Application Support/Omarchy Mail` (settings in its
`Settings` folder), the attachment cache in `~/Library/Caches/Omarchy Mail`,
and passwords and sign-in tokens in the macOS Keychain.

## Build and run

Requires Xcode (Swift 6) and Rust with the `aarch64-apple-darwin` and
`x86_64-apple-darwin` targets.

```sh
cd macos
ONLY_NATIVE=1 scripts/build-core.sh debug   # Rust core for this Mac only
scripts/make-app.sh debug                   # dist/Omarchy Mail.app
open "dist/Omarchy Mail.app"
```

## Checks

```sh
OMARCHY_MAIL_HOME=$(mktemp -d) "dist/Omarchy Mail.app/Contents/MacOS/Omarchy Mail" --self-test
# Screenshots of every main screen with sample data (opens a window briefly):
H=$(mktemp -d); open -n --env OMARCHY_MAIL_HOME=$H "dist/Omarchy Mail.app" --args --shots $H/png
```

`OMARCHY_MAIL_HOME` keeps a run away from your real mail; sample data is
refused without it.

## Release

Run in a Terminal on the Mac (the keychain must be unlocked for signing):

```sh
cd macos
scripts/release-mac.sh --version 0.1.0 --build 1
```

It builds a universal (Apple silicon + Intel) app, signs it with the Developer
ID with the hardened runtime, notarizes and staples the app and the DMG, and
leaves `dist/OmarchyMail-<version>.dmg`. `--unsigned` builds an ad-hoc signed
DMG for testing over SSH.
