'use strict';
// Folders = private channels, with a fake Telegram and the real drive server (HTTP/WebDAV).
const assert = require('assert');
const os = require('os');
const path = require('path');
const fs = require('fs');
const http = require('http');
const { IndexStore } = require('../src/index-store');
const { DriveServer } = require('../src/webdav');
const { Pastas } = require('../src/pastas');
const { mesclarIndices } = require('../src/sync');

const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'tdfolders-'));
const agora = () => Math.floor(Date.now() / 1000);

class FakeTG {
  constructor() { this.canais = new Map(); this.prox = 100; this.main = { msgs: new Map(), n: 1 }; this.apagadas = []; this.chamadasCriar = 0; }
  _box(ref) { return ref ? this.canais.get(String(ref.id)) : this.main; }
  novoCanal(t) { const id = String(this.prox++); this.canais.set(id, { id, hash: 'h' + id, title: t, msgs: new Map(), n: 1 }); return { type: 'channel', id, hash: 'h' + id }; }
  postar(ref, nome, dados, legenda, date) { const b = this._box(ref); const id = b.n++; b.msgs.set(id, { id, date: date || agora(), message: legenda || '', info: { name: nome, size: dados.length, mime: '' }, data: dados }); return id; }
  async criarCanal(t) { this.chamadasCriar++; await new Promise((r) => setTimeout(r, 20)); return this.novoCanal(t); }
  async renomearCanal(ref, t) { this.canais.get(ref.id).title = t; }
  async uploadFile(local, name, caption, onP, ref) { const d = fs.readFileSync(local); return { msgId: this.postar(ref, name, d, caption), size: d.length }; }
  novoEnvio({ nome, ref }) { const ch = []; return { escrever: async (b) => { ch.push(Buffer.from(b)); }, concluir: async (caption) => { const d = Buffer.concat(ch); return { msgId: this.postar(ref, nome, d, caption), size: d.length }; }, cancelar() {} }; }
  async deleteMessages(ids, ref) { const b = this._box(ref); ids.forEach((i) => { b.msgs.delete(i); this.apagadas.push((ref ? ref.id : 'tdc') + ':' + i); }); }
  async encaminhar(de, ids, para) { const s = this._box(de), d = this._box(para); return ids.map((i) => { const m = s.msgs.get(i); if (!m) return null; const id = d.n++; d.msgs.set(id, { ...m, id }); return id; }); }
  async mensagensExistem(ref, ids) { const b = this._box(ref); return ids.map((i) => b.msgs.has(i)); }
  async canalExiste(ref) { return this.canais.has(String(ref.id)); }
  async meusCanais() { return [...this.canais.values()].map((c) => ({ id: c.id, hash: c.hash, title: c.title })); }
  async *varrerCanal(ref, minId) { const b = this._box(ref); for (const m of [...b.msgs.values()].reverse()) if (m.id > minId) yield { msg: m, info: m.info }; }
  async *readRange(pt, s, e) { const m = this._box(pt.chat || null).msgs.get(pt.msgId); if (!m) throw Object.assign(new Error('gone'), { code: 'ENOENT' }); yield m.data.subarray(s, e + 1); }
}

function req(port, method, p, body, headers = {}) {
  return new Promise((resolve, reject) => {
    const r = http.request({ host: '127.0.0.1', port, method, path: p.split('/').map(encodeURIComponent).join('/'), headers: { Authorization: 'Bearer t', ...headers } }, (res) => {
      const ch = []; res.on('data', (c) => ch.push(c)); res.on('end', () => resolve({ status: res.statusCode, body: Buffer.concat(ch) }));
    });
    r.on('error', reject);
    if (body) r.write(body);
    r.end();
  });
}

