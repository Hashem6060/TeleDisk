## TeleDisk {{VERSION}} (beta)

> [!WARNING]
> **Beta: only put files here that you can afford to lose.** TeleDisk is still being tested and may have bugs nobody has found yet. Keep what matters somewhere else too.

Use Telegram as an **unlimited disk**: a drive letter on Windows, a folder on Linux and macOS, a storage location on Android, with everything stored in a private channel of your own account.

This is the **Rust version** (about 8 MB instead of ~250 MB, ~30 MB of memory in the tray).

### Download
| System | File |
|---|---|
| Windows 10/11 (64-bit) | **TeleDisk-Installer.exe** (installs WinFsp too), or **TeleDisk-Windows-Portable.zip** (no install; data stays in `TeleDisk-data`) |
| Linux (64-bit) | **TeleDisk-Linux.deb** (Debian/Ubuntu; installs `fuse3` and `rclone`) or **TeleDisk-Linux.AppImage** (install `fuse3` and `rclone` yourself) |
| macOS | **TeleDisk-macOS.dmg** (install [rclone](https://rclone.org/downloads/) yourself) |
| Android 8+ | **TeleDisk-Android.apk** (open it on the phone and allow installing apps from that source) |

**First start:** TeleDisk asks for your own free Telegram API key (api_id and api_hash). Get it in about 2 minutes at [my.telegram.org](https://my.telegram.org) › API development tools; the app shows the steps. It stays only on your computer.

**Updates:** on Windows the installed and the portable version update themselves (in the background; the update installs when you quit TeleDisk or click **Restart and update**). **Android updates itself from 0.15.1 on** (downloads on Wi-Fi, then tap **Install update**; coming from 0.15.0, install this APK by hand once). On Linux and macOS TeleDisk tells you when there is a new version.

**Coming from the old Electron version (0.11.x)?** It does not update itself to this version: install this one, sign in again, and it finds the same TeleDisk channel and your files. Uninstall the old one afterwards (your files stay on Telegram).

**New in 0.15: Android.** TeleDisk shows up in the **Files** app and in every app's open and save picker, like Google Drive; videos stream without downloading the whole file. On Samsung phones it can also be added to **My Files** (Network storage › FTP server): the app's **Drive** tab shows the details.

**New in 0.13:** chat import (**Sync** tab: Saved Messages, groups and channels into `\Telegram\<chat>`), **folders = private channels** (your private channels show up as folders, new folders become channels), and moving or copying files between folders **forwards** them on Telegram: instant, nothing is downloaded or uploaded again.

Not yet in this version: thumbnail preloading and the loading cache.

The programs have no paid code-signing certificate: on Windows click **More info › Run anyway**; on macOS right-click the app › **Open** the first time.
