'use strict';
// Direct upload (no temp file) and optional encryption, with Telegram simulated at the protocol level.
const assert = require('assert');
const os = require('os');
const path = require('path');
const fs = require('fs');
const http = require('http');
const crypto = require('crypto');
const { Api } = require('telegram');
const { TelegramStorage } = require('../src/telegram');
const { IndexStore } = require('../src/index-store');
const { DriveServer } = require('../src/webdav');
const cifra = require('../src/cifra');
const { mesclarIndices } = require('../src/sync');

const MB = 1024 * 1024;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** Fake Telegram: stores the pieces received (SaveFilePart/SaveBigFilePart) and assembles the file in sendFile. */
function telegramFalso(tg) {
  const arquivos = new Map(); // fileId -> Map(part -> bytes)
  const totais = new Map();
  const msgs = new Map();
  let n = 1, simult = 0;
  const reg = { maxSimult: 0, chamadas: [], msgs };
  const sender = {
    async send(req) {
      simult++; reg.maxSimult = Math.max(reg.maxSimult, simult);
      await sleep(2);
      simult--;
      const k = req.fileId.toString();
      if (!arquivos.has(k)) arquivos.set(k, new Map());
      arquivos.get(k).set(req.filePart, Buffer.from(req.bytes));
      const grande = req instanceof Api.upload.SaveBigFilePart;
      reg.chamadas.push({ grande, parte: req.filePart, total: grande ? req.fileTotalParts : null, tam: req.bytes.length });
      if (grande) totais.set(k, req.fileTotalParts);
      return true;
    },
  };
  tg.client.getSender = async () => sender;
  tg.client.sendFile = async (peer, o) => {
    const f = o.file, k = f.id.toString();
    const partes = arquivos.get(k);
    assert.strictEqual(partes.size, f.parts, 'the number of parts matches');
    if (f instanceof Api.InputFileBig) assert.strictEqual(totais.get(k), f.parts, 'the last big piece carries the right total');
    const dados = Buffer.concat([...Array(f.parts).keys()].map((i) => partes.get(i)));
    const id = n++;
    msgs.set(id, { id, dados, nome: o.attributes[0].fileName, legenda: o.caption, grande: f instanceof Api.InputFileBig });
    return { id };
  };
  tg._getChunk = async (part, offset) => msgs.get(part.msgId).dados.subarray(offset, offset + MB);
  tg.peer = {};
  return reg;
}

function put(port, p, body, chunked) {
  return new Promise((resolve, reject) => {
    const headers = { Authorization: 'Bearer t' };
    if (!chunked) headers['Content-Length'] = body.length;
    const r = http.request({ host: '127.0.0.1', port, method: 'PUT', path: p, headers }, (res) => { res.resume(); res.on('end', () => resolve(res.statusCode)); });
    r.on('error', reject);
    (async () => { for (let o = 0; o < body.length; o += 300 * 1024) { r.write(body.subarray(o, o + 300 * 1024)); await sleep(1); } r.end(); })();
  });
}
function get(port, p, range) {
  return new Promise((resolve, reject) => {
    const r = http.request({ host: '127.0.0.1', port, method: 'GET', path: p, headers: { Authorization: 'Bearer t', ...(range ? { Range: range } : {}) } }, (res) => {
      const ch = []; res.on('data', (c) => ch.push(c)); res.on('end', () => resolve({ status: res.statusCode, body: Buffer.concat(ch) }));
    });
    r.on('error', reject); r.end();
  });
}

