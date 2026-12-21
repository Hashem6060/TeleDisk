# TeleDisk: development notes (v0.12.0 beta, Rust)

Overview, download, and build instructions: see [README.md](README.md). Code map and rules for contributors: [CLAUDE.md](CLAUDE.md).
The Electron version (0.11.x and older) is retired: its branch and the releases before 0.14.0 were removed.

## Important code rules

- Never do blocking file I/O on the mounted drive or folder from the app process: it serves the drive itself, and a
  blocking call can freeze everything (deadlock). Checks on the mount point go through `mount.rs` with a timeout.
- Public releases carry **no** Telegram API key: each user enters their own on the first start (`Engine::salvar_chave_api`,
  saved in config as `apiId` + sealed `apiHash`). Never use keys of official Telegram apps.
- No personal data in the published app: phone number examples are always `+1 555 000 0000`.
- `app/vendor/rclone.exe` and `app/vendor/winfsp.msi` are bundled into the Windows installer but are not kept in git.
- App data: installed → the system's app data folder for `app.teledisk.desktop`
  (`%APPDATA%\app.teledisk.desktop`, `~/.local/share/app.teledisk.desktop`, `~/Library/Application Support/app.teledisk.desktop`);
  portable (a `portable` file next to the program) → `TeleDisk-data` beside it. `app.log` there helps with diagnostics.
- Data written by the old JavaScript edition must still be read (`core/tests/js_compat.rs`, frozen fixtures in `core/tests/fixtures`).

## Commands

- `cargo run -p teledisk`: run the app
- `cargo test -p teledisk-core` (add `-- --ignored` for the live Telegram and real-mount tests)
- `cargo clippy --workspace -- -D warnings`
- `cd app && npx @tauri-apps/cli@2 build`: installers
- Release: bump `version` in `Cargo.toml`, commit, push tag `vX.Y.Z`. `.github/workflows/release.yml` downloads rclone/WinFsp
  (pinned SHA-256), builds Windows/Linux/macOS and publishes the Release with fixed-name copies
  (`TeleDisk-Installer.exe`, `TeleDisk-Windows-Portable.zip`, `TeleDisk-Linux.deb`, `TeleDisk-Linux.AppImage`, `TeleDisk-macOS.dmg`).

## History

- **0.14.0 beta**: the drive letter can be changed any time (a mounted drive moves to it) and is remembered; the drive can be renamed (Name next to Letter). **Several Telegram accounts** at once (`core/src/contas.rs`): + Add account / Remove in the sidebar, each with its own drive; `teledisk-server --account <name>`, and `run` starts every signed-in account.
- **0.14.1 beta**: videos posted without sound (Telegram marks them "animated", like GIFs) are files again in folders and Sync; only nameless GIFs are skipped. Every folder channel is read again once (`meta.pastasRelidas`) so such videos already in a channel appear.
- **0.14.2 beta**: a computer never merges an index backup older than the one it already merged or saved (Telegram's search or the pin can lag behind): merging the older copy made its missing files look deleted, and they disappeared from the drive on every computer. If files went missing that way, they are still in their folder channel.
- **0.14.3 beta**: the TeleDisk channel keeps one index backup: saving deletes the "pinned a message" notice right away and any older backups left when two computers saved at once (`lixo_do_canal`; never newer ones, which may be another computer's latest). The first save after updating also clears the old notices from the whole channel once (`canalLimpo` in config.json).
- **0.15.0 beta**: **Android app** (`android/`): the engine in a JNI library, TeleDisk in the Files app through a `DocumentsProvider` (reads stream through ranged GETs to the local WebDAV server, writes upload on close), the desktop UI in a web view (`app/ui` + `android/app/src/main/web`), and an FTP server on 127.0.0.1:2121 for Samsung My Files (`android/native/src/ftp.rs`). Release APK signed with the owner's key from repository secrets.
- **0.15.1 beta**: the Android app updates itself (`Atualizador.kt`): checks GitHub Releases 30 s after start and every 6 hours, downloads `TeleDisk-Android.apk` on unmetered networks (on mobile data when the user taps Download), checks size and SHA-256, and installs with `PackageInstaller` (Android only accepts it if signed with the same key). Repo: `SECURITY.md` with private vulnerability reporting, Dependabot, issue/PR templates, an Android job in CI. The release publishes without the macOS build when GitHub has no Mac free; re-running that job adds it.
- **0.13.2 beta**: the index lookup also reads the pinned backup (Telegram's search can lag minutes behind; a new computer that missed the latest backup merged an incomplete index). New `teledisk-server` (headless, `server/`) with `set tg-port 80` for networks that block MTProto on 443.
- **0.13.1 beta**: Settings › Updates has a **Restart and update** button (before, it was only in the banner on the Drive screen).

- **0.13.0 beta**: **Sync** and **folders = private channels** ported from the JavaScript edition (`core/src/sync.rs`,
  `core/src/pastas.rs`; same `meta.sync` / `meta.pastas` format). Moving or copying files into another folder forwards their
  messages to that folder's channel (`messages.forwardMessages` with `drop_author`, ids matched by `random_id`), then the
  old messages are deleted only if they were TeleDisk's own and no file uses them. The WebDAV server reports new/moved/copied
  folders through `Ganchos::pasta_pendente` (8 s debounce); the full cycle (new channels, posts made in the channels, deletions)
  runs every 2 minutes and on "Sync now". Live test: `TELEDISK_DADOS=<data folder with a login> cargo test -p teledisk-core --lib vivo -- --ignored`
  (uses two temporary channels and deletes them).

- **0.12.0 beta**: **rewritten in Rust with Tauri**; runs on Windows, Linux and macOS. ~8 MB program, ~30 MB of memory in the
  tray. Same channel, index, backup and encryption formats as 0.11. New: Linux (FUSE folder) and macOS (NFS folder) mounts,
  secrets sealed with a key in the OS keychain, a clear message when the TeleDisk channel was deleted or left. Not ported yet:
  chat sync, folders = private channels (bookkeeping kept), thumbnail preloading, the loading cache.
  **Self-update** (`app/src/atualizador.rs`): reads the latest GitHub release; on Windows downloads `TeleDisk-Installer.exe`
  (installed) or `TeleDisk-Windows-Portable.zip` (portable), checks the SHA-256 GitHub lists for it, and when TeleDisk quits a
  hidden PowerShell script waits for the process to exit, then runs the installer with `/S` or swaps `TeleDisk.exe`
  (the old one is kept as `TeleDisk.exe.old` and removed on the next start). Never rename the release files: the updater looks
  for those names. The installer installs WinFsp if missing (`app/windows/hooks.nsh`).
  The Electron version moved to branch `javascript-edition` (removed later, with the releases before 0.14.0).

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
