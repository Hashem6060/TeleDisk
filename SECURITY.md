# Security policy

TeleDisk holds the keys to people's Telegram accounts (the login session) and their files, so security reports are very welcome.

## Reporting a vulnerability

**Please do not open a public issue for a security problem.** Report it privately instead:

1. Go to the [Security tab](https://github.com/Hashem6060/TeleDisk/security) of this repository.
2. Click **Report a vulnerability** and describe the problem.

Only the maintainer sees the report. Other people do not see it, and nothing becomes public until a fix is released and
an advisory is published (you are credited in it, unless you would rather not be).

Useful to include: the TeleDisk version and system (Windows, Linux, macOS, Android), what an attacker can do,
and the steps to reproduce it. **Never include your own login session, `api_hash`, codes or passwords.**

You should get an answer within a week. Fixes are released as a new version: the apps update themselves.

## Supported versions

Only the [latest release](https://github.com/Hashem6060/TeleDisk/releases/latest) gets security fixes.

## In scope

- The login session, the `api_hash` or the encryption key leaking from the computer or phone (they are sealed with a key from the system keychain).
- The local WebDAV server (127.0.0.1, token) or the Android FTP server (127.0.0.1, password) being reachable or usable by others.
- The optional file encryption being weaker than described, or the update download being accepted without its checksum.
- Anything that lets someone else read, change or delete files in a user's TeleDisk channel.

## Out of scope

- Telegram itself (report those to [Telegram](https://telegram.org/faq#q-what-if-i-have-a-security-issue)).
- Someone with full control of the user's unlocked computer or phone.
- Bugs that only lose data without an attacker: please open a normal [issue](https://github.com/Hashem6060/TeleDisk/issues).
