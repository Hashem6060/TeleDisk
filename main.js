'use strict';
const { app, BrowserWindow, ipcMain, Tray, Menu, shell, safeStorage, nativeImage, dialog } = require('electron');
const path = require('path');
const fs = require('fs');
const crypto = require('crypto');
const { Engine } = require('./src/engine');
const { spawn } = require('child_process');
const { winfspInstalled } = require('./src/mount');
const { Atualizador } = require('./src/updater');

const REPO_URL = 'https://github.com/Hashem6060/TeleDisk';

if (!app.requestSingleInstanceLock()) { app.quit(); process.exit(0); }

// Portable version: keeps everything next to the .exe
const portableDir = process.env.PORTABLE_EXECUTABLE_DIR;
const dataDir = portableDir ? path.join(portableDir, 'TeleDisk-data') : path.join(app.getPath('userData'), 'data');
fs.mkdirSync(dataDir, { recursive: true });
const configFile = path.join(dataDir, 'config.json');
const rclonePath = app.isPackaged ? path.join(process.resourcesPath, 'vendor', 'rclone.exe') : path.join(__dirname, 'vendor', 'rclone.exe');
const iconPath = path.join(__dirname, 'assets', 'icon.ico');
const winfspMsi = app.isPackaged ? path.join(process.resourcesPath, 'vendor', 'winfsp.msi') : path.join(__dirname, 'vendor', 'winfsp.msi');

// ---------- Config with encrypted secrets (safeStorage / Windows DPAPI) ----------
// Failure-proof saved login:
//  - secrets are encrypted by Windows (DPAPI: only this user on this PC can open them);
//  - if DPAPI is unavailable, they are encrypted with a local key (AES-256-GCM) instead of plain text;
//  - if decryption fails once, the original value is kept in the file (the login is not lost);
//  - a backup copy (config.json.bak) is used if config.json gets corrupted (e.g. power loss).
const SECRET_KEYS = ['apiHash', 'session', 'chaveCifra'];
const naoLidos = {}; // secrets that could not be decrypted: preserved as they were
// Log file (data\app.log): helps diagnose problems without a console.
// Lines are buffered and written in the background (one write per batch, not a blocking write per line).
const logFile = path.join(dataDir, 'app.log');
let logFila = [], logGravando = false;
function writeLog(line) {
  logFila.push(line + '\r\n');
  if (!logGravando) { logGravando = true; setTimeout(gravarLog, 200); }
}
async function gravarLog() {
  try {
    while (logFila.length) {
      const txt = logFila.join(''); logFila = [];
      try { if ((await fs.promises.stat(logFile)).size > 1024 * 1024) await fs.promises.rename(logFile, logFile + '.1'); } catch {}
      try { await fs.promises.appendFile(logFile, txt); } catch {}
    }
  } finally { logGravando = false; }
}
/** Writes what is still buffered right away (on exit and on a crash). */
function gravarLogAgora() {
  if (!logFila.length) return;
  try { fs.appendFileSync(logFile, logFila.join('')); } catch {}
  logFila = [];
}
process.on('exit', gravarLogAgora);
// A background task failing (e.g. a Telegram update loop timing out) must be logged, not pop up a crash dialog.
process.on('unhandledRejection', (e) => writeLog(`Unhandled rejection: ${(e && e.stack) || e}`));
process.on('uncaughtException', (e) => { writeLog(`Uncaught exception: ${(e && e.stack) || e}`); gravarLogAgora(); });

let encOk = false; // safeStorage availability, resolved once at startup (the sync check is deprecated)

function chaveLocal() {
  const p = path.join(dataDir, 'chave-local.bin');
  try { const k = fs.readFileSync(p); if (k.length === 32) return k; } catch {}
  const k = crypto.randomBytes(32);
  fs.writeFileSync(p, k);
  return k;
}
function cifrarSegredo(v) {
  if (encOk) return safeStorage.encryptString(v).toString('base64');
  const iv = crypto.randomBytes(12), c = crypto.createCipheriv('aes-256-gcm', chaveLocal(), iv);
  const d = Buffer.concat([c.update(v, 'utf8'), c.final()]);
  return 'l1:' + Buffer.concat([iv, c.getAuthTag(), d]).toString('base64');
}
function decifrarSegredo(enc) {
  if (enc.startsWith('l1:')) {
    const b = Buffer.from(enc.slice(3), 'base64');
    const d = crypto.createDecipheriv('aes-256-gcm', chaveLocal(), b.subarray(0, 12));
    d.setAuthTag(b.subarray(12, 28));
    return Buffer.concat([d.update(b.subarray(28)), d.final()]).toString('utf8');
  }
  return safeStorage.decryptString(Buffer.from(enc, 'base64'));
}

