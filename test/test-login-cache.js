'use strict';
// Saved login (reconnecting without internet / ended session) and the loading cache (previews).
const assert = require('assert');
const os = require('os');
const path = require('path');
const fs = require('fs');
const { Engine } = require('../src/engine');
const { TelegramStorage } = require('../src/telegram');

const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'tdlogin-'));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

(async () => {
  // ---------- saved login ----------
  const salvo = { session: 'SAVED-SESSION', apiId: '1', apiHash: 'a'.repeat(32) };
  let gravado = null;
  const e = new Engine({ dataDir: path.join(tmp, 'd1'), rclonePath: 'x', config: { ...salvo }, saveConfig: (c) => { gravado = { ...c }; } });
  assert.strictEqual(e.state().status, 'reconectando', 'starts already reconnecting (does not show the QR)');
  let falhas = 2, entrou = false;
  e._newClient = function () { this.tg = { connect: async () => { if (falhas-- > 0) throw new Error('no internet'); }, sessaoValida: async () => true, disconnect: () => {} }; };
  e._afterLogin = async function () { entrou = true; this.status = 'conectado'; };
  const qr = e.startQr(); // the screen tries to generate a QR while reconnecting: it must be ignored
  assert.strictEqual(await qr, undefined);
  const t0 = Date.now();
  assert.strictEqual(await e.resume(), true);
  assert.ok(entrou && e.status === 'conectado');
  assert.ok(Date.now() - t0 > 10000, 'tried again after failing');
  assert.strictEqual(e.config.session, 'SAVED-SESSION', 'login is still saved');
  console.log('OK: without internet at startup, it reconnects by itself with the saved login');

  const e2 = new Engine({ dataDir: path.join(tmp, 'd2'), rclonePath: 'x', config: { ...salvo }, saveConfig: (c) => { gravado = { ...c }; } });
  e2._newClient = function () { this.tg = { connect: async () => {}, sessaoValida: async () => false, disconnect: () => {} }; };
  assert.strictEqual(await e2.resume(), false);
  assert.strictEqual(e2.status, 'desconectado');
  assert.strictEqual(gravado.session, '', 'session ended on Telegram: asks for login again');
  console.log('OK: a session ended by Telegram asks for login again');

  const e3 = new Engine({ dataDir: path.join(tmp, 'd3'), rclonePath: 'x', config: { ...salvo } });
  e3._newClient = function () { this.tg = { connect: async () => { throw new Error('no internet'); }, disconnect: () => {} }; };
  const pr = e3.resume();
  await sleep(300);
  e3.pararReconexao();
  assert.strictEqual(await pr, false);
  assert.strictEqual(e3.status, 'desconectado', '"Sign in with another account" works');
  console.log('OK: you can switch accounts while reconnecting');

  // ---------- loading cache ----------
  const dir = path.join(tmp, 'previews');
  const mk = () => new TelegramStorage({ apiId: 1, apiHash: 'a'.repeat(32), session: '', cacheDir: dir });
  const MB = 1024 * 1024;
  let baixados = [];
  const falso = (tg) => { tg._getChunk = async (part, o) => { baixados.push(o); return Buffer.alloc(Math.min(MB, part.size - o), o / MB + 1); }; tg._aquecerMensagens = async () => {}; return tg; };
  const video = { path: '/v/movie.mp4', parts: [{ msgId: 5, size: 5 * MB + 10, chat: { type: 'channel', id: '9', hash: '1' } }] };
  const ler = async (tg, pt, s, e) => { const out = []; for await (const b of tg.readRange(pt, s, e)) out.push(b); return Buffer.concat(out); };

  const tg1 = falso(mk());
  tg1.preaquecer([video, { path: '/v/a.txt', parts: [{ msgId: 6, size: 100 }] }]);
  for (let i = 0; i < 50 && (tg1._trabalhando || tg1._filaPrev.length); i++) await sleep(20);
  await sleep(100);
  assert.deepStrictEqual(baixados.sort((a, b) => a - b), [0, 5 * MB], 'opening the folder downloads the start and end of the video (not the txt)');

  const tg2 = falso(mk()); // after restarting the app
  baixados = [];
  const inicio = await ler(tg2, video.parts[0], 0, 1000);
  assert.strictEqual(inicio.length, 1001);
  assert.strictEqual(inicio[0], 1);
  const fim = await ler(tg2, video.parts[0], 5 * MB, 5 * MB + 9);
  assert.strictEqual(fim.length, 10);
  assert.deepStrictEqual(baixados, [], 'start and end came from the disk cache, without downloading');
  await ler(tg2, video.parts[0], 2 * MB, 2 * MB + 5);
  assert.deepStrictEqual(baixados, [2 * MB], 'the middle of the file is downloaded normally');
  assert.ok(tg2.previas.info().arquivos >= 2);
  await tg2.previas.limpar();
  assert.strictEqual(tg2.previas.info().arquivos, 0);
  console.log('OK: loading cache (previews) on disk');

  fs.rmSync(tmp, { recursive: true, force: true });
  console.log('ALL OK');
  process.exit(0);
})().catch((e) => { console.error('FAILED:', e); process.exit(1); });
