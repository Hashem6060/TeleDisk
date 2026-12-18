'use strict';
// Tests sync without Telegram: import organized into folders, no duplicates,
// not deleting messages of other chats, and merging the index between 2 computers.
const assert = require('assert');
const os = require('os');
const path = require('path');
const fs = require('fs');
const { IndexStore } = require('../src/index-store');
const { importarConversas, mesclarIndices, categoria, nomeSeguro } = require('../src/sync');
const { DriveServer } = require('../src/webdav');

const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'tdsync-'));

// fake messages of the "Saved Messages" chat
const msgs = [
  { id: 10, date: 1700000000, info: { name: 'photo_1.jpg', size: 1000, mime: 'image/jpeg', thumb: 'y' } },
  { id: 11, date: 1700000100, info: { name: 'Cool App.apk', size: 5000, mime: 'application/vnd.android.package-archive' } },
  { id: 12, date: 1700000200, info: { name: 'contract.pdf', size: 300, mime: 'application/pdf' } },
  { id: 13, date: 1700000300, info: null }, // sticker
  { id: 14, date: 1700000400, info: { name: 'contract.pdf', size: 301, mime: 'application/pdf' } }, // same name
  { id: 15, date: 1700000500, info: { name: 'movie:part 1?.mkv', size: 9000, mime: 'video/x-matroska' } },
];
const tg = {
  async *varrerMidia(ref, minId) { for (const m of msgs) if (m.id > minId) yield { msg: { id: m.id, date: m.date }, info: m.info }; },
};

(async () => {
  // categories
  assert.strictEqual(categoria('a.EXE'), 'Programs');
  assert.strictEqual(categoria('x', 'video/mp4'), 'Videos');
  assert.strictEqual(categoria('x.rar'), 'Archives');
  assert.strictEqual(categoria('x.qqq'), 'Other');
  assert.strictEqual(nomeSeguro('a:b?c.'), 'a_b_c');

  const index = new IndexStore(path.join(tmp, 'i.json'));
  const chat = { key: 'self', title: 'Saved Messages', kind: 'salvas', ref: { type: 'self' }, on: true };
  index.meta.sync = { chats: { self: chat } };
  const n1 = await importarConversas(tg, index, [chat]);
  assert.strictEqual(n1, 5, 'should import 5 files');
  const raiz = '/Telegram/Saved Messages';
  assert.ok(index.get(raiz + '/Photos/photo_1.jpg'));
  assert.ok(index.get(raiz + '/Programs/Cool App.apk'));
  assert.ok(index.get(raiz + '/Documents/contract.pdf'));
  assert.ok(index.get(raiz + '/Documents/contract (2).pdf'), 'a repeated name becomes (2)');
  assert.ok(index.get(raiz + '/Videos/movie_part 1_.mkv'), 'name invalid on Windows is fixed');
  assert.strictEqual(chat.lastId, 15);
  const foto = index.get(raiz + '/Photos/photo_1.jpg');
  assert.deepStrictEqual(foto.parts[0], { msgId: 10, size: 1000, chat: { type: 'self' }, thumb: 'y' });
  assert.strictEqual(foto.mtime, 1700000000 * 1000, 'file date = message date');
  console.log('OK: imports and organizes into folders');

  // again: nothing duplicated; even after resetting lastId (scans everything), it recognizes what already came
  chat.lastId = 0;
  index.move(raiz + '/Programs/Cool App.apk', '/Renamed app.apk');
  const n2 = await importarConversas(tg, index, [chat]);
  assert.strictEqual(n2, 0, 'must not duplicate (not even what was moved/renamed)');
  msgs.push({ id: 20, date: 1700001000, info: { name: 'new.zip', size: 10, mime: 'application/zip' } });
  const n3 = await importarConversas(tg, index, [chat]);
  assert.strictEqual(n3, 1);
  assert.ok(index.get(raiz + '/Archives/new.zip'));
  console.log('OK: incremental sync without duplicates');

  // deleting an imported file does NOT delete the original chat message; one in the channel does
  const apagadas = [];
  const srv = new DriveServer({ index, storage: { deleteMessages: async (ids) => apagadas.push(...ids) }, token: 'x', log: () => {} });
  index.putFile('/mine.txt', { size: 3, parts: [{ msgId: 999, size: 3 }] });
  await srv._deleteOrphans(index.remove(raiz + '/Photos/photo_1.jpg'));
  await srv._deleteOrphans(index.remove('/mine.txt'));
  assert.deepStrictEqual(apagadas, [999], 'only the message in TeleDisk\'s channel may be deleted');
  console.log('OK: deleting in the drive does not delete the original message');

  // merging between 2 computers
  const mk = (nodes, meta) => ({ rev: 1, nodes: [{ path: '/', type: 'dir' }, ...nodes], meta: meta || {} });
  const f = (p, id, mtime = 1) => ({ path: p, type: 'file', size: 1, parts: [{ msgId: id, size: 1 }], mtime });
  const base = mk([f('/a.txt', 1), f('/b.txt', 2), f('/c.txt', 3), { path: '/P', type: 'dir' }]);
  const local = mk([f('/a.txt', 1), f('/c.txt', 33, 5), { path: '/P', type: 'dir' }, f('/P/local.txt', 4)]); // deleted b, changed c
  const remoto = mk([f('/a.txt', 1), f('/b.txt', 2), f('/c.txt', 3), f('/remote.txt', 5)], { sync: { chats: { self: { on: true, lastId: 50, at: 2 } } } }); // deleted P, created remote
  const { json, igualAoRemoto } = mesclarIndices(base, local, remoto);
  const paths = json.nodes.map((n) => n.path).sort();
  assert.deepStrictEqual(paths, ['/P/local.txt', '/a.txt', '/c.txt', '/remote.txt']);
  assert.strictEqual(json.nodes.find((n) => n.path === '/c.txt').parts[0].msgId, 33, 'local change kept');
  assert.strictEqual(json.meta.sync.chats.self.lastId, 50);
  assert.strictEqual(igualAoRemoto, false);
  const idx2 = new IndexStore(path.join(tmp, 'j.json'));
  idx2.fromJSON(json);
  assert.ok(idx2.get('/P/local.txt'), 'folder recreated for the new file');
  const r2 = mesclarIndices(remoto, remoto, remoto);
  assert.strictEqual(r2.igualAoRemoto, true);
  console.log('OK: merging between computers');

  fs.rmSync(tmp, { recursive: true, force: true });
  console.log('ALL OK');
})().catch((e) => { console.error('FAILED:', e); process.exit(1); });
