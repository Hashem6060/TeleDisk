<p align="center">
  <img src="assets/icon.png" width="128" alt="TeleDisk logo">
</p>

<h1 align="center">TeleDisk</h1>

<p align="center">
  <b>Use Telegram as an unlimited disk drive on Windows.</b><br>
  A drive letter in File Explorer (e.g. <code>T:</code>), with everything stored in a private channel of your own Telegram account.
</p>

<p align="center">
  <a href="https://github.com/Hashem6060/TeleDisk/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/Hashem6060/TeleDisk/ci.yml?branch=main&label=CI&logo=github" alt="CI"></a>
  <a href="https://github.com/Hashem6060/TeleDisk/releases/latest"><img src="https://img.shields.io/github/v/release/Hashem6060/TeleDisk?label=release&color=orange" alt="Latest release"></a>
  <a href="https://github.com/Hashem6060/TeleDisk/releases"><img src="https://img.shields.io/github/downloads/Hashem6060/TeleDisk/total?label=downloads&color=orange" alt="Downloads"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/Hashem6060/TeleDisk?label=license&color=orange" alt="License"></a>
  <a href="NOTES.md"><img src="https://img.shields.io/badge/docs-notes-orange" alt="Docs"></a>
  <img src="https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-blue" alt="Windows 10 | 11">
</p>

<p align="center">
  <a href="https://github.com/Hashem6060/TeleDisk/releases/latest/download/TeleDisk-Installer.exe"><b>⬇ Download the installer</b></a> ·
  <a href="https://github.com/Hashem6060/TeleDisk/releases/latest/download/TeleDisk-Portable.exe">Portable version</a> ·
  <a href="https://github.com/Hashem6060/TeleDisk/releases">All releases</a>
</p>

> [!WARNING]
> **Beta: only put files here that you can afford to lose.** TeleDisk is still being tested and may have bugs nobody has found yet. Do not use it as the only copy of anything important, and keep a second copy of what you cannot replace. Telegram was not designed as a backup service.

---