function lerArquivoConfig() {
  for (const f of [configFile, configFile + '.bak']) {
    try { const j = JSON.parse(fs.readFileSync(f, 'utf8')); if (f !== configFile) writeLog('config.json unreadable: using the backup copy'); return j; }
    catch (e) { if (e.code !== 'ENOENT') writeLog(`${path.basename(f)} unreadable: ${e.message}`); }
  }
  return {};
}

function loadConfig() {
  const raw = lerArquivoConfig();
  const cfg = { ...raw };
  writeLog(`--- Starting v${app.getVersion()} (${app.isPackaged ? 'installed' : 'dev'}) data=${dataDir} encryption=${encOk}`);
  for (const k of SECRET_KEYS) {
    if (raw[k + 'Enc']) {
      try { cfg[k] = decifrarSegredo(raw[k + 'Enc']); writeLog(`${k}: read (${cfg[k].length})`); }
      catch (e) { cfg[k] = ''; naoLidos[k] = raw[k + 'Enc']; writeLog(`${k}: could NOT decrypt (kept in the file): ${e.message}`); }
      delete cfg[k + 'Enc'];
    } else if (raw[k]) writeLog(`${k}: plain text (will be encrypted)`);
  }
  return cfg;
}
function saveConfig(cfg) {
  const out = { ...cfg };
  for (const k of SECRET_KEYS) {
    if (out[k]) { out[k + 'Enc'] = cifrarSegredo(out[k]); delete naoLidos[k]; }
    else if (naoLidos[k]) out[k + 'Enc'] = naoLidos[k]; // do not delete what could not be read
    delete out[k];
  }
  const txt = JSON.stringify(out, null, 2);
  const tmp = configFile + '.tmp';
  fs.writeFileSync(tmp, txt);
  fs.renameSync(tmp, configFile);
  try { fs.writeFileSync(configFile + '.bak', txt); } catch {}
}

let win = null;
let tray = null;
let engine = null;
let quitting = false;
let atualizador = null; // automatic updates (packaged app only)
let config = {};

// When the window goes to the tray it is closed for real (its renderer process and memory are freed) and
// rebuilt when opened again; the drive lives in this process and keeps working. While it is closed nothing is sent.
// The log (80 lines) is only sent when it changed; the renderer keeps the previous one otherwise.
let logEnviado = null;
function send(ch, data) {
  if (!win || win.isDestroyed()) return;
  if (ch === 'estado' && data) {
    if (data.logVer === logEnviado) { data = { ...data }; delete data.log; }
    else logEnviado = data.logVer;
  }
  win.webContents.send(ch, data);
}

function mostrarJanela() {
  if (!win || win.isDestroyed()) createWindow();
  else { if (win.isMinimized()) win.restore(); win.show(); }
  win.focus();
}