(async () => {
  // ---------- key vault ----------
  const { chave, cofre } = cifra.criarCofre('secret-password');
  assert.ok(cifra.abrirCofre(cofre, 'secret-password').equals(chave));
  assert.throws(() => cifra.abrirCofre(cofre, 'wrong'), /Wrong encryption password/);
  assert.throws(() => cifra.criarCofre('123'), /at least 6 characters/);
  const cofre2 = cifra.embrulhar(chave, 'new-password-123');
  assert.ok(cifra.abrirCofre(cofre2, 'new-password-123').equals(chave) && cofre2.id === cofre.id);
  assert.ok(!JSON.stringify(cofre).includes(chave.toString('base64')), 'the key is not stored in the clear in the index');
  // CTR: decrypt starting at any byte
  const claro = crypto.randomBytes(3 * MB + 77);
  const c = cifra.novoCifrador(chave);
  const cif = Buffer.concat([c.cifrar(claro.subarray(0, 1000)), c.cifrar(claro.subarray(1000))]);
  for (const o of [0, 5, 16, 1000, MB, MB + 3, 3 * MB + 70]) assert.ok(cifra.aplicarCTR(chave, c.iv, o, cif.subarray(o, o + 5000)).equals(claro.subarray(o, o + 5000)), 'CTR no byte ' + o);
  console.log('OK: password vault (right/wrong/change) and CTR at any position');

  // ---------- direct upload through the drive server ----------
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'tdupload-'));
  const tg = new TelegramStorage({ apiId: 1, apiHash: 'a'.repeat(32), session: '' });
  const reg = telegramFalso(tg);
  const index = new IndexStore(path.join(tmp, 'index.json'));
  let chaveAtiva = null;
  const server = new DriveServer({ index, storage: tg, token: 't', ganchos: { chaveCifra: () => chaveAtiva, podeAbrirCifrado: () => !!tg.chave } });
  const port = await server.listen(0);

  const pequeno = crypto.randomBytes(700 * 1024 + 5);
  assert.strictEqual(await put(port, '/small.bin', pequeno), 201);
  let n = index.get('/small.bin');
  let m = reg.msgs.get(n.parts[0].msgId);
  assert.ok(m.dados.equals(pequeno) && !m.grande && m.nome === 'small.bin' && m.legenda === '📁 /small.bin');
  console.log('OK: small file (simple upload)');

  reg.chamadas.length = 0; reg.maxSimult = 0;
  const grande = crypto.randomBytes(23 * MB + 12345);
  assert.strictEqual(await put(port, '/big.bin', grande), 201);
  n = index.get('/big.bin');
  m = reg.msgs.get(n.parts[0].msgId);
  assert.ok(m.dados.equals(grande) && m.grande, 'the big file arrived identical');
  assert.ok(reg.chamadas.every((x) => x.total === Math.ceil(grande.length / (512 * 1024))), 'with a known size the total is right from the 1st piece');
  assert.ok(reg.maxSimult > 1 && reg.maxSimult <= 6, 'pieces in parallel: ' + reg.maxSimult);
  const r1 = await get(port, '/big.bin', 'bytes=5000000-5100000');
  assert.ok(r1.status === 206 && r1.body.equals(grande.subarray(5000000, 5100001)));
  console.log(`OK: big file streamed (${reg.chamadas.length} pieces, up to ${reg.maxSimult} at a time) and range read`);

  reg.chamadas.length = 0;
  const semTam = crypto.randomBytes(12 * MB + 999);
  assert.strictEqual(await put(port, '/no-size.bin', semTam, true), 201);
  n = index.get('/no-size.bin');
  m = reg.msgs.get(n.parts[0].msgId);
  assert.ok(m.dados.equals(semTam) && m.grande && n.size === semTam.length);
  const ult = reg.chamadas[reg.chamadas.length - 1];
  assert.ok(reg.chamadas.slice(0, -1).every((x) => x.total === -1) && ult.total === reg.chamadas.length, 'no size: -1 until the last piece, which carries the total');
  const semTamPeq = crypto.randomBytes(3 * MB);
  assert.strictEqual(await put(port, '/no-size-small.bin', semTamPeq, true), 201);
  assert.ok(reg.msgs.get(index.get('/no-size-small.bin').parts[0].msgId).dados.equals(semTamPeq));
  console.log('OK: upload without a declared size (chunked), big and small');

  // ---------- encryption on ----------
  chaveAtiva = chave; tg.chave = chave;
  const segredo = Buffer.concat([Buffer.from('MZ secret '), crypto.randomBytes(14 * MB)]);
  assert.strictEqual(await put(port, '/Folder/secret.pdf', segredo), 409); // parent folder does not exist
  index.mkdir('/Folder');
  assert.strictEqual(await put(port, '/Folder/secret.pdf', segredo), 201);
  n = index.get('/Folder/secret.pdf');
  m = reg.msgs.get(n.parts[0].msgId);
  assert.ok(n.parts[0].cx, 'part marked as encrypted');
  assert.ok(!m.dados.equals(segredo) && !m.dados.includes(Buffer.from('secret')), 'Telegram received scrambled bytes');
  assert.ok(/^[0-9a-f]{16}\.tdc$/.test(m.nome) && !m.legenda.includes('secret') && m.legenda.startsWith('🔒'), 'name and caption on Telegram do not reveal the file');
  let r = await get(port, '/Folder/secret.pdf');
  assert.ok(r.status === 200 && r.body.equals(segredo), 'opens normally through the drive');
  r = await get(port, '/Folder/secret.pdf', 'bytes=7340039-7400000');
  assert.ok(r.status === 206 && r.body.equals(segredo.subarray(7340039, 7400001)), 'middle range decrypted');
  tg.chave = null;
  r = await get(port, '/Folder/secret.pdf');
  assert.strictEqual(r.status, 403, 'without the password on this PC: it does not open');
  tg.chave = chave;
  chaveAtiva = null;
  console.log('OK: encryption: Telegram only sees scrambled bytes and a random name; the drive opens normally; without the password it does not open');

  // ---------- the vault travels between computers (the newest password change wins) ----------
  const base = { nodes: [], meta: { cifra: cofre } };
  const local = { nodes: [], meta: { cifra: cofre } };
  const remoto = { nodes: [], meta: { cifra: { ...cofre2, at: cofre.at + 1000 } } };
  assert.strictEqual(mesclarIndices(base, local, remoto).json.meta.cifra.at, cofre.at + 1000);
  assert.strictEqual(mesclarIndices(null, { nodes: [], meta: {} }, remoto).json.meta.cifra.id, cofre.id, 'a new PC receives the vault');
  console.log('OK: the key vault travels in the index to the other computers');

  await server.close();
  assert.ok(!fs.existsSync(path.join(tmp, 'temp')), 'no temp folder');

  // ---------- cleanup of rclone's old cache (earlier versions filled up C:) ----------
  const { limparCacheAntigo } = require('../src/mount');
  const cd = path.join(tmp, 'cache');
  const criar = (pasta, dirty) => {
    fs.mkdirSync(path.join(cd, 'vfs', pasta, 'Photos'), { recursive: true });
    fs.mkdirSync(path.join(cd, 'vfsMeta', pasta, 'Photos'), { recursive: true });
    fs.writeFileSync(path.join(cd, 'vfs', pasta, 'Photos', 'a.jpg'), Buffer.alloc(300000));
    fs.writeFileSync(path.join(cd, 'vfsMeta', pasta, 'Photos', 'a.jpg'), JSON.stringify({ Size: 300000, Dirty: dirty }, null, '\t'));
  };
  criar('：webdav{AAA}', false); criar('：webdav{BBB}', false); criar('：webdav{PEND}', true);
  const lr = await limparCacheAntigo(cd, null);
  assert.deepStrictEqual([lr.apagados, lr.mantidas, lr.bytes], [2, 1, 600000]);
  assert.deepStrictEqual(fs.readdirSync(path.join(cd, 'vfs')), ['：webdav{PEND}'], 'only the folder with a pending upload stays');
  criar('：webdav{ATUAL}', false);
  await limparCacheAntigo(cd, '：webdav{ATUAL}');
  assert.ok(fs.existsSync(path.join(cd, 'vfs', '：webdav{ATUAL}')), 'the folder of the current mount stays');
  console.log('OK: rclone\'s old cache is deleted (except pending uploads and the current mount)');
  console.log('\nALL TESTS PASSED');
  process.exit(0);
})().catch((e) => { console.error('FAILED:', e); process.exit(1); });
