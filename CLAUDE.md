# TeleDisk — notes for Claude

Electron app (Windows) that mounts a Telegram private channel as a drive letter.
Read [NOTES.md](NOTES.md) for the code rules and version history, [README.md](README.md) for the overview.

## Map
- `main.js` — Electron main: window, tray, IPC handlers, config with DPAPI-encrypted secrets.
- `preload.js` — the only bridge to the renderer (`window.api`, `ipcRenderer.invoke` only).
- `renderer/` — UI (no Node; strict CSP: no inline scripts or style attributes).
- `src/engine.js` — wires everything: login, index load/merge/backup, timers, mount.
- `src/webdav.js` — local WebDAV server on 127.0.0.1 (Bearer token), streams PUT straight to Telegram.
- `src/telegram.js` — GramJS: upload/download in chunks, channel, index backup (gzip, pinned).
- `src/index-store.js` — the virtual tree (paths → message parts). `move`/`copy` must never touch their own source.
- `src/mount.js` — rclone + WinFsp mount (fallback: `net use`).
- `src/pastas.js` — folders = private channels. `src/sync.js` — chat import + 3-way index merge.
- `src/cifra.js` — optional AES-256-CTR file encryption; key wrapped with scrypt + GCM in the index.

## Rules
- Never `fs.*Sync` on drive letters in the main process (it serves the drive itself → deadlock). Avoid sync CPU work on big data in main too (e.g. use async gunzip).
- Identifiers and comments are partly Portuguese (`pastas` = folders, `cifra` = encryption, `envio` = upload); keep names, write new comments in English.
- `state()` runs several times a second: keep it cheap (stats and per-folder counts are memoized on `IndexStore.versao`).
- Index writes: `changed()` saves in the background (`_gravarDepois`); `saveNow()` is the synchronous path for startup, merges and shutdown. Code that edits `node.parts` in place must call `index.changed()` (it invalidates the `usedTags` / stats memos).
- Orphan message deletes are batched (`DriveServer._deleteOrphans`, ~300 ms); wait with `aguardarOrfas()`.
- Closing the window destroys it (the app lives in the tray); anything in main that uses `win` must handle `win === null`.
- `npm run lint` and `npm run test:unit` must pass. `npm test` also needs WinFsp.

## Codebase memory
This repo is indexed in the codebase-memory MCP graph (project `C-Users-Hashem-Desktop-my-project-TeleDisk`).
Prefer `search_graph` / `trace_path` / `get_code_snippet` for structural questions (who calls X, impact of a change) before grepping.
