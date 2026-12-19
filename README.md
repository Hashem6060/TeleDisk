<p align="center">
  <img src="assets/icon.png" width="128" alt="TeleDisk logo">
</p>

<h1 align="center">TeleDisk</h1>

<p align="center">
  <b>Use Telegram as an unlimited disk, on Windows, Linux and macOS.</b><br>
  A drive in your file manager (e.g. <code>T:</code> on Windows, <code>~/TeleDisk</code> on Linux), with everything stored in a private channel of your own Telegram account.
</p>

<p align="center">
  <a href="https://github.com/Hashem6060/TeleDisk/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/Hashem6060/TeleDisk/ci.yml?branch=main&label=CI&logo=github" alt="CI"></a>
  <a href="https://github.com/Hashem6060/TeleDisk/releases/latest"><img src="https://img.shields.io/github/v/release/Hashem6060/TeleDisk?label=release&color=orange" alt="Latest release"></a>
  <a href="https://github.com/Hashem6060/TeleDisk/releases"><img src="https://img.shields.io/github/downloads/Hashem6060/TeleDisk/total?label=downloads&color=orange" alt="Downloads"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/Hashem6060/TeleDisk?label=license&color=orange" alt="License"></a>
  <img src="https://img.shields.io/badge/platform-Windows%20%7C%20Linux%20%7C%20macOS-blue" alt="Windows | Linux | macOS">
  <img src="https://img.shields.io/badge/made%20with-Rust%20%2B%20Tauri-orange" alt="Rust + Tauri">
</p>

<p align="center">
  <a href="https://github.com/Hashem6060/TeleDisk/releases/latest"><b>⬇ Download</b></a> ·
  <a href="https://github.com/Hashem6060/TeleDisk/releases">All releases</a> ·
  <a href="https://github.com/Hashem6060/TeleDisk/tree/javascript-edition">JavaScript edition</a>
</p>

> [!WARNING]
> **Beta: only put files here that you can afford to lose.** TeleDisk is still being tested and may have bugs nobody has found yet. Do not use it as the only copy of anything important. Telegram was not designed as a backup service.

