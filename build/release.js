// Publishes a new version: bumps the version, commits, tags it and pushes. GitHub Actions
// (.github/workflows/release.yml) then builds the installer and the portable .exe and creates the Release;
// installed copies of TeleDisk find it and update themselves.
//
// Usage:  npm run release              -> 0.11.0 becomes 0.11.1 (patch)
//         npm run release -- minor     -> 0.12.0
//         npm run release -- major     -> 1.0.0
//         npm run release -- 0.13.2    -> that exact version
//         npm run release -- current   -> publishes the version already in package.json (no bump)
const { execFileSync } = require('child_process');
const fs = require('fs');
const path = require('path');

const raiz = path.join(__dirname, '..');
const git = (...a) => execFileSync('git', a, { cwd: raiz, encoding: 'utf8' }).trim();
const parar = (m) => { console.error('STOPPED: ' + m); process.exit(1); };

const pedido = process.argv[2] || 'patch';
const pkgFile = path.join(raiz, 'package.json'), lockFile = path.join(raiz, 'package-lock.json');
const pkg = JSON.parse(fs.readFileSync(pkgFile, 'utf8'));

// 1) safe state: on main, nothing uncommitted, up to date with GitHub
if (git('branch', '--show-current') !== 'main') parar('switch to the main branch first.');
const sujo = git('status', '--porcelain');
if (sujo) parar('there are uncommitted changes. Commit or discard them first:\n' + sujo);
git('fetch', 'origin', 'main');
if (git('rev-list', '--count', 'HEAD..origin/main') !== '0') parar('GitHub has commits you do not have yet. Run "git pull" first.');

// 2) new version
const [a, b, c] = pkg.version.split('.').map(Number);
const nova = pedido === 'current' ? pkg.version
  : pedido === 'patch' ? `${a}.${b}.${c + 1}`
  : pedido === 'minor' ? `${a}.${b + 1}.0`
  : pedido === 'major' ? `${a + 1}.0.0`
  : /^\d+\.\d+\.\d+$/.test(pedido) ? pedido : parar(`unknown version "${pedido}" (use patch, minor, major, current or x.y.z).`);
const tag = 'v' + nova;
if (git('tag', '--list', tag)) parar(`the tag ${tag} already exists.`);

// 3) commit (if the version changed), tag, push
if (nova !== pkg.version) {
  pkg.version = nova;
  fs.writeFileSync(pkgFile, JSON.stringify(pkg, null, 2) + '\n');
  const lock = JSON.parse(fs.readFileSync(lockFile, 'utf8'));
  lock.version = nova;
  if (lock.packages && lock.packages['']) lock.packages[''].version = nova;
  fs.writeFileSync(lockFile, JSON.stringify(lock, null, 2) + '\n');
  git('add', 'package.json', 'package-lock.json');
  git('commit', '-m', `TeleDisk ${nova}`);
}
git('tag', '-a', tag, '-m', `TeleDisk ${nova}`);
git('push', 'origin', 'main');
git('push', 'origin', tag);
console.log(`Pushed ${tag}. GitHub is now building the release:`);
console.log('  https://github.com/Hashem6060/TeleDisk/actions');
console.log('When it finishes (about 10 minutes) it appears at https://github.com/Hashem6060/TeleDisk/releases');
