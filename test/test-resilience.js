'use strict';
// Retry logic, LRU cache, upload recovery and the compressed index backup.
const assert = require('assert');
const zlib = require('zlib');
const { Api } = require('telegram');
const { retry, isRetryable } = require('../src/retry');
const { LruCache } = require('../src/lru');
const { TelegramStorage, parseIndexBackup, INDEX_FILE_NAME } = require('../src/telegram');
const { Engine } = require('../src/engine');
const os = require('os');
const path = require('path');
const fs = require('fs');

const MB = 1024 * 1024;
const noSleep = () => Promise.resolve();
const rpcError = (msg) => Object.assign(new Error(msg), { errorMessage: msg });
const flood = (s) => Object.assign(new Error('FLOOD_WAIT'), { seconds: s, errorMessage: 'FLOOD_WAIT' });

(async () => {
  // ---------- retry ----------
  assert.ok(isRetryable(new Error('socket closed')));
  assert.ok(isRetryable(flood(5)));
  assert.ok(isRetryable(rpcError('TIMEOUT')));
  assert.ok(!isRetryable(rpcError('CHAT_WRITE_FORBIDDEN')));
  assert.ok(!isRetryable(Object.assign(new Error('x'), { code: 'EACCES' })));

  let n = 0;
  assert.strictEqual(await retry(async () => { if (++n < 3) throw new Error('net'); return 'ok'; }, { sleep: noSleep }), 'ok');
  assert.strictEqual(n, 3, 'retried twice then succeeded');

  n = 0;
  await assert.rejects(retry(async () => { n++; throw new Error('always'); }, { tries: 4, sleep: noSleep }), /always/);
  assert.strictEqual(n, 4, 'gives up after `tries` attempts');

  n = 0;
  await assert.rejects(retry(async () => { n++; throw rpcError('CHAT_WRITE_FORBIDDEN'); }, { sleep: noSleep }), /CHAT_WRITE_FORBIDDEN/);
  assert.strictEqual(n, 1, 'permanent errors are not retried');

  const waits = [];
  n = 0;
  await retry(async () => { if (++n < 3) throw flood(200); }, { sleep: async (ms) => { waits.push(ms); } });
  assert.deepStrictEqual(waits, [60000, 60000], 'FLOOD_WAIT is honoured but capped at 60 s');

  n = 0;
  await assert.rejects(retry(async () => { n++; throw flood(1); }, { maxFloods: 3, sleep: noSleep }));
  assert.strictEqual(n, 4, 'a flood-wait loop is bounded too');

  n = 0;
  await assert.rejects(retry(async () => { n++; }, { check: () => { throw new Error('cancelled'); } }), /cancelled/);
  assert.strictEqual(n, 0, 'check() runs before the first attempt');
  console.log('OK: retry (transient, permanent, flood, cancel)');

  // ---------- LRU ----------
  const c = new LruCache(3);
  c.set('a', 1); c.set('b', 2); c.set('c', 3);
  assert.strictEqual(c.get('a'), 1); // a becomes the freshest
  c.set('d', 4);                     // evicts b (the oldest untouched)
  assert.ok(!c.has('b') && c.has('a') && c.has('c') && c.has('d'));
  assert.strictEqual(c.size, 3);
  c.set('a', 10);
  assert.strictEqual(c.get('a'), 10);
  assert.strictEqual(c.get('zzz'), undefined);
  assert.ok(c.delete('c') && !c.has('c'));
  for (let i = 0; i < 10000; i++) c.set('k' + i, i);
  assert.ok(c.size <= 3, 'never exceeds its cap');
  console.log('OK: LRU cache is bounded');

  // ---------- upload: final sendFile is retried, pieces are not re-sent ----------
  const tg = new TelegramStorage({ apiId: 1, apiHash: 'a'.repeat(32), session: '' });
  const sent = [];
  tg.client.getSender = async () => ({ async send(req) { sent.push(req.filePart); return true; } });
  let calls = 0;
  tg.client.sendFile = async () => { if (++calls < 3) throw new Error('Connection closed'); return { id: 77 }; };
  tg.peer = {};
  // speed up the backoff inside novoEnvio
  const realSetTimeout = global.setTimeout;
  global.setTimeout = (fn, ms, ...a) => realSetTimeout(fn, Math.min(ms, 5), ...a);
  const up = tg.novoEnvio({ nome: 'x.bin', tamanho: 600 * 1024 });
  await up.escrever(Buffer.alloc(600 * 1024, 7));
  const r = await up.concluir('cap');
  global.setTimeout = realSetTimeout;
  assert.strictEqual(r.msgId, 77);
  assert.strictEqual(calls, 3, 'sendFile was retried after 2 failures');
  assert.deepStrictEqual(sent, [0, 1], 'data pieces were uploaded exactly once');
  assert.strictEqual(tg._msgCache.get('tdc:77').msg.id, 77);
  console.log('OK: a failing final send is retried without re-uploading the data');

  // ---------- index backup is gzip, old plain backups still load ----------
  const index = { app: 'teledisk', rev: 5, tree: { a: 1, nome: 'ção' } };
  let upBuf = null;
  tg.client.sendFile = async (peer, o) => { upBuf = o.file; return { id: 5 }; };
  const chunks = [];
  tg.client.getSender = async () => ({ async send(req) { chunks[req.filePart] = Buffer.from(req.bytes); return true; } });
  tg.client.invoke = async () => true;
  const id = await tg.backupIndex(index);
  assert.strictEqual(id, 5);
  assert.ok(upBuf instanceof Api.InputFile, 'small backup uses the simple upload');
  const stored = Buffer.concat(chunks);
  assert.ok(stored[0] === 0x1f && stored[1] === 0x8b, 'stored as gzip');
  assert.deepStrictEqual(parseIndexBackup(stored), index);
  assert.deepStrictEqual(parseIndexBackup(Buffer.from(JSON.stringify(index))), index, 'legacy plain JSON still parses');
  const big = { rev: 1, files: Array.from({ length: 5000 }, (_, i) => ({ name: 'file' + i, size: i, parts: [{ msgId: i }] })) };
  assert.ok(zlib.gzipSync(Buffer.from(JSON.stringify(big))).length < JSON.stringify(big).length / 4, 'gzip shrinks a large index a lot');
  assert.ok(INDEX_FILE_NAME.endsWith('.gz'));
  console.log('OK: compressed index backup (and legacy plain JSON still readable)');

  // ---------- a change made while the backup uploads must still be backed up ----------
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'tdres-'));
  const eng = new Engine({ dataDir: tmp, rclonePath: 'x', config: {}, saveConfig: () => {} });
  const backed = [];
  eng.tg = {
    peer: {},
    findLatestIndex: async () => null,
    deleteMessages: async () => {},
    backupIndex: async (json) => { backed.push(json.rev); eng.index.mkdir('/made-during-upload'); return 100 + backed.length; },
  };
  eng.index.mkdir('/first');
  await eng.backupNow();
  assert.strictEqual(backed.length, 1);
  assert.ok(eng._backupTimer, 'a new backup is still scheduled for the change made mid-upload');
  clearTimeout(eng._backupTimer); eng._backupTimer = null;
  eng.tg.backupIndex = async (json) => { backed.push(json.rev); return 200; };
  eng.index.mkdir('/third');
  await eng.backupNow();
  assert.strictEqual(eng._backupTimer, null, 'with no concurrent change the timer is cleared');
  clearTimeout(eng.index._saveTimer); eng.index.saveNow();
  console.log('OK: changes made during an index backup are not lost');

  // ---------- preview cache: concurrent writers of the same chunk are counted once ----------
  const { Previas } = require('../src/previas');
  const pv = new Previas(path.join(tmp, 'prev'), 10 * MB);
  const blob = Buffer.alloc(300 * 1024, 1);
  await Promise.all(Array.from({ length: 25 }, () => pv.gravar('tdc:1', 0, blob)));
  assert.strictEqual(pv.total, blob.length, 'size accounted once');
  assert.strictEqual(pv.itens.size, 1);
  assert.ok((await pv.ler('tdc:1', 0)).equals(blob));
  assert.deepStrictEqual(fs.readdirSync(pv.dir).filter((f) => f.endsWith('.tmp')), [], 'no temp files left behind');
  console.log('OK: preview cache accounting under concurrency');

  // ---------- move/copy can never delete their own source ----------
  const { IndexStore } = require('../src/index-store');
  const ix = new IndexStore(path.join(tmp, 'ix.json'));
  ix.mkdir('/a'); ix.mkdir('/a/b');
  ix.putFile('/a/b/f.txt', { size: 3, parts: [{ msgId: 7, size: 3 }] });
  ix.putFile('/x.txt', { size: 1, parts: [{ msgId: 8, size: 1 }] });
  const fails = (fn) => assert.throws(fn, (e) => e.code === 'EINVAL');
  fails(() => ix.copy('/x.txt', '/x.txt', true));        // copy onto itself
  fails(() => ix.copy('/a', '/a/b/c', true));             // copy into itself
  fails(() => ix.copy('/a/b', '/a', true));               // copy over a folder that holds the source
  fails(() => ix.move('/a/b', '/a', true));               // move over a folder that holds the source
  fails(() => ix.move('/a/b/f.txt', '/a', true));
  assert.ok(ix.get('/a/b/f.txt') && ix.get('/x.txt'), 'sources are intact');
  assert.deepStrictEqual(ix.stats(), { files: 2, dirs: 2, bytes: 4 });
  ix.move('/a/b/f.txt', '/a/g.txt', false); ix.copy('/a', '/c', false);
  assert.deepStrictEqual(ix.stats(), { files: 3, dirs: 4, bytes: 7 }, 'stats cache follows changes');
  clearTimeout(ix._saveTimer);
  console.log('OK: move/copy never delete their own source');

  // ---------- background index save: never overlaps, and an older write never replaces a newer file ----------
  const ix2 = new IndexStore(path.join(tmp, 'ix2.json'));
  ix2.mkdir('/one');
  const pGravar = ix2._gravarDepois();
  ix2.mkdir('/two'); clearTimeout(ix2._saveTimer);
  ix2._gravarDepois(); // asked during the write: runs once more at the end
  await pGravar;
  assert.ok(JSON.parse(fs.readFileSync(ix2.file, 'utf8')).nodes.some((n) => n.path === '/two'), 'the last change reached the disk');
  ix2.mkdir('/three'); clearTimeout(ix2._saveTimer);
  const pVelha = ix2._gravarDepois();
  ix2.mkdir('/four'); ix2.saveNow(); // synchronous save of a newer version while the background one runs
  await pVelha;
  assert.ok(JSON.parse(fs.readFileSync(ix2.file, 'utf8')).nodes.some((n) => n.path === '/four'), 'the newer synchronous save wins');
  console.log('OK: background index save');

  // ---------- deletes are batched into few Telegram calls ----------
  const { DriveServer } = require('../src/webdav');
  const chamadas = [];
  const ix3 = new IndexStore(path.join(tmp, 'ix3.json'));
  const srv = new DriveServer({ index: ix3, storage: { deleteMessages: async (ids) => chamadas.push(ids) }, log: () => {} });
  for (let i = 1; i <= 150; i++) ix3.putFile(`/f${i}`, { size: 1, parts: [{ msgId: i, size: 1 }] });
  ix3.putFile('/copy', { size: 1, parts: [{ msgId: 150, size: 1 }] }); // message 150 is still used by a copy
  for (let i = 1; i <= 150; i++) srv._deleteOrphans(ix3.remove(`/f${i}`));
  await srv.aguardarOrfas();
  clearTimeout(ix3._saveTimer); clearTimeout(ix2._saveTimer);
  assert.strictEqual(chamadas.length, 1, 'one batch');
  assert.strictEqual(chamadas[0].length, 149, 'every orphan except the shared message');
  assert.ok(!chamadas[0].includes(150));
  console.log('OK: deletes are batched and shared messages are kept');

  // ---------- quick index check: the pinned message answers "nothing changed" without a search ----------
  let buscas = 0;
  tg.client.invoke = async () => ({ fullChat: { pinnedMsgId: 42 } });
  tg.client.getMessages = async () => { buscas++; return []; };
  assert.deepStrictEqual(await tg.findLatestIndex(42, { rapido: true }), { msgId: 42, igual: true });
  assert.strictEqual(buscas, 0, 'no search when the pin is the known backup');
  await tg.findLatestIndex(41, { rapido: true });
  assert.ok(buscas >= 1, 'a different pin falls back to the search');
  console.log('OK: quick index check through the pinned message');

  // ---------- updates ----------
  const { Atualizador, compararVersoes } = require('../src/updater');
  assert.ok(compararVersoes('v0.11.1', '0.11.0') > 0 && compararVersoes('0.10.9', '0.11.0') < 0 && compararVersoes('v1.0.0', '1.0.0') === 0);
  assert.ok(compararVersoes('0.12.0', '0.9.9') > 0, 'numeric, not alphabetical');
  // portable: only looks at the latest release
  const resposta = (status, corpo) => async () => ({ status, ok: status < 400, json: async () => corpo });
  let port = new Atualizador({ versao: '0.11.0', portatil: true, buscar: resposta(200, { tag_name: 'v0.12.0', html_url: 'https://github.com/Hashem6060/TeleDisk/releases/tag/v0.12.0' }) });
  let inf = await port.verificar();
  assert.strictEqual(inf.estado, 'disponivel'); assert.strictEqual(inf.nova, '0.12.0');
  port = new Atualizador({ versao: '0.11.0', portatil: true, buscar: resposta(200, { tag_name: 'v0.11.0' }) });
  assert.strictEqual((await port.verificar()).estado, 'atual');
  port = new Atualizador({ versao: '0.11.0', portatil: true, buscar: resposta(404, {}) });
  assert.strictEqual((await port.verificar()).estado, 'atual', 'no release yet is not an error');
  port = new Atualizador({ versao: '0.11.0', portatil: true, buscar: async () => { throw new Error('offline'); } });
  inf = await port.verificar();
  assert.strictEqual(inf.estado, 'erro'); assert.strictEqual(inf.erro, 'offline');
  // installed: download in the background, then "Restart and update"
  const { EventEmitter } = require('events');
  const au = new EventEmitter();
  let instalou = null;
  au.checkForUpdates = async () => { au.emit('update-available', { version: '0.12.0' }); au.emit('download-progress', { percent: 50 }); };
  au.quitAndInstall = (silencioso, reabrir) => { instalou = [silencioso, reabrir]; };
  const inst = new Atualizador({ versao: '0.11.0', portatil: false, autoUpdater: au });
  inst._prepararAutoUpdater();
  assert.strictEqual(au.autoDownload, true); assert.strictEqual(au.autoInstallOnAppQuit, true);
  inf = await inst.verificar();
  assert.strictEqual(inf.estado, 'baixando'); assert.strictEqual(inf.progresso, 50);
  assert.throws(() => inst.instalarAgora(), /No update is ready/);
  au.emit('update-downloaded', { version: '0.12.0' });
  assert.strictEqual(inst.info().estado, 'pronto');
  au.emit('error', new Error('later network error'));
  assert.strictEqual(inst.info().estado, 'pronto', 'an error after the download does not lose the ready update');
  inst.instalarAgora();
  assert.deepStrictEqual(instalou, [true, true], 'silent install, then TeleDisk starts again');
  console.log('OK: updates (installed and portable)');

  // ---------- the user's own API key (public downloads ship without one) ----------
  const salvos = [];
  const engK = new Engine({ dataDir: fs.mkdtempSync(path.join(os.tmpdir(), 'tdkey-')), rclonePath: 'x', config: {}, saveConfig: (c) => salvos.push({ ...c }) });
  assert.throws(() => engK.salvarChaveApi('abc', '0123456789abcdef0123456789abcdef'), /api_id/);
  assert.throws(() => engK.salvarChaveApi('1234567', 'not-a-hash'), /api_hash/);
  engK.salvarChaveApi(' 1234567 ', '0123456789ABCDEF0123456789ABCDEF');
  assert.deepStrictEqual(engK._api(), { apiId: '1234567', apiHash: '0123456789abcdef0123456789abcdef' }, 'trimmed and lower-cased');
  assert.strictEqual(salvos.at(-1).apiHash, '0123456789abcdef0123456789abcdef', 'saved to the config (main encrypts apiHash)');
  assert.ok(engK.state().apiPropria && engK.state().hasApi);
  engK.status = 'conectado';
  assert.throws(() => engK.salvarChaveApi('7654321', '0123456789abcdef0123456789abcdef'), /Sign out first/);
  clearTimeout(engK._emitT);
  console.log('OK: the user enters their own API key');
})().catch((e) => { console.error('FAILED:', e); process.exit(1); });