> [!NOTE]
> This is the **Rust version** of TeleDisk. The original Electron (JavaScript) version, Windows only, lives on the
> [`javascript-edition`](https://github.com/Hashem6060/TeleDisk/tree/javascript-edition) branch. Both use the same
> channel format, so you can switch between them with the same account.

---

## Contents
- [Download](#download)
- [What it is](#what-it-is)
- [Features](#features)
- [Rust version vs JavaScript edition](#rust-version-vs-javascript-edition)
- [How it works](#how-it-works)
- [The Telegram API key](#the-telegram-api-key)
- [FAQ](#faq)
- [Building from source](#building-from-source)
- [Project structure](#project-structure)
- [Security and privacy](#security-and-privacy)
- [License](#license)

---

## Download

Get the newest version from the [Releases page](https://github.com/Hashem6060/TeleDisk/releases/latest):

| System | File | Notes |
|---|---|---|
| Windows 10/11 (64-bit) | **TeleDisk-Installer.exe** | Recommended. Installs TeleDisk and WinFsp (needed for the drive letter). |
| | TeleDisk-Windows-Portable.zip | No installation: unzip and run `TeleDisk.exe`; data stays in `TeleDisk-data` next to it. |
| Linux (64-bit) | **TeleDisk-Linux.deb** | Debian / Ubuntu; installs `fuse3` and `rclone` as dependencies. |
| | TeleDisk-Linux.AppImage | Any distribution; install `fuse3` and `rclone` yourself. |
| macOS | TeleDisk-macOS.dmg | Install [rclone](https://rclone.org/downloads/) yourself (no macFUSE needed). |

On the first start TeleDisk asks for your own free Telegram API key: see [The Telegram API key](#the-telegram-api-key).
The programs have no paid code-signing certificate: on Windows click **More info › Run anyway**; on macOS right-click the app › **Open** the first time.

**Updates:** on Windows, both the installed and the portable version **update themselves**: TeleDisk checks GitHub
shortly after it starts and every 6 hours, downloads the new version in the background (checking its SHA-256), and installs it
when you quit TeleDisk, or right away with **Restart and update**. Settings › Updates shows the state and has a **Check for updates**
button. On Linux and macOS it tells you when a new version exists, with a link to download it.

**Coming from the Electron version 0.11.x?** It will not update itself to this one: install this version, sign in again, and it
finds the same TeleDisk channel with your files. Then uninstall the old one (your files stay on Telegram).

---

## What it is

TeleDisk mounts Telegram as a **disk**. After you sign in, a drive such as **TeleDisk (T:)** appears in File Explorer (or a
folder such as `~/TeleDisk` on Linux and macOS) and behaves like a USB stick: you copy, open, rename and delete files normally.
Behind the scenes every file becomes a message in a private channel that TeleDisk creates in your account.

Telegram does not limit the total space you can use, only the size of each file (**2 GB per file**, 4 GB with Telegram
Premium). TeleDisk splits larger files into parts automatically, so for you it is **unlimited space with no file size limit**.

## Features

- **Easy sign-in:** QR code (default) or phone number, with two-step verification (shows your password hint). The login is saved; without internet it keeps retrying.
- **A real drive:** a drive letter you pick on Windows (WinFsp), a folder on Linux (FUSE) and macOS (NFS); it can be mounted automatically on startup.
- **Direct upload, nothing on your disk:** files go straight to Telegram while you copy them, with no temporary copy. Or turn on **With disk cache** for fast copies and in-place editing.
- **Optional encryption:** every file is encrypted on your computer (AES-256) before it goes to Telegram, with your own password. Note: file *contents* are encrypted; file and folder names in the index are not.
- **Files of any size:** split into parts of up to 1.9 GB without you noticing.
- **Move, rename and copy without re-uploading:** only the index changes. Between folders, the file is **forwarded** on Telegram to the other folder's channel: instant, nothing is downloaded or uploaded again.
- **Folders = private channels:** every folder you create in the drive becomes a private channel, and every private channel you create (even from your phone) becomes a folder. It works both ways, including renaming. Deleting a folder only takes it out of the drive; the channel stays.
- **Sync what is already on Telegram:** brings files from Saved Messages, groups and channels into `\Telegram\<chat>\Photos, Videos, Music, Documents, Programs, Archives, Other`, using no extra space (the drive points to the original messages, and deleting in the drive never deletes them). On demand or on a schedule (every 5 minutes up to once a day, or daily at a set time).
- **Multiple computers:** sign in with the same account on another computer and the drive looks the same; changes are merged so one computer never overwrites the other's work.
- **Small and light:** an ~8 MB program that uses about 30 MB of memory while it sits in the tray.
- **System tray:** closing the window keeps the drive mounted. Start with the computer is optional.
- **Log file** (`app.log` in the data folder) for diagnostics.

Not in this version yet (they are in the JavaScript edition): thumbnail preloading and the loading cache.

## Rust version vs JavaScript edition

| | JavaScript edition (Electron) | Rust version (Tauri) |
|---|---|---|
| Systems | Windows | Windows, Linux, macOS |
| Program size | ~250 MB | ~8 MB |
| Memory in the tray | ~450 MB (measured once) | ~30 MB |
| Memory with the window open | (same) | ~340 MB (mostly the system's WebView) |
| Self-update | Windows | Windows (installed and portable); Linux/macOS: notice + link |
| Chat sync, folders = channels | yes | yes |
| Thumbnail preloading, loading cache | yes | not yet |

Both read and write the same formats (index, pinned backup, 3-way merge, encryption), checked by tests in
`core/tests/js_compat.rs` against output of the JavaScript code. Their data folders are separate, so both can be installed side by side
(do not mount both at the same time on the same drive letter).

## How it works

```
File manager ──► T:  or  ~/TeleDisk   (rclone mount: WinFsp / FUSE / NFS)
                          │ WebDAV on 127.0.0.1 (random port + token)
                          ▼
                 local server (core/src/webdav.rs)
                   │ index: folders/files → messages   (core/src/index.rs)
                   ▼
                 Telegram: private channel "TeleDisk"   (core/src/tg.rs, grammers/MTProto)
```

- Every file becomes a message (a document) in the private channel; above 1.9 GB it is split into parts.
- **Streaming upload:** the bytes you copy are sent to Telegram on the fly in 512 KB pieces, several at a time, with no temporary file. The file only enters the index after Telegram confirms it.
- **On-demand reading:** opening a video does not download the whole file; reads start with one piece and speed up to several in parallel when the read is continuous.
- The **index** (names and folders) lives in `index.json` in the data folder and also in the channel (a pinned, compressed message). On a new computer the app finds the channel and restores the index; with two computers the indexes are merged three ways.
- The local server only accepts connections from `127.0.0.1` with a random token generated on every start.

## The Telegram API key

TeleDisk talks to Telegram through the **official Telegram API** (MTProto, via the [grammers](https://github.com/Lonami/grammers) library),
the same one Telegram publishes for developers of third-party clients, bots and backup tools.

Every application that uses it must be **registered** at [my.telegram.org](https://my.telegram.org) (*API development tools*).
Telegram then gives it a key made of two values: `api_id` (a number) and `api_hash` (a secret code).

**The downloads on the Releases page contain no key.** On the first start TeleDisk asks for yours:

1. Open [my.telegram.org](https://my.telegram.org) and sign in with your phone number (the code arrives in the Telegram app).
2. Click **API development tools**, fill in any app name (e.g. *TeleDisk*) and short name, and click **Create application**.
3. Copy **App api_id** and **App api_hash** into TeleDisk.

The key is saved only on your computer (the `api_hash` encrypted) and can be changed on the sign-in screen while signed out.
Do **not** use the keys of Telegram's official apps: it is against the terms and can get accounts blocked.

The key identifies the program, not you: it gives no access to any account. Each person signs in with their own account and
the session stays only on their computer. On your phone, under **Settings › Devices**, the login shows up as a connected device
and can be ended at any time.

> TeleDisk uses the official API but is not made by Telegram and is not affiliated with it.

## FAQ

**Is it free?** Yes. The space comes from your Telegram account, which is also free. Premium is not required.

**Can anyone else see my files?** No. They live in a private channel of your account, with no public link. The program has no server of its own.

**If I uninstall it, do I lose my files?** No. Everything stays on Telegram; install it again, sign in with the same account and the drive comes back.

**What is it not good for?** Files that change all the time (databases, an installed game). Use it to store and look things up: photos, videos, documents, installers, courses and backups.

**Why is copying to the drive slower?** Copies go **straight** to Telegram, so the copy shows the real upload speed. For a fast copy (with a disk cache) choose **Settings › With disk cache**.

**What if I forget the encryption password?** Encrypted files cannot be recovered by anyone. That is why encryption is optional and off by default.

**Windows: do I need WinFsp?** The installer installs it. Without it the app falls back to the built-in Windows WebDAV client, limited to 50 MB per file.

**Linux: the folder is not mounted.** Install `fuse3` and `rclone`, and make sure the mount folder (default `~/TeleDisk`) exists and is empty.

## Building from source

You need [Rust](https://rustup.rs) (stable) and, for the installers, Node.js 20+ (only to run the Tauri CLI).

```sh
git clone https://github.com/Hashem6060/TeleDisk.git
cd TeleDisk
cargo test -p teledisk-core                    # unit, JavaScript-compatibility and WebDAV tests
cargo test -p teledisk-core -- --ignored       # also: live Telegram (fake key) and a real mount
                                               #   (set TELEDISK_RCLONE to an rclone binary)
cargo run -p teledisk                          # run the app
cd app && npx @tauri-apps/cli@2 build          # installers (nsis / deb / AppImage / dmg)
```

- **Windows:** put `rclone.exe` ([rclone for Windows 64-bit](https://rclone.org/downloads/), MIT) and `winfsp.msi`
  ([WinFsp 2.x](https://github.com/winfsp/winfsp/releases)) in `app/vendor/` before building the installer. They are not in git;
  the release workflow downloads them with pinned checksums. When running from `target/`, the app also looks for rclone next to the program, in `vendor/` beside it, and on the `PATH`.
- **Linux:** to build: `libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev`; to run: `fuse3` and `rclone`.
- **macOS:** to run: `rclone`.
- A file named `portable` next to the program keeps the data beside it in `TeleDisk-data/`.

**Releases:** bump `version` in `Cargo.toml`, commit, then push a tag `vX.Y.Z`. GitHub Actions
(`.github/workflows/release.yml`) builds all three systems and publishes the Release. Running that workflow by hand without a tag only builds (workflow artifacts).

## Project structure

| Folder / file | What it is |
|---|---|
| `core/` (`teledisk-core`) | everything except the window |
| `core/src/engine.rs` | ties everything together: login, index, server, mount, timers; the state the window shows |
| `core/src/tg.rs` | Telegram (grammers): login, channel, streaming upload, ranged download, index backup |
| `core/src/sessao.rs`, `core/src/cofre_local.rs` | the login session on disk; local secrets sealed with a key from the OS keychain |
| `core/src/webdav.rs` | the local WebDAV server the drive uses |
| `core/src/index.rs`, `core/src/merge.rs` | the folder and file index; the 3-way merge between computers |
| `core/src/mount.rs` | mounting with rclone (WinFsp / FUSE / NFS, or `net use` on Windows) |
| `core/src/cifra.rs` | optional file encryption (password-protected key vault, AES-256) |
| `core/src/pastas.rs`, `core/src/sync.rs` | folders = private channels (forwarding between folders); chat import (Sync) |
| `core/tests/` | tests (`cargo test -p teledisk-core`) |
| `app/` (`teledisk`) | the Tauri app: window, tray, autostart; `app/ui/` is the interface (HTML, CSS, JS) |
| `app/src/atualizador.rs` | automatic updates from GitHub Releases |
| `app/windows/hooks.nsh` | installer step that installs WinFsp if it is missing |
| `assets/` | the icon |

## Security and privacy

- **Everyone uses their own account.** Channel, index and session stay only on the user's computer and account.
- **Secrets on your computer are encrypted** (login session, `api_hash`, encryption key) with a key kept in the system keychain: Windows Credential Manager, macOS Keychain, Linux Secret Service. Without a keychain (e.g. a Linux machine with no desktop) the key is a file readable only by you, and the log says so. Lost your computer? End the session on your phone under Settings › Devices.
- **Optional file encryption** with your own password: not even Telegram can open the contents.
- **The program never asks for your account password**, only the Telegram code or your two-step password, if you have one.
- **No telemetry** and no third-party server in the middle: your computer talks directly to Telegram.

## License

TeleDisk's own code is under the [MIT License](LICENSE). See [NOTICE.md](NOTICE.md) for the project's origins and third-party licenses. Not affiliated with Telegram.

Uses: [Tauri](https://tauri.app) (MIT/Apache-2.0), [grammers](https://github.com/Lonami/grammers) (MIT/Apache-2.0), [rclone](https://rclone.org/) (MIT) and on Windows [WinFsp](https://winfsp.dev/) (GPLv3 with FLOSS exception; license in `app/vendor/LICENSE-winfsp.txt`).
