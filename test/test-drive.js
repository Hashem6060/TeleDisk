'use strict';
// End-to-end test WITHOUT Telegram: fake storage in a local folder,
// a real WebDAV server and a real mount with rclone + WinFsp.
// Usage: node test/test-drive.js
const fs = require('fs');
const fsp = fs.promises; // on the mounted drive ALWAYS use async: the same process serves the files
const os = require('os');
const path = require('path');
const crypto = require('crypto');
const assert = require('assert');
const { IndexStore } = require('../src/index-store');
const { DriveServer } = require('../src/webdav');
const { Mounter, freeLetters } = require('../src/mount');

class FakeStorage {
  constructor(dir) { this.dir = dir; this.n = 1; this.uploads = 0; this.deleted = []; fs.mkdirSync(dir, { recursive: true }); }
  async uploadFile(local, name, caption, onP) { const id = this.n++; fs.copyFileSync(local, path.join(this.dir, String(id))); this.uploads++; onP && onP(1); return { msgId: id, size: fs.statSync(local).size }; }
  novoEnvio() { const ch = []; return { escrever: async (b) => { ch.push(Buffer.from(b)); }, concluir: async () => { const id = this.n++; const d = Buffer.concat(ch); fs.writeFileSync(path.join(this.dir, String(id)), d); this.uploads++; return { msgId: id, size: d.length }; }, cancelar() {} }; }
  async deleteMessages(ids) { for (const id of ids) { fs.rmSync(path.join(this.dir, String(id)), { force: true }); this.deleted.push(id); } }
  async *readRange(pt, s, e) { const id = typeof pt === 'object' ? pt.msgId : pt; const fd = fs.openSync(path.join(this.dir, String(id)), 'r'); try { let pos = s; while (pos <= e) { const len = Math.min(1 << 20, e - pos + 1); const b = Buffer.alloc(len); const r = fs.readSync(fd, b, 0, len, pos); if (!r) break; yield b.subarray(0, r); pos += r; } } finally { fs.closeSync(fd); } }
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const sha = (b) => crypto.createHash('sha1').update(b).digest('hex');

(async () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'teledisk-test-'));
  const index = new IndexStore(path.join(base, 'index.json'));
  const storage = new FakeStorage(path.join(base, 'fake-telegram'));
  const token = 'tok' + Date.now();
  const server = new DriveServer({ index, storage, token, log: console.log });
  const port = await server.listen(0);
  console.log('server on port', port);

  // 1) direct HTTP tests
  const H = { Authorization: `Bearer ${token}` };
  let r = await fetch(`http://127.0.0.1:${port}/`, { method: 'PROPFIND', headers: { ...H, Depth: '1' } });
  assert.strictEqual(r.status, 207);
  r = await fetch(`http://127.0.0.1:${port}/`, { method: 'PROPFIND' });
  assert.strictEqual(r.status, 401, 'must refuse without a token');
  r = await fetch(`http://127.0.0.1:${port}/Folder%20A`, { method: 'MKCOL', headers: H });
  assert.strictEqual(r.status, 201);
  const data = crypto.randomBytes(3 * 1024 * 1024 + 123);
  r = await fetch(`http://127.0.0.1:${port}/Folder%20A/file%20%C3%A7.bin`, { method: 'PUT', headers: H, body: data });
  assert.strictEqual(r.status, 201);
  r = await fetch(`http://127.0.0.1:${port}/Folder%20A/file%20%C3%A7.bin`, { headers: { ...H, Range: 'bytes=1048570-2097160' } });
  assert.strictEqual(r.status, 206);
  const part = Buffer.from(await r.arrayBuffer());
  assert.ok(part.equals(data.subarray(1048570, 2097161)), 'wrong range');
  r = await fetch(`http://127.0.0.1:${port}/Folder%20A/file%20%C3%A7.bin`, { method: 'MOVE', headers: { ...H, Destination: `http://127.0.0.1:${port}/Folder%20A/renamed.bin` } });
  assert.strictEqual(r.status, 201);
  assert.ok(index.get('/Folder A/renamed.bin') && !index.get('/Folder A/file ç.bin'));
  assert.strictEqual(storage.uploads, 1, 'moving must not re-upload');
  console.log('OK: HTTP (PROPFIND, MKCOL, PUT, Range, MOVE, token)');

  // 2) real mount
  const letter = (await freeLetters()).reverse()[0];
  const mounter = new Mounter({ rclonePath: path.join(__dirname, '..', 'vendor', 'rclone.exe'), cacheDir: path.join(base, 'cache'), log: (...a) => console.log(...a) });
  const m = await mounter.mount({ letter, port, token, label: 'TeleDiskTest', cacheSizeGB: 1 });
  console.log('mounted', m);
  try {
    const root = `${letter}:\\`;
    const ls = await fsp.readdir(root);
    assert.deepStrictEqual(ls, ['Folder A']);
    const got = await fsp.readFile(path.join(root, 'Folder A', 'renamed.bin'));
    assert.strictEqual(sha(got), sha(data), 'read through the drive differs');
    console.log('OK: read through the drive', letter);

    await fsp.mkdir(path.join(root, 'New Folder', 'Sub'), { recursive: true });
    const big = crypto.randomBytes(12 * 1024 * 1024);
    await fsp.writeFile(path.join(root, 'New Folder', 'Sub', 'big.dat'), big);
    await fsp.writeFile(path.join(root, 'note.txt'), 'hello TeleDisk');
    await fsp.rename(path.join(root, 'note.txt'), path.join(root, 'New Folder', 'moved-note.txt'));
    // wait for rclone's write-back to upload
    for (let i = 0; i < 60; i++) {
      const n = index.get('/New Folder/Sub/big.dat');
      const t = index.get('/New Folder/moved-note.txt');
      if (n && n.size === big.length && t && t.size > 0 && !index.get('/note.txt')) break;
      await sleep(500);
    }
    const n = index.get('/New Folder/Sub/big.dat');
    assert.ok(n && n.size === big.length, 'the large file did not reach the index');
    const chunks = [];
    for (const p of n.parts) for await (const b of storage.readRange(p, 0, p.size - 1)) chunks.push(b);
    assert.strictEqual(sha(Buffer.concat(chunks)), sha(big), 'uploaded content differs');
    assert.ok(index.get('/New Folder/moved-note.txt'), 'renaming between folders failed');
    console.log('OK: writing, folders and moving through the drive');

    await fsp.rm(path.join(root, 'New Folder'), { recursive: true, force: true });
    for (let i = 0; i < 40 && index.get('/New Folder'); i++) await sleep(500);
    assert.ok(!index.get('/New Folder'), 'deleting the folder failed');
    console.log('OK: delete folder; messages deleted:', storage.deleted.length);
    assert.ok(!fs.existsSync(path.join(base, 'temp')), 'direct upload must not create a temp folder');
    const cacheBytes = fs.existsSync(path.join(base, 'cache')) ? fs.readdirSync(path.join(base, 'cache'), { recursive: true }).map((f) => { try { const st = fs.statSync(path.join(base, 'cache', f)); return st.isFile() ? st.size : 0; } catch { return 0; } }).reduce((a, b) => a + b, 0) : 0;
    assert.strictEqual(cacheBytes, 0, 'direct mode must not store cache on disk');
    console.log('OK: nothing written to the local disk (no temp, no cache)');
  } finally {
    await mounter.unmount();
    await server.close();
  }
  console.log('\nALL TESTS PASSED');
  process.exit(0);
})().catch((e) => { console.error('FAILED:', e); process.exit(1); });