## Contents
- [Download](#download)
- [What it is](#what-it-is)
- [Features](#features)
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

| File | What it is |
|---|---|
| [**TeleDisk-Installer.exe**](https://github.com/Hashem6060/TeleDisk/releases/latest/download/TeleDisk-Installer.exe) | Recommended. Installs TeleDisk and WinFsp, and **updates itself** when a new version comes out. |
| [TeleDisk-Portable.exe](https://github.com/Hashem6060/TeleDisk/releases/latest/download/TeleDisk-Portable.exe) | No installation; data stays in `TeleDisk-data` next to the .exe. Tells you when an update exists, but you download it yourself. |

Windows 10 and 11 (64-bit). On the first start TeleDisk asks for your own free Telegram API key: see [The Telegram API key](#the-telegram-api-key). If Windows shows "Windows protected your PC", click **More info › Run anyway** (the program has no paid code-signing certificate).

**Updates:** the installed version checks GitHub a little after it starts and every few hours, downloads a new version in the background, and installs it when you quit TeleDisk, or right away with **Restart and update**. You can also check by hand in Settings › Updates.

---

## What it is

TeleDisk mounts Telegram as a **disk drive** on Windows. After you sign in, a drive such as **TeleDisk (T:)** appears in File Explorer and behaves like a USB stick: you copy, open, rename and delete files normally. Behind the scenes every file becomes a message in a private channel that TeleDisk creates in your account.

Telegram does not limit the total space you can use, only the size of each file (**2 GB per file**, 4 GB with Telegram Premium). TeleDisk splits larger files into parts automatically, so for you it is **unlimited space with no file size limit**.

## Features

- **Easy sign-in:** QR code (default) or phone number, with two-step verification support. The saved login signs in automatically after a restart; without internet it keeps retrying and never loses the login.
- **A real drive in Explorer:** pick the letter you like; it can be mounted automatically on startup.
- **Direct upload, nothing on the C: drive:** when you copy to the drive the file goes straight to Telegram, with no temporary copy and no cache on your disk. It can take longer but uses no space. If you prefer, turn on **With disk cache** (fast copy and in-place editing of files) and choose the cache size and folder, even on another drive.
- **Optional encryption:** turn it on in Settings and every file is encrypted on your PC (AES-256) before it goes to Telegram. Telegram only holds a scrambled file with a random name: nobody can open it, not even Telegram. It only opens through TeleDisk, with your account and your password. Note: the file *contents* are encrypted, but the drive's index (file and folder names, sizes) is stored unencrypted in the channel.
- **Files of any size:** split into parts of up to 1.9 GB without you noticing (the Telegram limit is 2 GB per file).
- **Move, rename and copy without re-uploading:** only the index changes.
- **Sync what is already on Telegram:** brings files from Saved Messages, groups and channels into the drive, organized as Photos, Videos, Music, Documents, Programs, Archives and Other, using no extra space. Can run on a schedule (every 5 minutes up to once a day, or daily at a set time).
- **Folders = private channels:** every folder you create in the drive becomes a private channel, and every private channel you create (even from your phone) becomes a folder. It works both ways, including renaming.
- **Multiple computers:** sign in with the same account on another PC and the drive looks the same; changes are merged so one PC never overwrites the other's work.
- **Fast icons and thumbnails:** a loading cache (size from off to 10 GB) and background preloading of thumbnails for photos, videos, PDFs, documents and program icons.
- **System tray:** closing the window does not unmount the drive; the app keeps running quietly.
- **Log file** (`app.log`) for diagnostics.

## How it works

```
Windows Explorer ──► T: (WinFsp + rclone; direct upload, no disk cache)
                          │ WebDAV on 127.0.0.1 (random port + token)
                          ▼
                 local server (src/webdav.js)
                   │ index: folders/files → messages   (src/index-store.js)
                   ▼
                 Telegram: private channel "TeleDisk"   (src/telegram.js, GramJS/MTProto)
```

- Every file becomes a message (a document) in the private channel; above 1.9 GB it is split into parts.
- **Streaming upload:** the bytes Windows copies are sent to Telegram on the fly in 512 KB pieces, several at a time, with no temporary file. The file only enters the index after Telegram confirms it.
- **On-demand reading:** opening a video does not download the whole file. For icons and thumbnails only the beginning of the file is read (and the icon section of `.exe` files).
- The **index** (names and folders) lives in `data\index.json` and also in the channel (a pinned message). On a new PC the app finds the channel and restores the index; with two PCs the indexes are merged three ways.
- The local server only accepts connections from `127.0.0.1` with a random token generated on every mount.

## The Telegram API key

TeleDisk talks to Telegram through the **official Telegram API** (MTProto, via the [GramJS](https://github.com/gram-js/gramjs) library), the same one Telegram publishes for developers of third-party clients, bots and backup tools.

Every application that uses it must be **registered** at [my.telegram.org](https://my.telegram.org) (*API development tools*). Telegram then gives the application a key made of two values:

| Value | What it is |
|---|---|
| `api_id` | a number that identifies the application to Telegram |
| `api_hash` | a secret code that goes with the `api_id` |

**The downloads on the Releases page contain no key.** On the first start TeleDisk asks for yours:

1. Open [my.telegram.org](https://my.telegram.org) and sign in with your phone number (the code arrives in the Telegram app).
2. Click **API development tools**, fill in any app name (e.g. *TeleDisk*) and short name, and click **Create application**.
3. Copy **App api_id** and **App api_hash** into TeleDisk.

The key is saved only on your computer (the `api_hash` encrypted by Windows) and can be changed on the sign-in screen while signed out.

**Private builds** (for yourself only) can carry a key so you are not asked for it: `node build/set-api-key.js <api_id> <api_hash>` stores it in `src/api-key.dat`, which is **not** in the git repository and is bundled by `build.bat`. Never share such a build: anyone can extract the key from the `.exe`, and Telegram's terms ask developers to keep their `api_hash` private. The release workflow refuses to build if that file is present. Do **not** use the keys of Telegram's official apps (Android, iPhone, Desktop): it is against the terms and can get accounts blocked.

The key identifies the program, not you: it gives no access to any account. Each person signs in with their own account (QR code or Telegram code) and the session stays only on their computer. On your phone, under **Settings › Devices**, the login shows up as a connected device and can be ended at any time.

> TeleDisk uses the official API but is not made by Telegram and is not affiliated with it.

## FAQ

**Is it safe for my account?** The program uses the official Telegram API with a key registered in your name, in the way Telegram allows and documents. It is not a Telegram app.

**Is it free?** Yes. The space comes from your Telegram account, which is also free. Premium is not required.

**Can anyone else see my files?** No. They live in private channels of your account, with no public link. The program has no server of its own.

**If I uninstall it, do I lose my files?** No. Everything stays on Telegram; install it again, sign in with the same account and the drive comes back the same.

**What is it not good for?** Files that change all the time (databases, an installed game). Use it to store and look things up: photos, videos, documents, installers, courses and backups.

**Why is copying to the drive slower?** Copies go **straight** to Telegram, with no cache on the C: drive, so the Windows copy dialog shows the real upload speed. If you prefer a fast copy (with a disk cache), choose **Settings › With disk cache**.

**What if I forget the encryption password?** Encrypted files cannot be recovered by anyone. That is why encryption is optional and off by default. Write the password down somewhere safe.

**Do I need WinFsp?** It comes bundled with the installer. Without it the app falls back to the native Windows mode, limited to 50 MB per file.

## Building from source

You need **Node.js 20+** and Windows.

```powershell
git clone https://github.com/Hashem6060/TeleDisk.git
cd TeleDisk
npm install
```

1. **Telegram app key:** create an app at [my.telegram.org](https://my.telegram.org) → *API development tools* and save your `api_id`/`api_hash` (see [The Telegram API key](#the-telegram-api-key)):
   ```powershell
   node build/set-api-key.js <api_id> <api_hash>
   ```
2. **Support programs** in `vendor/` (they are not in the repository because they are binaries):
   - `vendor/rclone.exe`: [rclone for Windows 64-bit](https://rclone.org/downloads/) (MIT)
   - `vendor/winfsp.msi`: [WinFsp 2.x](https://github.com/winfsp/winfsp/releases) (GPLv3 with FLOSS exception)
3. **Electron:** if `npm install` blocks install scripts (newer npm versions), run `node node_modules/electron/install.js` once to download the Electron binary.
4. Run and build:
   - `run.bat`: opens in development mode
   - `npm test`: all tests (the real-drive test needs WinFsp and `vendor/rclone.exe`)
   - `npm run test:unit`: the tests that need neither Electron nor WinFsp (this is what CI runs)
   - `npm run lint`: ESLint
   - `build.bat`: builds the installer and the portable version into `dist\`

## Project structure

| Folder / file | What it is |
|---|---|
| `main.js`, `preload.js` | Electron main process, tray and the secure bridge to the UI |
| `renderer/` | the interface (HTML, CSS, JS) |
| `src/engine.js` | ties everything together: login, index, server, mount, sync |
| `src/telegram.js` | Telegram connection (GramJS), upload and chunked reading, preview cache |
| `src/webdav.js` | the local WebDAV server the drive uses |
| `src/index-store.js` | the folder and file index |
| `src/mount.js` | mounting with rclone + WinFsp (or `net use`) |
| `src/sync.js`, `src/pastas.js` | chat sync and folders = private channels |
| `src/previas.js`, `src/miniaturas.js` | loading cache and the icon/thumbnail preloader |
| `src/cifra.js` | optional file encryption (password-protected key vault, AES-256) |
| `src/retry.js`, `src/lru.js` | retry with FLOOD_WAIT handling; size-capped message cache |
| `src/api-key.js` | reads/writes the Telegram app key |
| `test/` | automated tests (`npm test`) |
| `build/` | icon generator, installer script (WinFsp) and the API key setter |

Important code rule: never use `fs.*Sync` on drive letters in the main process. It serves the drive's files itself, and a synchronous call freezes everything. Use `fs.promises`.

## Security and privacy

- **Everyone uses their own account.** Channel, index and session stay only on the user's computer and account.
- **The session is encrypted by Windows** (DPAPI, through Electron's `safeStorage`), with a backup copy of the config file. Lost your PC? End the session on your phone under Settings › Devices.
- **Optional file encryption** with your own password: not even Telegram can open the contents. File and folder names stay visible in the index saved in the channel.
- **The program never asks for your account password**, only the Telegram code or your two-step password, if you have one.
- **No telemetry** and no third-party server in the middle: the PC talks directly to Telegram.
- **Beta:** do not use it as the only place for your important files.

## License

TeleDisk's own code is under the [MIT License](LICENSE). Parts of the code derive from an earlier project that has its own terms: see [NOTICE.md](NOTICE.md). Not affiliated with Telegram.

Uses: [Electron](https://www.electronjs.org/), [GramJS](https://github.com/gram-js/gramjs) (MIT), [rclone](https://rclone.org/) (MIT) and [WinFsp](https://winfsp.dev/) (GPLv3 with FLOSS exception; license in `vendor/LICENSE-winfsp.txt`).
