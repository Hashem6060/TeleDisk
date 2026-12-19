# TeleDisk in Rust (Windows, Linux, macOS)

A rewrite of TeleDisk's engine in Rust, with a [Tauri](https://tauri.app) window instead of Electron.
The window is the same HTML/CSS/JS as the Electron version (`app/ui`, copied from `renderer/`).

**Status: work in progress.** Built and tested on Windows (including a real rclone + WinFsp mount and a live
connection to Telegram). The core also compiles for Linux; full Linux and macOS builds run in CI
(`.github/workflows/rust.yml`) and have not been tried on a real machine yet.

## Why

| | Electron version | Rust version |
|---|---|---|
| Program | ~250 MB (`TeleDisk.exe` + Chromium) | ~8 MB (`teledisk.exe`) |
| Memory | ~450 MB (4 processes, measured once on a running copy) | window open ~340 MB (app 29 MB + the system's WebView2); in the tray **29 MB** |
| Systems | Windows | Windows, Linux, macOS |

## Compatible with the Electron version

Both versions can use the **same Telegram channel**: same index format (`index.json` and the pinned
`teledisk-index.json.gz` backup), same 3-way merge between computers, same encryption (AES-256-CTR
files, scrypt + AES-GCM vault). `core/tests/js_compat.rs` checks this against output of the JS code
(`core/tests/make-js-fixtures.js` regenerates it).

The data folder is separate (`app.teledisk.desktop`), so the two versions can be installed side by side.

## What is ported

- Login: API key screen, QR code, phone + code, two-step password (with hint)
- Private channel (find or create), index load / backup / merge between computers
- Local WebDAV server (streaming upload, parallel ranged download, decryption)
- Mount with rclone: drive letter (WinFsp) on Windows, folder (FUSE) on Linux, folder (`rclone nfsmount`) on macOS
- Optional encryption (turn on, unlock on another PC, change password)
- Tray, close-to-tray, single instance, start at login, settings, log

Not yet: chat import ("Sync"), "folders = private channels" (their files still show and open; the
bookkeeping on delete/rename is kept), Windows thumbnail preloading, the loading cache, self-update.

## Layout

- `core/` (`teledisk-core`): everything except the window
  - `index.rs` tree + JSON format, `merge.rs` 3-way merge, `cifra.rs` encryption
  - `tg.rs` Telegram (grammers), `sessao.rs` login session on disk, `cofre_local.rs` local secrets
  - `webdav.rs` the local server, `mount.rs` rclone, `engine.rs` wires it all (same state shape as `src/engine.js`)
- `app/` (`teledisk`): Tauri shell; `ui/api.js` maps `window.api` to one command, `chamar`

## Secrets on this computer

The login session, the api_hash and the encryption key are sealed (AES-GCM) with a random key kept in
the OS keychain: Windows Credential Manager, macOS Keychain, Linux Secret Service. Without a keychain
(a Linux box with no desktop) the key is a file readable only by the user, and the log says so.

## Build and test

```sh
cd rust
cargo test -p teledisk-core                    # unit, JS-compatibility and WebDAV tests
cargo test -p teledisk-core -- --ignored       # also: live Telegram (fake key) and a real mount
                                               #   (set TELEDISK_RCLONE to an rclone binary)
cargo build --release -p teledisk              # the app
cd app && npx @tauri-apps/cli@2 build          # installers (nsis / deb / AppImage / dmg)
```

- Windows: put `rclone.exe` and `winfsp.msi` in `app/vendor/` before building the installer (CI downloads them with pinned checksums).
- Linux: needs `fuse3` and `rclone` (the .deb depends on both); to build: `libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev`.
- macOS: needs `rclone` (e.g. from rclone.org; `nfsmount` needs no macFUSE).

A file named `portable` next to the program keeps the data beside it (`TeleDisk-data/`).