function createWindow() {
  logEnviado = null; // a new page has no log yet
  win = new BrowserWindow({
    width: 1040, height: 700, minWidth: 760, minHeight: 540,
    backgroundColor: '#000000',
    title: 'TeleDisk',
    icon: iconPath,
    autoHideMenuBar: true,
    webPreferences: { preload: path.join(__dirname, 'preload.js'), contextIsolation: true, nodeIntegration: false, sandbox: true },
  });
  win.loadFile(path.join(__dirname, 'renderer', 'index.html'));
  win.webContents.setWindowOpenHandler(({ url }) => { if (/^https:\/\//.test(url)) shell.openExternal(url); return { action: 'deny' }; });
  win.webContents.on('will-navigate', (e) => e.preventDefault());
  if (process.env.TELEDISK_SHOT && !app.isPackaged) { // test hook: saves a screenshot of the window and quits
    win.webContents.on('did-finish-load', () => setTimeout(async () => {
      fs.writeFileSync(process.env.TELEDISK_SHOT, (await win.webContents.capturePage()).toPNG());
      quitting = true; app.exit(0);
    }, 2500));
  }
  const w = win;
  w.on('closed', () => { if (win === w) win = null; });
  win.on('close', () => {
    if (quitting) return;
    if (!config.trayHintShown && tray) {
      tray.displayBalloon({ title: 'TeleDisk', content: 'Still running in the system tray. Your drive stays mounted.', iconType: 'info' });
      config.trayHintShown = true; saveConfig(config);
    }
  });
}

let trayAssin = null;
function updateTray(state) {
  if (!tray) return;
  const m = state && state.mounted;
  const up = state && state.atualizacao;
  const pronta = up && up.estado === 'pronto' ? up.nova : null;
  const assin = `${m ? m.letter : ''}|${state && state.status}|${pronta}`;
  if (assin === trayAssin) return; // the menu only changes with the drive or the connection, not with every update
  trayAssin = assin;
  tray.setToolTip(m ? `TeleDisk — drive ${m.letter}: mounted` : 'TeleDisk');
  tray.setContextMenu(Menu.buildFromTemplate([
    { label: 'Open TeleDisk', click: mostrarJanela },
    ...(pronta ? [{ label: `Restart and update to ${pronta}`, click: () => instalarAtualizacao().catch(() => {}) }] : []),
    m ? { label: `Open drive ${m.letter}:`, click: () => shell.openPath(`${m.letter}:\\`) } : { label: 'Mount drive', enabled: state && state.status === 'conectado', click: () => doMount() },
    m ? { label: 'Unmount', click: () => engine.unmount() } : { type: 'separator' },
    { type: 'separator' },
    { label: 'Quit', click: () => quitApp() },
  ]));
}

// ---------- WinFsp (bundled with the app): without it the drive is limited to 50 MB files ----------
let instalandoWinfsp = null;
function instalarWinfsp() {
  if (winfspInstalled()) return Promise.resolve(true);
  if (!fs.existsSync(winfspMsi)) return Promise.resolve(false);
  if (instalandoWinfsp) return instalandoWinfsp;
  engine.log('Installing WinFsp (the drive component). Please confirm the Windows permission prompt...');
  instalandoWinfsp = new Promise((resolve) => {
    const p = spawn(path.join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'msiexec.exe'), ['/i', winfspMsi, '/passive', '/norestart'], { windowsHide: false });
    p.on('error', () => resolve(-1));
    p.on('exit', (code) => resolve(code));
  }).then((code) => {
    const ok = winfspInstalled();
    engine.log(ok ? 'WinFsp installed: the drive has no file size limit.' : `WinFsp was not installed (code ${code}). The drive will work in limited mode.`);
    instalandoWinfsp = null;
    engine._wf = null;
    engine._emit();
    return ok;
  });
  return instalandoWinfsp;
}

async function doMount(letter) {
  if (engine.mounter.letter) return engine.state();
  // first mount without WinFsp: installs it automatically (once; after that only via the button)
  if (!winfspInstalled() && !config.winfspPerguntado) {
    config.winfspPerguntado = true; saveConfig(config);
    await instalarWinfsp();
  }
  try { return await engine.mount(letter); }
  catch (e) { engine.log('Mount error:', e.message); throw e; }
  finally { engine._wf = null; } // WinFsp may have just been installed
}

/** If files are uploading, asks before stopping the app. Returns false if the user chose to wait. */
async function podeParar(botao) {
  const busy = engine && engine.server && [...engine.server.active.values()].some((a) => a.type === 'enviando' || a.type === 'recebendo');
  if (!busy) return true;
  const opts = { type: 'warning', buttons: ['Wait', botao], defaultId: 0, cancelId: 0, title: 'Upload in progress', message: 'Files are being uploaded to Telegram right now. If you quit, those copies are interrupted and Windows will say they did not finish. Just copy them again later.' };
  const r = await (win && !win.isDestroyed() ? dialog.showMessageBox(win, opts) : dialog.showMessageBox(opts));
  return r.response !== 0;
}

async function quitApp() {
  if (!(await podeParar('Quit anyway'))) return;
  quitting = true;
  try { await engine.shutdown(); } catch {}
  app.quit();
}

/** "Restart and update": closes the drive cleanly, then runs the downloaded installer and starts the new version. */
async function instalarAtualizacao() {
  if (!atualizador || atualizador.info().estado !== 'pronto') throw new Error('No update is ready to install.');
  if (!(await podeParar('Update anyway'))) return false;
  quitting = true;
  try { await engine.shutdown(); } catch {}
  atualizador.instalarAgora();
  return true;
}

app.whenReady().then(async () => {
  app.setAppUserModelId('io.github.hashem6060.teledisk');
  encOk = await safeStorage.isAsyncEncryptionAvailable();
  config = loadConfig();
  engine = new Engine({
    dataDir, rclonePath, config,
    saveConfig: (c) => { config = c; saveConfig(c); },
    log: (line) => { console.log(line); writeLog(line); },
    onState: (s) => { send('estado', s); updateTray(s); },
  });
  // after any login (QR, phone or reconnect) the drive is mounted automatically
  engine.versaoApp = app.getVersion();
  // updates: the installed app updates itself; the portable one shows a download link
  if (app.isPackaged || process.env.TELEDISK_UPDATER_DEV) {
    atualizador = new Atualizador({ versao: app.getVersion(), portatil: !!portableDir, log: (...a) => writeLog(a.join(' ')), onChange: () => engine._emit() });
    engine.infoAtualizacao = () => atualizador.info();
    atualizador.iniciar();
  }
  engine.onLoggedIn = () => { if (config.autoMount !== false) doMount().then(() => engine.refreshLetters()).catch(() => {}); };
  if (!process.argv.includes('--hidden')) createWindow(); // started with Windows: only the tray icon, no window yet
  tray = new Tray(nativeImage.createFromPath(iconPath));
  tray.on('click', mostrarJanela);
  updateTray(engine.state());
  engine.refreshLetters();

  // reconnects on its own and mounts if configured
  try {
    await engine.resume();
  } catch (e) { engine.log('Could not reconnect:', e.message); }
  engine.refreshLetters();
});

app.on('second-instance', () => mostrarJanela());
// closing the window sends the app to the tray: it must not quit when no window is left
app.on('window-all-closed', () => {});
app.on('before-quit', (e) => { if (!quitting) { e.preventDefault(); quitApp(); } });

// ---------- IPC (invoke only; the renderer has no Node access) ----------
const wrap = (fn) => async (_e, ...args) => {
  try { return { ok: true, data: await fn(...args) }; }
  catch (e) { const m = traduz(e); if (engine) engine.log('Error:', m); return { ok: false, error: m }; }
};
function traduz(e) {
  const m = e.errorMessage || e.message || String(e);
  // GramJS FloodWaitError: errorMessage is just 'FLOOD', the wait is in e.seconds
  if (m === 'FLOOD' || /FLOOD_WAIT/.test(m)) {
    const s = Number(e.seconds) || 0;
    const quando = s >= 3600 ? `about ${Math.ceil(s / 3600)} hour(s)` : s >= 60 ? `about ${Math.ceil(s / 60)} minute(s)` : s > 0 ? `${s} seconds` : 'a few minutes';
    return `Too many attempts: Telegram blocked new tries for ${quando}. Wait, then try again.`;
  }
  const map = {
    PHONE_NUMBER_INVALID: 'Invalid phone number. Include the country code, e.g. +1 555 000 0000',
    PHONE_CODE_INVALID: 'Wrong code.',
    PHONE_CODE_EXPIRED: 'The code expired. Request a new one.',
    PASSWORD_HASH_INVALID: 'Wrong two-step verification password.',
    API_ID_INVALID: 'Telegram rejected this API key (api_id / api_hash). Check both values at my.telegram.org > API development tools and enter them again.',
    FLOOD_WAIT: 'Too many attempts. Wait a few minutes.',
    PHONE_NUMBER_BANNED: 'Telegram has banned this number.',
  };
  for (const k of Object.keys(map)) if (m.includes(k)) return map[k];
  return m;
}

ipcMain.handle('estado', wrap(async () => engine.state()));
ipcMain.handle('enviarCodigo', wrap((phone) => engine.sendCode(phone)));
ipcMain.handle('entrar', wrap((code) => engine.signIn(code)));
ipcMain.handle('senha', wrap((pw) => engine.checkPassword(pw)));
ipcMain.handle('qrIniciar', wrap(() => { engine.startQr().catch((e) => send('erro', traduz(e))); return true; }));
ipcMain.handle('qrCancelar', wrap(() => engine.cancelQr()));
ipcMain.handle('pararReconexao', wrap(() => engine.pararReconexao()));
ipcMain.handle('voltarLogin', wrap(() => engine.voltarLogin()));
ipcMain.handle('limparPrevias', wrap(() => engine.limparPrevias()));
ipcMain.handle('montar', wrap((letter) => doMount(letter)));
ipcMain.handle('desmontar', wrap(() => engine.unmount()));
ipcMain.handle('instalarWinfsp', wrap(async () => {
  const ok = await instalarWinfsp();
  if (!ok) throw new Error('WinFsp was not installed. Try again and click "Yes" when Windows asks for permission.');
  // it was in limited mode: remount in full mode
  if (engine.mounter.letter && engine.mounter.mode !== 'rclone') { const L = engine.mounter.letter; await engine.unmount(); await doMount(L); }
  return true;
}));
ipcMain.handle('abrirUnidade', wrap(() => { if (engine.mounter.letter) shell.openPath(`${engine.mounter.letter}:\\`); }));
ipcMain.handle('letras', wrap(() => engine.refreshLetters()));
ipcMain.handle('backup', wrap(() => engine.backupNow()));
ipcMain.handle('conversas', wrap(() => engine.listarConversas()));
ipcMain.handle('salvarSync', wrap((o) => engine.salvarSync(o)));
ipcMain.handle('sincronizar', wrap(() => { engine.sincronizar().catch((e) => send('erro', traduz(e))); return true; }));
ipcMain.handle('buscarMudancas', wrap(() => engine.buscarMudancas()));
ipcMain.handle('reativarPasta', wrap((k) => engine.reativarPasta(k)));
ipcMain.handle('sair', wrap(async () => { await engine.logout(); }));
ipcMain.handle('abrirLink', wrap((which) => shell.openExternal(REPO_URL)));
ipcMain.handle('salvarChaveApi', wrap((id, hash) => engine.salvarChaveApi(id, hash)));
ipcMain.handle('abrirDados', wrap(() => shell.openPath(dataDir)));
ipcMain.handle('atualizacaoVerificar', wrap(() => (atualizador ? atualizador.verificar() : null)));
ipcMain.handle('atualizacaoInstalar', wrap(() => instalarAtualizacao()));
ipcMain.handle('abrirTelegramApi', wrap(() => shell.openExternal('https://my.telegram.org/apps')));
ipcMain.handle('atualizacaoAbrir', wrap(() => {
  const url = atualizador && atualizador.info().url;
  if (url && url.startsWith('https://github.com/')) shell.openExternal(url); // only the project's GitHub page
}));
ipcMain.handle('opcoes', wrap(() => ({
  autoMount: config.autoMount !== false,
  autoStart: app.getLoginItemSettings().openAtLogin,
  cacheSizeGB: config.cacheSizeGB || 10,
  miniaturas: config.miniaturas !== false,
  modoEnvio: config.modoEnvio === 'cache' ? 'cache' : 'direto',
  cachePreviasMB: engine._limitePrevias(),
  pastaCache: engine._pastaCache(),
  pastaCachePadrao: !config.pastaCache,
  portable: !!portableDir,
})));
ipcMain.handle('salvarOpcoes', wrap(async (o) => {
  if ('autoMount' in o) config.autoMount = !!o.autoMount;
  if ('cacheSizeGB' in o) engine.setCacheSize(o.cacheSizeGB);
  if ('miniaturas' in o) engine.setMiniaturas(o.miniaturas);
  if ('autoStart' in o) app.setLoginItemSettings({ openAtLogin: !!o.autoStart, path: process.env.PORTABLE_EXECUTABLE_FILE || process.execPath, args: ['--hidden'] });
  saveConfig(config);
  const remontar = engine.setOpcoesCache({ modoEnvio: o.modoEnvio, cachePreviasMB: o.cachePreviasMB, pastaCache: o.pastaCache });
  if (remontar) {
    const ocupado = engine.server && [...engine.server.active.values()].some((a) => a.type === 'enviando');
    if (ocupado) return { remontar: 'depois' };
    const L = engine.mounter.letter;
    await engine.unmount();
    await doMount(L);
    return { remontar: 'feito' };
  }
  return true;
}));
ipcMain.handle('escolherPastaCache', wrap(async () => {
  const r = await dialog.showOpenDialog(win, { title: 'TeleDisk cache folder', properties: ['openDirectory', 'createDirectory'], defaultPath: engine._pastaCache() });
  if (r.canceled || !r.filePaths[0]) return null;
  const p = r.filePaths[0];
  if (engine.mounter.letter && p.toUpperCase().startsWith(engine.mounter.letter + ':')) throw new Error('The cache cannot be inside the TeleDisk drive itself.');
  return path.join(p, 'TeleDisk-cache');
}));
ipcMain.handle('cifraLigar', wrap((senha) => engine.ligarCifra(senha)));
ipcMain.handle('cifraDesligar', wrap(() => engine.desligarCifra()));
ipcMain.handle('cifraDesbloquear', wrap((senha) => engine.desbloquearCifra(senha)));
ipcMain.handle('cifraTrocar', wrap((atual, nova) => engine.trocarSenhaCifra(atual, nova)));
