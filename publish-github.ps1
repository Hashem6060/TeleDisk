# Publishes TeleDisk to GitHub: the code + README and, on the Releases page, the installer and the portable
# version with FIXED NAMES (TeleDisk-Installer.exe / TeleDisk-Portable.exe). That way the link
#   https://github.com/<account>/TeleDisk/releases/latest/download/TeleDisk-Installer.exe
# always points to the newest version.
# Usage: run build.bat first, then:  .\publish-github.ps1
# Requires the GitHub CLI (gh), signed in:  gh auth login
param([string]$Repo = "TeleDisk")
$ErrorActionPreference = "Continue"   # gh writes warnings to stderr; PowerShell 5.1 would treat them as errors
Set-Location $PSScriptRoot

$Version = (Get-Content package.json -Raw -Encoding UTF8 | ConvertFrom-Json).version
$inst = "dist\TeleDisk-$Version-installer.exe"
$port = "dist\TeleDisk-$Version-portable.exe"
if (-not (Test-Path $inst) -or -not (Test-Path $port)) { "The version $Version .exe files are missing from dist\ (run build.bat)"; exit 1 }

# safety: the app key and the login data never go into the repository
$forbidden = git ls-files 2>$null | Select-String -Pattern 'api-key\.dat$|TeleDisk-data|config\.json$|app\.log$'
if ($forbidden) { "STOPPED: sensitive file in git: $forbidden"; exit 1 }

gh auth status | Out-Null
$login = gh api user --jq .login
"Account: $login  |  version $Version"

if (-not (Test-Path ".git")) { git init -b main | Out-Null }
git add -A
$forbidden = git diff --cached --name-only | Select-String -Pattern 'api-key\.dat$|TeleDisk-data|config\.json$|app\.log$'
if ($forbidden) { "STOPPED: sensitive file in the commit: $forbidden"; exit 1 }
git diff --cached --quiet
if ($LASTEXITCODE -ne 0) { git commit -q -m "TeleDisk $Version" }

$desc = "Use Telegram as an unlimited disk drive on Windows: a drive letter in Explorer, QR code login, folders that become private channels, sync and multiple PCs."
$exists = gh repo view "$login/$Repo" --json name 2>$null
if (-not $exists) {
    gh repo create "$login/$Repo" --public --source . --remote origin --description $desc
} elseif (-not (git remote 2>$null | Select-String origin)) {
    git remote add origin "https://github.com/$login/$Repo.git"
}
git push -u origin main

gh repo edit "$login/$Repo" --add-topic telegram --add-topic windows --add-topic cloud-storage --add-topic virtual-drive --add-topic electron --add-topic rclone --add-topic winfsp --add-topic backup

# copies with fixed names for the Release
$tmp = Join-Path $env:TEMP "teledisk-release"
New-Item -ItemType Directory -Force $tmp | Out-Null
$a1 = Join-Path $tmp "TeleDisk-Installer.exe"; $a2 = Join-Path $tmp "TeleDisk-Portable.exe"
Copy-Item $inst $a1 -Force
Copy-Item $port $a2 -Force

$notes = @"
## TeleDisk $Version (beta)

> [!WARNING]
> **Beta: only put files here that you can afford to lose.** TeleDisk is still being tested and may have bugs nobody has found yet. Do not use it as the only copy of family photos, personal documents or the only backup of anything. Keep what matters somewhere else too.

Use Telegram as an **unlimited disk drive** on Windows: a drive letter in File Explorer, with everything stored in a private channel of your own account.

**Downloads:**
- **TeleDisk-Installer.exe:** installs with a shortcut, starts with Windows and installs WinFsp for you.
- **TeleDisk-Portable.exe:** runs without installing; keeps its data in the TeleDisk-data folder next to the .exe.

Windows 10 and 11 (64-bit). Sign in with a **QR code** or phone number; the login is saved.

**Highlights:** a drive in Explorer with no file size limit (large files are split into parts), sync of Saved Messages, groups and channels organized by type, folders that become private channels (and channels created on the phone become folders), several computers sharing the same drive, and icons and thumbnails preloaded in the background.

If Windows shows "Windows protected your PC", click **More info > Run anyway** (the program has no paid digital signature).
"@
$tag = "v$Version"
gh release view $tag --repo "$login/$Repo" 2>$null | Out-Null
$nf = Join-Path $tmp "notes.md"
[IO.File]::WriteAllText($nf, $notes, (New-Object Text.UTF8Encoding $false))
if ($LASTEXITCODE -eq 0) { gh release upload $tag $a1 $a2 --repo "$login/$Repo" --clobber; gh release edit $tag --repo "$login/$Repo" --notes-file $nf }
else { gh release create $tag $a1 $a2 --repo "$login/$Repo" --title "TeleDisk $Version (beta)" --notes-file $nf --latest }
Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue

"DONE: https://github.com/$login/$Repo"
"RELEASE: https://github.com/$login/$Repo/releases/tag/$tag"
"LINK1: https://github.com/$login/$Repo/releases/latest/download/TeleDisk-Installer.exe"
"LINK2: https://github.com/$login/$Repo/releases/latest/download/TeleDisk-Portable.exe"