(async () => {
  const tg = new FakeTG();
  const index = new IndexStore(path.join(tmp, 'i.json'));
  let srv;
  const engine = { index, tg, log: () => {}, apagarOrfas: (p) => srv._deleteOrphans(p) };
  const pa = new Pastas(engine);
  pa._agendar = () => {}; // in the test we call processarPendentes by hand
  srv = new DriveServer({ index, storage: tg, token: 't', log: () => {},
    ganchos: { canalPara: (p) => pa.canalPara(p), aoCriarPasta: (p) => pa.aoCriarPasta(p), aoMover: (a, b, c) => pa.aoMover(a, b, c), antesDeApagar: (p) => pa.antesDeApagar(p) } });
  const port = await srv.listen(0);
  const url = (p) => p;

  // 1) new folder in the drive -> private channel; files go to the folder's channel
  assert.strictEqual((await req(port, 'MKCOL', url('/Photos'))).status, 201);
  const [r1, r2] = await Promise.all([req(port, 'PUT', '/Photos/a.jpg', Buffer.from('AAAA')), req(port, 'PUT', '/Photos/b.jpg', Buffer.from('BB'))]);
  assert.strictEqual(r1.status, 201); assert.strictEqual(r2.status, 201);
  await pa.processarPendentes();
  assert.strictEqual(tg.chamadasCriar, 1, 'one channel per folder, even with simultaneous uploads');
  const canalFotos = [...tg.canais.values()][0];
  assert.strictEqual(canalFotos.title, 'Photos');
  assert.strictEqual(canalFotos.msgs.size, 2, 'files stored in the folder channel');
  assert.strictEqual(index.get('/Photos/a.jpg').parts[0].chat.id, canalFotos.id);
  await req(port, 'MKCOL', '/Photos/2024');
  await req(port, 'PUT', '/Photos/2024/c.txt', Buffer.from('CCC'));
  assert.strictEqual(canalFotos.msgs.size, 3, 'a subfolder uses the channel of the folder above');
  await req(port, 'PUT', '/loose.txt', Buffer.from('root'));
  assert.strictEqual(tg.main.msgs.size, 1, 'a file in the root goes to the main channel');
  assert.strictEqual((await req(port, 'GET', '/Photos/a.jpg')).body.toString(), 'AAAA');
  console.log('OK: a new folder becomes a channel and stores the files');

  // 2) moving a file into the folder -> forwards it to the folder's channel and deletes it from the main one
  await req(port, 'MOVE', '/loose.txt', null, { Destination: '/Photos/loose.txt' });
  await pa.processarPendentes();
  assert.strictEqual(tg.main.msgs.size, 0);
  assert.strictEqual(canalFotos.msgs.size, 4);
  assert.strictEqual((await req(port, 'GET', '/Photos/loose.txt')).body.toString(), 'root');
  console.log('OK: a file moved into the folder goes to its channel');

  // 3) rename folder -> renames the channel
  await req(port, 'MOVE', '/Photos', null, { Destination: '/Images' });
  assert.strictEqual(canalFotos.title, 'Images');
  assert.ok(pa.entrada('/Images'));
  console.log('OK: renaming the folder renames the channel');

  // 4) deleting a file inside the folder deletes the channel message
  await req(port, 'DELETE', '/Images/b.jpg');
  await srv.aguardarOrfas();
  assert.strictEqual(canalFotos.msgs.size, 3);
  console.log('OK: deleting a file deletes it in the channel');

  // 5) a channel created on the phone becomes a folder; phone uploads show up
  const cel = tg.novoCanal('My photo backup');
  tg.postar(cel, 'beach.jpg', Buffer.from('BEACH'));
  const pdfId = tg.postar(cel, 'note.pdf', Buffer.from('PDF'));
  await pa.detectar(); await pa.importar();
  assert.ok(index.get('/My photo backup/beach.jpg'), 'the new channel became a folder');
  assert.strictEqual((await req(port, 'GET', '/My photo backup/beach.jpg')).body.toString(), 'BEACH');
  tg.postar(cel, 'later.mp4', Buffer.from('V'));
  await pa.detectar(); await pa.importar();
  assert.ok(index.get('/My photo backup/later.mp4'), 'a new upload from the phone shows up');
  await pa.importar();
  assert.strictEqual(index.list('/My photo backup').length, 3, 'without duplicating');
  // files uploaded by the drive are not imported again
  assert.deepStrictEqual(index.list('/Images').map((n) => n.path).sort(), ['/Images/2024', '/Images/a.jpg', '/Images/loose.txt']);
  console.log('OK: a channel created on the phone becomes a synced folder');

  // 6) deleted on the phone -> disappears from the folder; renamed on the phone -> folder renamed
  tg.canais.get(cel.id).msgs.delete(pdfId);
  await pa.verificarApagados();
  assert.ok(!index.get('/My photo backup/note.pdf'));
  tg.canais.get(cel.id).title = 'Phone Backup';
  await pa.detectar();
  assert.ok(index.get('/Phone Backup/beach.jpg'), 'the folder followed the channel name');
  console.log('OK: deleting and renaming from the phone is reflected in the drive');

  // 7) delete the whole folder: channel and messages stay; it does not come back by itself; it can be brought back
  const antes = canalFotos.msgs.size;
  await req(port, 'DELETE', '/Images');
  await srv.aguardarOrfas();
  assert.strictEqual(canalFotos.msgs.size, antes, 'deleting the folder does not delete the channel');
  await pa.detectar(); await pa.importar();
  assert.ok(!index.get('/Images'), 'a removed folder does not come back by itself');
  for (const m of canalFotos.msgs.values()) m.date -= 3600; // old messages (recoverable)
  pa.reativar(pa.lista().find((x) => x.path === '/Images').chave);
  await pa.importar();
  assert.ok(index.get('/Images/2024/c.txt'), 'comes back at the same path (subfolder)');
  assert.ok(index.get('/Images/a.jpg') && index.get('/Images/loose.txt'));
  console.log('OK: deleting the folder preserves the channel and it can be brought back');

  // 8) channel deleted on Telegram -> the folder leaves the drive
  tg.canais.delete(cel.id);
  await pa.detectar();
  assert.ok(!index.get('/Phone Backup'));
  console.log('OK: a channel deleted on Telegram disappears from the drive');

  // 9) another computer: the folders travel along in the merge
  const base = { rev: 1, nodes: [], meta: {} };
  const local = index.toJSON();
  const r = mesclarIndices(base, { rev: 1, nodes: [], meta: {} }, local);
  assert.ok(Object.values(r.json.meta.pastas).some((e) => e.title === 'Images'));
  console.log('OK: channel folders go to the other computers');

  await srv.close();
  fs.rmSync(tmp, { recursive: true, force: true });
  console.log('ALL OK');
  process.exit(0);
})().catch((e) => { console.error('FAILED:', e); process.exit(1); });
