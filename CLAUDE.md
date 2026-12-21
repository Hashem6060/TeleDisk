# TeleDisk — notes for Claude

Rust + Tauri app (Windows, Linux, macOS) that mounts a Telegram private channel as a drive (Windows) or folder (Linux/macOS).
Read [NOTES.md](NOTES.md) for the code rules and version history, [README.md](README.md) for the overview.
The old Electron version (0.11.x) is retired; its branch and releases were removed. Data it wrote must still be read.

## Map
- `core/src/engine.rs` — wires everything: config (camelCase JSON, secrets sealed), login flow, index load/merge/backup, timers, mount; `state()` is what the UI shows.
- `core/src/tg.rs` — grammers: login (QR, code, 2FA), channel find/create, streaming upload (`Envio`), ranged download, index backup (gzip, pinned).
- `core/src/sessao.rs` — grammers `Session` persisted to `session.dat` (sealed). `core/src/cofre_local.rs` — AES-GCM sealing with a key from the OS keychain (fallback: `local.key`).
- `core/src/webdav.rs` — local WebDAV server on 127.0.0.1 (Bearer token, constant-time check), streams PUT straight to Telegram.
- `core/src/index.rs` — the virtual tree (paths → message parts), same JSON as the JS `index-store.js`. `move_`/`copy` must never touch their own source.
- `core/src/merge.rs` — 3-way index merge (same result as the JS `mesclarIndices`).
- `core/src/mount.rs` — rclone: WinFsp drive letter (fallback `net use`), FUSE folder on Linux, `nfsmount` on macOS.
- `core/src/cifra.rs` — optional AES-256-CTR file encryption; key wrapped with scrypt + GCM in the index.
- `core/src/contas.rs` — several Telegram accounts: the main one in the data folder, the others in `<data>/accounts/<id>/`, each its own `Engine` (own drive letter / folder, volume name, log). The app keeps a list and an active one; `teledisk-server` takes `--account` and `run` starts them all.
- `core/src/pastas.rs` — folders = private channels (`meta.pastas`); moving files between folders forwards the messages. `core/src/sync.rs` — chat import into `\Telegram` (`meta.sync.chats`).
- Never hold the index lock while calling `log`/`emit` (they read the index for the state → deadlock).
- `app/src/main.rs` — Tauri shell: tray, window, `chamar(nome, args)` dispatches every `window.api` call (`app/ui/api.js`).
- `android/` — the Android app: `native/` (Rust JNI crate `teledisk-android`: one `Engine` per process, JSON in/out), Kotlin in `app/src/main/java/app/teledisk/android/`: `TeleDiskProvider` (DocumentsProvider: TeleDisk in the Files app like Google Drive; ids are drive paths, it talks to the engine's local WebDAV server through `Dav`), `MotorService` (foreground service), `Atualizador` (self-update from GitHub Releases through PackageInstaller, merged into `state.atualizacao` by MainActivity), `MainActivity` (a web view with the desktop UI: `app/ui` copied into the APK by Gradle, with `app/src/main/web/api.js` replacing the desktop bridge and `android.css` for the phone layout; elements only the phone shows carry `so-android`). `native/src/ftp.rs`: FTP server on 127.0.0.1:2121 (password in `ftp-password.txt`) for Samsung My Files' Network storage, which does not list document providers; it lists from the index and proxies everything else to the local WebDAV server. Build: `android/build-native.sh` (cargo-ndk) then `./gradlew assembleRelease`; release signing from `android/keystore.properties` or `TELEDISK_*` env (never in the repo).
- `app/ui/` — the UI (HTML/CSS/JS from the JS edition's `renderer/`; strict CSP: no inline scripts or style attributes).

## Rules
- Never do blocking file I/O on the mounted drive/folder from this process (it serves the drive itself → deadlock). Use the timeouts in `mount.rs` (e.g. `existe`).
- Never publish a Telegram api_id/api_hash: public builds carry no key; each user enters their own.
- Identifiers and comments are partly Portuguese (`pastas` = folders, `cifra` = encryption, `envio` = upload, `cofre` = vault); keep names, write new comments in English.
- `state()` runs several times a second: keep it cheap.
- Formats written by the old JS edition (index, backup caption `#teledisk-v1`, encryption, merge) must keep being read; `core/tests/js_compat.rs` checks them against frozen fixtures.
- Orphan message deletes are batched (~300 ms); wait with `aguardar_orfas()`.
- Closing the window destroys it (the app lives in the tray); code that uses the window must handle it missing.
- `cargo test -p teledisk-core` and `cargo clippy --workspace -- -D warnings` must pass.

## Codebase memory
This repo is indexed in the codebase-memory MCP graph (project `C-Users-Hashem-Desktop-my-project-TeleDisk`).
Prefer `search_graph` / `trace_path` / `get_code_snippet` for structural questions (who calls X, impact of a change) before grepping.
