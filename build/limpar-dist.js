// Deletes the .exe/.blockmap files of old versions from dist\ and keeps only the current package.json version.
// Runs automatically before every "npm run dist" and also after it (to clean up what was in use).
const fs = require('fs');
const path = require('path');
const { version } = require('../package.json');
const dist = path.join(__dirname, '..', 'dist');
if (!fs.existsSync(dist)) process.exit(0);
for (const f of fs.readdirSync(dist)) {
  const m = /^TeleDisk-(\d+\.\d+\.\d+)-/.exec(f);
  if (!m || m[1] === version) continue;
  try { fs.rmSync(path.join(dist, f), { force: true }); console.log('deleted:', f); }
  catch (e) { console.log('in use (close the app and run again):', f); }
}
