# TeleDisk: development notes (v0.10.0 beta)

Overview, download, and build instructions: see [README.md](README.md).

## Important code rules

- Never use `fs.*Sync` on drive letters in the main process: it serves the drive's files itself, and a synchronous
  call freezes everything (deadlock). Use `fs.promises`.
- Public releases carry **no** Telegram API key: each user enters their own on the first start (`Engine.salvarChaveApi`,
  saved in config as `apiId` + encrypted `apiHash`). `src/api-key.dat` (`node build/set-api-key.js <api_id> <api_hash>`) is
  only for private builds, **never goes into the repository** and the release workflow fails if it exists. Never use keys of
  official Telegram apps.
- No personal data in the published app: phone number examples are always `+1 555 000 0000`.
- `vendor/rclone.exe` and `vendor/winfsp.msi` are bundled into the .exe but are not kept in git.
- App data: installed → `%APPDATA%\teledisk\data`; portable → `TeleDisk-data` next to the .exe
  (`app.log` there helps with diagnostics).

## Commands

- `run.bat`: development mode
- `npm test`: tests (sync, folders, login/cache, icons, and the real drive with fake storage; the last one needs WinFsp)
- `build.bat`: builds `dist\TeleDisk-<version>-installer.exe` and `-portable.exe`
- `npm run release` (or `-- minor`, `-- major`, `-- 1.2.3`, `-- current`): bumps the version, commits, tags `vX.Y.Z` and pushes.
  GitHub Actions (`.github/workflows/release.yml`) then downloads rclone/WinFsp (pinned SHA-256), checks that no API key is
  bundled, builds, and creates the Release with the installer, the portable
  .exe, fixed-name copies (`TeleDisk-Installer.exe`, `TeleDisk-Portable.exe`) and `latest.yml` + `.blockmap` for the updater.
- Automatic updates (`src/updater.js`): installed copies use electron-updater (GitHub provider, `latest.yml`); the portable .exe
  only checks the latest release and links to it. Never publish a Release by hand without `latest.yml`.

## History

- **0.11.0 beta**: **automatic updates** from GitHub Releases, built and published by GitHub Actions on every version tag.
  Fixes: move/copy could delete their own source. Speed: background index saves, batched deletes, cached stats, the window is
  closed (not just hidden) in the tray, quicker index checks between computers. UI: connection status, update banner.

- **0.10.0 beta**: **direct upload**. rclone runs with `--vfs-cache-mode=off` (tested with Explorer, copy, robocopy, Copy-Item and CopyFileEx; "minimal" writes everything to disk because Windows opens files for read+write) and the server streams the PUT straight to Telegram (`novoEnvio` in `telegram.js`: SaveFilePart/SaveBigFilePart of 512 KB, 6 in parallel, no temp file; without Content-Length it uses `-1` until the last piece). "With disk cache" option (the old `full` mode) with a selectable size and **cache folder**; loading cache with a selectable size (0 to 10 GB). **Optional encryption** (`src/cifra.js`): AES-256-CTR per file, master key wrapped by the password (scrypt + GCM) in the index's `meta.cifra`, key stored on the PC through DPAPI (`chaveCifra`); random `.tdc` name on Telegram and a `🔒` caption. **Sync schedule**: interval (5 min to 24 h) or a fixed daily time. More robust saved login: a secret that fails to decrypt is preserved in the file, `config.json.bak`, and a local AES-GCM fallback if DPAPI is missing. Beta notice in the app, README and release. New test `test-envio-cifra.js`.
- **0.9.x**: faster icons and thumbnails. Windows reads ~64 KB of each file to draw an icon, but rclone used to request 16 MB ahead (`--buffer-size`) and the server fetched 4 chunks in parallel per file, so a folder of 30 files caused ~120 simultaneous Telegram requests. Now `--buffer-size=1M` and `readRange` starts with 1 chunk, only speeding up to 4 when the read is continuous (copy/video). `.exe`/`.dll`: reads the PE header and also stores the chunk with the icons (resource section, which sits at the end of large exe files); PDF/Office/EPUB/ZIP keep their end. **Preloader** (`src/miniaturas.js`): a separate low-priority PowerShell process asks Windows (IShellItemImageFactory) for the thumbnails/icons of the whole drive, one at a time; they stay in Windows' thumbcache/iconcache. Downloads from the loading cache and the preloader are hidden in the UI (a download only shows above 8 MB). `me()` and `ensureChannel()` have timeouts (30 s / 60 s) on sign-in.
- **0.8.0**: **Saved login that actually works**: the app opens in "reconnecting"; no internet at startup retries by itself (5 s, 10 s... up to 30 s); it only asks for a login if Telegram says the session ended (`sessaoValida`). **Loading cache** (`src/previas.js`): keeps the first 1 MB chunk of each file and the last chunk of videos; listing a folder (PROPFIND) fetches message data in batches and downloads previews in the background.
- **0.7.0**: **Folders = private channels** (`src/pastas.js`, `meta.pastas` in the index): each root folder (except \Telegram) gets a private channel and its files go there; your private channels become folders (including ones created on the phone); renaming a folder renames the channel and vice versa; moving a file into the folder forwards it to the channel without re-uploading; deleting a whole folder only switches it off (the channel stays). Test: `test/test-pastas.js`.
- **0.6.0**: WinFsp 2.2 bundled (`vendor/winfsp.msi`). The installer installs WinFsp if missing (`build/installer.nsh`); the app (including the portable one) installs it on first mount and has an "Install WinFsp" button.
- **0.4.0 – 0.5.0**: **Sync**: brings files from Saved Messages, groups and channels into `\Telegram\<chat>\<Photos|Videos|Music|Documents|Programs|Archives|Other>` without re-uploading anything (a part stores `chat` + `msgId`; deleting in the drive never deletes the original message). Incremental per chat (`lastId`). **Multiple computers**: the channel index is merged three ways (base in `data\index-base.json`) every minute and before every backup. Sign-in only by QR code or phone.
- **0.1.0 – 0.3.0**: first version: login, private channel, mounted drive, parts above 2 GB, index backup in the channel, tray, installer + portable.
