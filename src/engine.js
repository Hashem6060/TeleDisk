'use strict';
// Wires everything together: Telegram + index + local server + drive mount.
const path = require('path');
const fs = require('fs');
const crypto = require('crypto');
const { IndexStore } = require('./index-store');
const { TelegramStorage } = require('./telegram');
const { DriveServer } = require('./webdav');
const { Mounter, winfspInstalled, freeLetters, limparCacheAntigo } = require('./mount');
const { readApiKey } = require('./api-key');
const { importarConversas, mesclarIndices } = require('./sync');
const { Pastas } = require('./pastas');
const { Miniaturas } = require('./miniaturas');
const cifra = require('./cifra');

// The country code is required: "+1 555 000 0000" or "001 555 000 0000".
function normalizaTelefone(p) {
  const s = String(p || '').trim();
  const erro = new Error('Incomplete number. Start with + and the country code, e.g. +1 555 000 0000');
  if (!s.startsWith('+') && !s.startsWith('00')) throw erro;
  let d = s.replace(/[^0-9]/g, '');
  if (s.startsWith('00')) d = d.slice(2);
  if (d.length < 8 || d.length > 15) throw erro;
  return '+' + d;
}

/** Rejects with 'timed out' if p takes longer than ms (and does not leave the timer running). */
const comTempo = (p, ms) => { let t; return Promise.race([p, new Promise((_, rej) => { t = setTimeout(() => rej(new Error('timed out')), ms); })]).finally(() => clearTimeout(t)); };

class Engine {
  /**
   * @param {object} o
   * @param {string} o.dataDir  data folder (index, cache, temp files)
   * @param {string} o.rclonePath
   * @param {(cfg:object)=>void} o.saveConfig  persists the config (secrets are encrypted by main)
   * @param {object} o.config   config atual {apiId, apiHash, session, channel, letter, cacheSizeGB, lastBackupMsgId}
   */
  constructor({ dataDir, rclonePath, config, saveConfig, log, onState }) {
    this.dataDir = dataDir;
    this.config = config || {};
    this.saveConfig = saveConfig || (() => {});
    this.logLines = [];
    this.log = (...a) => {
      const line = `[${new Date().toLocaleTimeString('en-GB')}] ` + a.map((x) => (typeof x === 'string' ? x : JSON.stringify(x))).join(' ');
      this.logLines.push(line); if (this.logLines.length > 300) this.logLines.shift();
      this.logVer = (this.logVer || 0) + 1;
      if (log) log(line);
      this._emit();
    };
    this.onState = onState || (() => {});
    this.tg = null;
    this.index = new IndexStore(path.join(dataDir, 'index.json'));
    this.server = null;
    this.mounter = new Mounter({ rclonePath, cacheDir: path.join(this._pastaCache(), 'cache'), log: this.log });
    this.mounter.onUnexpectedExit = () => { this.miniaturas.parar(); this.log('The drive was unmounted unexpectedly.'); this._emit(); };
    this.miniaturas = new Miniaturas({ dir: dataDir, index: this.index, letra: () => (this.mounter.mode === 'rclone' ? this.mounter.letter : null), log: this.log, onChange: () => this._emit() });
    this.user = null;
    // status values: reconectando | desconectado | aguardando-qr | aguardando-codigo | aguardando-senha | conectado | montado
    // (reconnecting | disconnected | waiting for QR | waiting for code | waiting for password | connected | mounted)
    this.status = this.config.session && this._api() ? 'reconectando' : 'desconectado';
    this._backupTimer = null;
    this._backingUp = false;
    this.index.onChange = () => { this._scheduleBackup(); this._emit(); };
    this.pastas = new Pastas(this);
  }

  /** Where the caches live (default: the data folder; the user can pick another drive in Settings). */
  _pastaCache() { return this.config.pastaCache || this.dataDir; }
  _limitePrevias() { const mb = this.config.cachePreviasMB; return mb === undefined || mb === null ? 1024 : Math.max(0, Number(mb) || 0); }

  /** WinFsp check, cached for 30 s (state() runs many times a second during transfers). */
  _winfsp() {
    const agora = Date.now();
    if (!this._wf || agora - this._wf.at > 30000) this._wf = { ok: winfspInstalled(), at: agora };
    return this._wf.ok;
  }

  async refreshLetters() { this._letters = await freeLetters(this.mounter.letter); this._emit(); return this._letters; }

  _emit() { clearTimeout(this._emitT); this._emitT = setTimeout(() => this.onState(this.state()), 100); }

  state() {
    const s = this.index.stats();
    return {
      status: this.status,
      semRede: !!this._semRede,
      user: this.user,
      hasApi: !!this._api(),
      apiPropria: !!(this.config.apiId && this.config.apiHash),
      phone: this._phone || '',
      qr: this.qr,
      dicaSenha: this.status === 'aguardando-senha' ? this.dicaSenha || '' : '',
      channel: this.config.channel ? { title: this.config.channel.title } : null,
      mounted: this.mounter.letter ? { letter: this.mounter.letter, mode: this.mounter.mode } : null,
      letter: this.config.letter || 'T',
      cacheSizeGB: this.config.cacheSizeGB || 10,
      modoEnvio: this.config.modoEnvio === 'cache' ? 'cache' : 'direto',
      pastaCache: this._pastaCache(),
      cachePreviasMB: this._limitePrevias(),
      cifra: this._cifraInfo(),
      freeLetters: this._letters || [],
      winfsp: this._winfsp(),
      rclone: this.mounter.hasRclone(),
      stats: s,
      activity: this._atividadeVisivel(),
      log: this.logLines.slice(-80),
      logVer: this.logVer || 0,
      atualizacao: this.infoAtualizacao ? this.infoAtualizacao() : null,
      versao: this.versaoApp || null,
      dataDir: this.dataDir,
      sync: this._syncInfo(),
      previas: this.tg && this.tg.previas ? this.tg.previas.info() : null,
      miniaturas: { ...this.miniaturas.info(), ligado: this.config.miniaturas !== false },
    };
  }

  /**
   * Transfers shown on screen. Small reads (Windows building icons/thumbnails and the preloader)
   * are hidden: only real downloads show up (a copy, opening a large file).
   */
  _atividadeVisivel() {
    if (!this.server) return [];
    const mini = this.miniaturas.atual ? this.miniaturas.atual.split('/').pop() : null;
    return [...this.server.active.values()].filter((a) => a.type !== 'baixando' || (a.name !== mini && a.done >= 8 * 1024 * 1024));
  }

  _newClient(session) {
    if (this.tg) this.tg.disconnect();
    const k = this._api();
    if (!k) throw new Error('Telegram API key not configured.');
    const lim = this._limitePrevias();
    this.tg = new TelegramStorage({ apiId: k.apiId, apiHash: k.apiHash, session: session === undefined ? this.config.session : session, log: this.log, cacheDir: lim > 0 ? path.join(this._pastaCache(), 'previews') : null });
    if (this.tg.previas) this.tg.previas.limite = lim * 1024 * 1024;
    this._carregarChave();
  }

  // ---------- Optional file encryption ----------
  _carregarChave() {
    if (!this.tg) return;
    this.tg.chave = null;
    if (!this.config.chaveCifra) return;
    try {
      const k = Buffer.from(this.config.chaveCifra, 'base64');
      const cofre = this.index.meta.cifra;
      if (k.length === 32 && (!cofre || !cofre.id || cofre.id === cifra.idChave(k))) this.tg.chave = k;
    } catch {}
  }

  _cifraInfo() {
    const cofre = this.index.meta.cifra;
    const temChave = !!(this.tg && this.tg.chave);
    return { ligado: !!this.config.cifrar && temChave, existe: !!cofre, desbloqueada: temChave, precisaSenha: !!cofre && !temChave };
  }

  _guardarChave(k) {
    this.config.chaveCifra = k.toString('base64');
    if (this.tg) this.tg.chave = k;
  }

  /** Turns on encryption for the next uploads. The first time it creates the key; afterwards it only checks the password. */
  async ligarCifra(senha) {
    if (!this.tg) throw new Error('Connect to Telegram first.');
    await this.buscarMudancas().catch(() => {}); // another PC may have already created the key
    let k;
    if (this.index.meta.cifra && this.tg.chave && !senha) k = this.tg.chave; // already unlocked on this PC
    else if (this.index.meta.cifra) k = cifra.abrirCofre(this.index.meta.cifra, senha);
    else {
      const r = cifra.criarCofre(senha);
      k = r.chave;
      this.index.meta.cifra = r.cofre;
      this.index.changed();
      this.log('Encryption key created. Keep the password: without it nobody can open the encrypted files.');
    }
    this._guardarChave(k);
    this.config.cifrar = true;
    this.saveConfig(this.config);
    this.log('Encryption on: the next files uploaded will be encrypted.');
    this._emit();
    return this._cifraInfo();
  }

  desligarCifra() {
    this.config.cifrar = false;
    this.saveConfig(this.config);
    this.log('Encryption off for future uploads (files that are already encrypted still open).');
    this._emit();
    return this._cifraInfo();
  }

  /** Another computer: enter the password to open the encrypted files. */
  desbloquearCifra(senha) {
    if (!this.index.meta.cifra) throw new Error('No encrypted files in this account.');
    this._guardarChave(cifra.abrirCofre(this.index.meta.cifra, senha));
    this.saveConfig(this.config);
    this.log('Encryption password accepted: encrypted files now open on this computer.');
    this._emit();
    return this._cifraInfo();
  }

  trocarSenhaCifra(atual, nova) {
    if (!this.index.meta.cifra) throw new Error('Encryption has not been turned on yet.');
    const k = cifra.abrirCofre(this.index.meta.cifra, atual);
    this.index.meta.cifra = cifra.embrulhar(k, nova);
    this.index.changed();
    this._guardarChave(k);
    this.saveConfig(this.config);
    this.log('Encryption password changed.');
    this._emit();
    return this._cifraInfo();
  }

  /**
   * The user's own Telegram app key (entered on the first start; public downloads ship without one).
   * Only while signed out: the saved login belongs to the key it was made with.
   */
  salvarChaveApi(apiId, apiHash) {
    const id = String(apiId || '').trim(), hash = String(apiHash || '').trim().toLowerCase();
    if (!/^\d{3,12}$/.test(id)) throw new Error('The api_id is a number (usually 5 to 10 digits). Copy it from my.telegram.org > API development tools.');
    if (!/^[a-f0-9]{32}$/.test(hash)) throw new Error('The api_hash has 32 characters (0-9 and a-f). Copy it from my.telegram.org > API development tools.');
    if (!['desconectado', 'aguardando-qr'].includes(this.status)) throw new Error('Sign out first to change the API key.');
    this.cancelQr();
    if (this.tg) { this.tg.disconnect(); this.tg = null; }
    this.config.apiId = id; this.config.apiHash = hash;
    this.saveConfig(this.config);
    this.log(`Telegram API key saved (api_id ${id}).`);
    this._emit();
    return true;
  }

  /** A key set in the config (the user's own) takes priority; otherwise one bundled in a private build (build/set-api-key.js). */
  _api() {
    if (this.config.apiId && this.config.apiHash) return { apiId: this.config.apiId, apiHash: this.config.apiHash };
    return readApiKey();
  }

  // ---------- QR code login ----------
  async startQr() {
    if (this._qrCancel) return; // already running
    if (this.status === 'reconectando') return; // still signing in with the saved login
    const cancel = { cancelled: false };
    this._qrCancel = cancel;
    try {
      this._newClient('');
      await this.tg.connect();
      this.status = 'aguardando-qr';
      this._emit();
      const r = await this.tg.qrLogin(async (url, expires) => {
        if (cancel.cancelled) return;
        // qrcode is loaded only when the login screen needs it
        const dataUrl = await require('qrcode').toDataURL(url, { margin: 1, width: 320, color: { dark: '#000000', light: '#ffffff' } });
        this.qr = { dataUrl, expires };
        this._emit();
      }, cancel);
      this.qr = null;
      if (r.needPassword) { await this._pedirSenha(); return r; }
      await this._afterLogin();
      return r;
    } catch (e) {
      this.qr = null;
      if (e.cancelled) return { cancelled: true };
      if (this.status === 'aguardando-qr') this.status = 'desconectado';
      this._emit();
      throw e;
    } finally {
      if (this._qrCancel === cancel) this._qrCancel = null;
    }
  }

  cancelQr() {
    const c = this._qrCancel;
    if (!c) return;
    c.cancelled = true;
    if (c.wake) c.wake();
    this._qrCancel = null;
    this.qr = null;
    if (this.status === 'aguardando-qr') this.status = 'desconectado';
    this._emit();
  }

  /**
   * On app start: signs in with the saved login. Without internet (the PC just booted) it retries by itself
   * until it works. It only asks for a login again if Telegram says the session was terminated.
   */
  async resume() {
    if (!this._api() || !this.config.session) { this.log(`No saved login (key: ${this._api() ? 'ok' : 'missing'}, session: ${this.config.session ? 'ok' : 'empty'}). Showing the login screen.`); this.status = 'desconectado'; this._emit(); return false; }
    this.log('Signing in with the saved login...');
    this.status = 'reconectando';
    this._emit();
    for (let t = 0; this.status === 'reconectando'; t++) {
      try {
        this._newClient();
        await comTempo(this.tg.connect(), 25000);
        const r = await comTempo(this.tg.sessaoValida(), 25000);
        if (r === false) {
          this.log('Telegram ended this session (removed under Devices?). Sign in again.');
          this.config.session = ''; this.saveConfig(this.config);
          this.status = 'desconectado'; this._emit();
          return false;
        }
        if (this.status !== 'reconectando') return false;
        await this._afterLogin();
        return true;
      } catch (e) {
        if (this.status !== 'reconectando') return false;
        const seg = Math.min(5 * (t + 1), 30);
        this._semRede = true;
        this.log(`No connection to Telegram (${e.errorMessage || e.message}). Retrying in ${seg}s...`);
        this._emit();
        await new Promise((res) => { this._acordar = res; setTimeout(res, seg * 1000); });
      } finally { this._semRede = this.status === 'reconectando' && this._semRede; }
    }
    return false;
  }

  /** "Sign in with another account" while reconnecting. */
  pararReconexao() {
    if (this.status !== 'reconectando') return;
    this.status = 'desconectado';
    if (this._acordar) this._acordar();
    if (this.tg) this.tg.disconnect();
    this._emit();
  }

  async sendCode(phone) {
    phone = normalizaTelefone(phone);
    this.cancelQr();
    this._newClient('');
    await this.tg.connect();
    const r = await this.tg.sendCode(phone);
    this.status = 'aguardando-codigo';
    this.log('Code sent to', phone, r.viaApp ? '(in the Telegram app)' : '(by SMS)');
    this._emit();
    return r;
  }

  async signIn(code) {
    const r = await this.tg.signIn(code);
    if (r.needPassword) { await this._pedirSenha(); return r; }
    await this._afterLogin();
    return r;
  }

  /** Shows the password step, with the hint the user set in Telegram (if any). */
  async _pedirSenha() {
    this.dicaSenha = '';
    try { this.dicaSenha = String(await comTempo(this.tg.passwordHint(), 15000)).slice(0, 200); } catch {}
    this.status = 'aguardando-senha';
    this._emit();
  }

  /** Back from the code or password step to the start of the login. */
  voltarLogin() {
    if (!['aguardando-codigo', 'aguardando-senha'].includes(this.status)) return;
    this.status = 'desconectado';
    this.dicaSenha = '';
    if (this.tg) this.tg.disconnect();
    this._emit();
  }

  async checkPassword(pw) {
    await this.tg.checkPassword(pw);
    await this._afterLogin();
    return { ok: true };
  }

  async _afterLogin() {
    this.qr = null;
    this.config.session = this.tg.sessionString();
    // with a timeout: if Telegram does not respond (e.g. the app was force-closed a moment ago), try again
    this.user = await comTempo(this.tg.me(), 30000);
    this.log('Connected as', this.user.name || this.user.phone);
    const ch = await comTempo(this.tg.ensureChannel(this.config.channel), 60000);
    if (ch.created) this.log('Private channel created:', ch.title);
    else this.log('Using channel:', ch.title || this.config.channel?.title);
    this.config.channel = { id: ch.id, hash: ch.hash, title: ch.title || this.config.channel?.title || 'TeleDisk' };
    this.saveConfig(this.config);
    await this._loadIndex(ch.created);
    this._carregarChave();
    if (this.index.meta.cifra && !this.tg.chave) this.log('This account has encrypted files: enter the password in Settings > Encryption to open them on this computer.');
    this.status = 'conectado';
    await this._startServer();
    this._iniciarTimers();
    this._emit();
    if (this.onLoggedIn) this.onLoggedIn();
  }

  async _loadIndex(fresh) {
    const hasLocal = this.index.load();
    if (fresh) { if (!hasLocal) this.index.saveNow(); return; }
    try {
      const remoto = await this.tg.findLatestIndex(hasLocal ? this.config.lastBackupMsgId : null);
      if (remoto && !remoto.igual) {
        if (!hasLocal) {
          this.index.fromJSON(remoto.data);
          this.index.saveNow();
          this._gravarBase(remoto.data);
          this.config.lastBackupMsgId = remoto.msgId;
          this.saveConfig(this.config);
          this.log(`Index restored from Telegram (${this.index.stats().files} files).`);
        } else this._aplicarRemoto(remoto);
      }
    } catch (e) { this.log('Could not read the index from the channel:', e.message); }
    this.log(`Index: ${this.index.stats().files} files, ${this.index.stats().dirs} folders.`);
  }

  // ---------- Multiple computers: the index in the channel is merged with the local one ----------
  _arqBase() { return path.join(this.dataDir, 'index-base.json'); }
  _lerBase() { try { return JSON.parse(fs.readFileSync(this._arqBase(), 'utf8')); } catch { return null; } }
  _gravarBase(json) { try { fs.writeFileSync(this._arqBase(), JSON.stringify(json)); } catch {} }

  /** Merges the index another computer saved in the channel with this computer's. */
  _aplicarRemoto(remoto) {
    const { json, igualAoRemoto } = mesclarIndices(this._lerBase(), this.index.toJSON(), remoto.data);
    const antes = this.index.stats().files;
    this.index.fromJSON(json);
    this.index.saveNow();
    this._gravarBase(remoto.data);
    this.config.lastBackupMsgId = remoto.msgId;
    this.saveConfig(this.config);
    if (!igualAoRemoto) this.index.changed(); // uploads the merged version
    this._carregarChave();
    const depois = this.index.stats().files;
    this.log(`Changes from another computer applied (${depois - antes >= 0 ? '+' : ''}${depois - antes} files).`);
    this._emit();
  }

  _serial(fn) {
    const r = (this._fila || Promise.resolve()).then(fn, fn);
    this._fila = r.catch(() => {});
    return r;
  }

  /** Looks in the channel for a newer index saved by another computer. */
  buscarMudancas() {
    return this._serial(async () => {
      if (!this.tg || !this.tg.peer) return false;
      // every minute: the quick check (pinned message); a full search every 5 minutes in case a pin failed
      const completa = !this._buscaCompleta || Date.now() - this._buscaCompleta > 5 * 60 * 1000;
      const remoto = await this.tg.findLatestIndex(this.config.lastBackupMsgId, { rapido: !completa });
      if (completa) this._buscaCompleta = Date.now();
      this._ultimaBusca = Date.now();
      if (!remoto || remoto.igual) { this._emit(); return false; }
      this._aplicarRemoto(remoto);
      return true;
    });
  }

  // ---------- Sync with Telegram chats ----------
  _syncInfo() {
    const sy = this.index.meta.sync || {};
    const chats = Object.values(sy.chats || {});
    return {
      rodando: !!this._sync, progresso: this._syncProg || null, ultimo: sy.ultimo || null,
      marcadas: chats.filter((c) => c.on).length, auto: this.config.syncAuto !== false, ultimaBusca: this._ultimaBusca || null,
      modo: this.config.syncModo === 'horario' ? 'horario' : 'intervalo', intervaloMin: this._intervaloSync(), horario: this.config.syncHorario || '03:00',
      proxima: this._proximaSync(),
      pastas: this.pastas.lista(),
    };
  }

  async listarConversas() {
    if (!this.tg) throw new Error('Connect to Telegram first.');
    const pastaIds = new Set(Object.values(this.index.meta.pastas || {}).map((e) => String(e.ref.id)));
    const lista = (await this.tg.listarConversas()).filter((c) => !(c.ref.type === 'channel' && (pastaIds.has(String(c.ref.id)) || (c.kind === 'canal' && c.criador && c.privado))));
    const salvas = this.index.meta.sync?.chats;
    for (const c of lista) {
      const s = salvas?.[c.key];
      c.on = s ? !!s.on : (!salvas && (c.kind === 'salvas' || c.criador)); // first time: Saved Messages + what is yours
      c.jaSincronizada = !!(s && s.lastId);
    }
    return lista;
  }

  _intervaloSync() { return Math.max(5, Math.min(24 * 60, Number(this.config.syncIntervaloMin) || 15)); }

  /** When the next automatic sync will run (ms), or null if it is off. */
  _proximaSync() {
    if (this.config.syncAuto === false) return null;
    const ultimo = this._ultimaAuto || this.index.meta.sync?.ultimo || 0;
    if (this.config.syncModo === 'horario') {
      const [h, m] = String(this.config.syncHorario || '03:00').split(':').map(Number);
      const hoje = new Date(); hoje.setHours(h || 0, m || 0, 0, 0);
      let alvo = hoje.getTime();
      if (ultimo >= alvo || Date.now() - alvo > 6 * 3600 * 1000) alvo += 24 * 3600 * 1000; // already done today (or very late: tomorrow)
      return alvo;
    }
    return Math.max(ultimo + this._intervaloSync() * 60 * 1000, this._inicioTimers ? this._inicioTimers + 20 * 1000 : 0);
  }

  salvarSync({ conversas, auto, modo, intervaloMin, horario }) {
    if (modo !== undefined) this.config.syncModo = modo === 'horario' ? 'horario' : 'intervalo';
    if (intervaloMin !== undefined) this.config.syncIntervaloMin = Math.max(5, Math.min(24 * 60, Number(intervaloMin) || 15));
    if (horario !== undefined && /^\d{1,2}:\d{2}$/.test(String(horario))) this.config.syncHorario = String(horario).padStart(5, '0');
    if (modo !== undefined || intervaloMin !== undefined || horario !== undefined) this.saveConfig(this.config);
    const meta = this.index.meta;
    meta.sync = meta.sync || {};
    meta.sync.chats = meta.sync.chats || {};
    for (const c of conversas || []) {
      const old = meta.sync.chats[c.key];
      if (old && !!old.on === !!c.on && old.title === c.title) continue;
      if (!old && !c.on) continue;
      meta.sync.chats[c.key] = { ...(old || {}), key: c.key, title: c.title, kind: c.kind, ref: c.ref, on: !!c.on, at: Date.now() };
    }
    if (auto !== undefined) { this.config.syncAuto = !!auto; this.saveConfig(this.config); }
    this.index.changed();
    return this._syncInfo();
  }

  /** Brings the new files from the selected chats into the drive. */
  sincronizar() {
    if (this._sync) return this._sync;
    this._sync = (async () => {
      try {
        await this.buscarMudancas().catch((e) => this.log('Could not check for changes:', e.message));
        await this.cicloPastas(true).catch((e) => this.log('Folders:', e.errorMessage || e.message));
        const chats = Object.values(this.index.meta.sync?.chats || {}).filter((c) => c.on);
        if (!chats.length) { this.index.meta.sync = this.index.meta.sync || {}; this.index.meta.sync.ultimo = Date.now(); this.index.changed(); return 0; }
        this.log(`Syncing ${chats.length} chat(s)...`);
        this._emit();
        const n = await importarConversas(this.tg, this.index, chats, {
          log: this.log,
          progresso: (pr) => { this._syncProg = pr; this._emit(); },
          cancelado: () => this._parando,
        });
        this.index.meta.sync.ultimo = Date.now();
        this.index.changed();
        this.log(`Sync finished: ${n} new file(s) in the drive (Telegram folder).`);
        return n;
      } catch (e) {
        this.log('Sync failed:', e.errorMessage || e.message);
        throw e;
      } finally { this._sync = null; this._syncProg = null; this._emit(); }
    })();
    return this._sync;
  }

  _iniciarTimers() {
    this._pararTimers();
    this._parando = false;
    this._tBusca = setInterval(() => { if (!this._sync) this.buscarMudancas().catch((e) => this.log('Checking for changes failed:', e.message)); }, 60 * 1000);
    // automatic sync: every X minutes or once a day at a set time (Sync > Schedule)
    this._inicioTimers = Date.now();
    const auto = () => {
      const prox = this._proximaSync();
      if (prox === null || Date.now() < prox || this._sync || !this._syncInfo().marcadas) return;
      this._ultimaAuto = Date.now();
      this.sincronizar().catch(() => {});
    };
    this._tSync = setInterval(auto, 30 * 1000);
    this._tSync1 = setTimeout(auto, 21 * 1000);
    const pastas = () => { if (!this._sync) this.cicloPastas(false).catch((e) => this.log('Folders:', e.errorMessage || e.message)); };
    this._tPastas = setInterval(pastas, 2 * 60 * 1000);
    this._tPastas1 = setTimeout(pastas, 10 * 1000);
  }

  /** Folders = channels: creates channels for new folders, detects new channels, brings in what arrived in the channels. */
  cicloPastas(completo) {
    return this._serial(async () => {
      if (!this.tg || !this.tg.peer) return;
      const meta = this.index.meta;
      if (!meta.pastasMigradas) { // older versions: folders that already existed also get a channel
        for (const n of this.index.list('/')) if (n.type === 'dir') { const t = this.pastas.topo(n.path); if (t) this.pastas.pendentes.add(t); }
        meta.pastasMigradas = true;
        this.index.changed();
      }
      await this.pastas.processarPendentes();
      await this.pastas.detectar();
      await this.pastas.importar();
      if (completo) await this.pastas.verificarApagados();
      this._emit();
    });
  }

  reativarPasta(chave) {
    const e = this.pastas.reativar(chave);
    this.log(`Folder ${e.path} is back in the drive (channel "${e.title}").`);
    this.cicloPastas(false).catch(() => {});
    return this._syncInfo();
  }

  /** Deletes from Telegram the messages no file uses anymore (only in TeleDisk's own channels). */
  async apagarOrfas(partes) { if (this.server && partes && partes.length) await this.server._deleteOrphans(partes); }

  _pararTimers() {
    this._parando = true;
    clearInterval(this._tBusca); clearInterval(this._tSync); clearTimeout(this._tSync1); clearInterval(this._tPastas); clearTimeout(this._tPastas1);
  }

  async _startServer() {
    if (this.server) return;
    this.token = crypto.randomBytes(24).toString('hex');
    const pa = this.pastas;
    this.server = new DriveServer({
      index: this.index, storage: this.tg, token: this.token, log: this.log, onActivity: () => this._emit(),
      ganchos: { chaveCifra: () => (this.config.cifrar && this.tg && this.tg.chave) || null, podeAbrirCifrado: () => !!(this.tg && this.tg.chave), canalPara: (p) => pa.canalPara(p), aoCriarPasta: (p) => pa.aoCriarPasta(p), aoMover: (a, b, c) => pa.aoMover(a, b, c), antesDeApagar: (p) => pa.antesDeApagar(p), aoListar: (arqs) => { if (this.tg) this.tg.preaquecer(arqs); this.miniaturas.priorizar(arqs); } },
    });
    await this.server.listen(0);
    this.log('Local server ready on port', this.server.port);
  }

  async mount(letter) {
    if (!this.server) throw new Error('Connect to Telegram first.');
    if (this.mounter.letter) return this.state();
    if (letter) { this.config.letter = letter; this.saveConfig(this.config); }
    else {
      // automatic: uses the saved letter (default T) or the first free one from the end
      const livres = await freeLetters();
      const pref = this.config.letter || 'T';
      if (!livres.includes(pref) && livres.length) { this.config.letter = livres.includes('T') ? 'T' : livres[livres.length - 1]; this.saveConfig(this.config); }
    }
    const r = await this.mounter.mount({ letter: this.config.letter || 'T', port: this.server.port, token: this.token, label: 'TeleDisk', cacheSizeGB: this.config.cacheSizeGB, comCache: this.config.modoEnvio === 'cache' });
    this.status = 'montado';
    if (r.mode === 'rclone' && this.config.miniaturas !== false) this.miniaturas.iniciar();
    this._limparDisco(r.mode === 'rclone' && this.config.modoEnvio === 'cache');
    this.log(`Drive ${r.letter}: mounted (${r.mode === 'rclone' ? 'full mode' : 'native mode'}).`);
    this._emit();
    return this.state();
  }

  /** Frees space: old rclone caches and temp files from previous versions. */
  async _limparDisco(emUso) {
    try {
      // in cache mode, the folder of the current mount is the newest: keep only that one
      let manter = null;
      if (emUso) {
        const d = path.join(this.mounter.cacheDir, 'vfs');
        const ps = await fs.promises.readdir(d).catch(() => []);
        let maior = 0;
        for (const p of ps) { const st = await fs.promises.stat(path.join(d, p)).catch(() => null); if (st && st.mtimeMs > maior) { maior = st.mtimeMs; manter = p; } }
      }
      const dirs = new Set([path.join(this.mounter.cacheDir), path.join(this.dataDir, 'cache')]);
      let total = { apagados: 0, bytes: 0, mantidas: 0 };
      for (const d of dirs) { const r = await limparCacheAntigo(d, manter); total.apagados += r.apagados; total.bytes += r.bytes; total.mantidas += r.mantidas; }
      if (total.apagados) this.log(`Disk space freed: ${(total.bytes / 1073741824).toFixed(1)} GB of old cache deleted.`);
      if (total.mantidas) this.log(`${total.mantidas} old cache folder(s) hold uploads that did not finish; kept on disk.`);
      await fs.promises.rm(path.join(this.dataDir, 'temp'), { recursive: true, force: true }).catch(() => {});
    } catch (e) { this.log('Could not clean the old cache:', e.message); }
  }

  async unmount() {
    this.miniaturas.parar();
    await this.mounter.unmount();
    if (this.status === 'montado') this.status = 'conectado';
    this.log('Drive unmounted.');
    this._emit();
  }

  async limparPrevias() {
    if (this.tg && this.tg.previas) await this.tg.previas.limpar();
    this.log('Loading cache cleared.');
    this._emit();
  }

  /** Turns the icon and thumbnail preloading on or off. */
  setMiniaturas(ligado) {
    this.config.miniaturas = !!ligado;
    this.saveConfig(this.config);
    if (!ligado) this.miniaturas.parar();
    else if (this.mounter.mode === 'rclone') this.miniaturas.iniciar(2000);
    this._emit();
  }

  setCacheSize(gb) {
    this.config.cacheSizeGB = Math.max(1, Math.min(500, Number(gb) || 10));
    this.saveConfig(this.config);
    this._emit();
  }

  /**
   * Cache/upload options. Returns true if the drive must be remounted for them to apply.
   * modoEnvio: 'direto' = direct (default, nothing on disk) | 'cache' = fast copy, stored on disk.
   */
  setOpcoesCache({ modoEnvio, cachePreviasMB, pastaCache }) {
    let remontar = false;
    if (modoEnvio !== undefined) {
      const m = modoEnvio === 'cache' ? 'cache' : 'direto';
      if ((this.config.modoEnvio === 'cache' ? 'cache' : 'direto') !== m) remontar = true;
      this.config.modoEnvio = m;
    }
    if (pastaCache !== undefined) {
      const nova = pastaCache ? String(pastaCache) : '';
      if ((this.config.pastaCache || '') !== nova) {
        if (nova) fs.mkdirSync(nova, { recursive: true });
        this.config.pastaCache = nova || undefined;
        this.mounter.cacheDir = path.join(this._pastaCache(), 'cache');
        if (this.tg && this.tg.previas) { this.tg.previas.limpar().catch(() => {}); }
        remontar = remontar || this.config.modoEnvio === 'cache';
        this._trocarPrevias = true;
      }
    }
    if (cachePreviasMB !== undefined) {
      this.config.cachePreviasMB = Math.max(0, Math.min(100 * 1024, Math.round(Number(cachePreviasMB) || 0)));
      this._trocarPrevias = true;
    }
    this.saveConfig(this.config);
    if (this._trocarPrevias && this.tg) {
      this._trocarPrevias = false;
      const { Previas } = require('./previas');
      const lim = this._limitePrevias();
      if (lim <= 0) { if (this.tg.previas) this.tg.previas.limpar().catch(() => {}); this.tg.previas = null; }
      else {
        const dir = path.join(this._pastaCache(), 'previews');
        if (!this.tg.previas || this.tg.previas.dir !== dir) this.tg.previas = new Previas(dir, lim * 1024 * 1024);
        else { this.tg.previas.limite = lim * 1024 * 1024; this.tg.previas.pronto.then(() => this.tg.previas.total > this.tg.previas.limite && this.tg.previas._enxugar()).catch(() => {}); }
      }
    }
    this._emit();
    return remontar && !!this.mounter.letter;
  }

  _scheduleBackup() {
    clearTimeout(this._backupTimer);
    this._backupTimer = setTimeout(() => this.backupNow().catch((e) => this.log('Index backup failed:', e.message)), 30000);
  }

  backupNow() {
    if (!this.tg || !this.tg.peer || this._backingUp) return Promise.resolve();
    this._backingUp = true;
    return this._serial(async () => {
      // before saving, merge whatever another computer has changed (so its work is not overwritten)
      try {
        const remoto = await this.tg.findLatestIndex(this.config.lastBackupMsgId);
        if (remoto && !remoto.igual) this._aplicarRemoto(remoto);
      } catch (e) { this.log('Could not check the index in the channel:', e.message); }
      const old = this.config.lastBackupMsgId;
      const json = this.index.toJSON();
      const id = await this.tg.backupIndex(json);
      // the pending timer only becomes redundant if nothing changed while the upload was running
      if (this.index.rev === json.rev) { clearTimeout(this._backupTimer); this._backupTimer = null; }
      this.config.lastBackupMsgId = id;
      this.saveConfig(this.config);
      this._gravarBase(json);
      if (old && old !== id) await this.tg.deleteMessages([old]).catch(() => {});
      this.log('Index saved to Telegram (rev', this.index.rev + ').');
    }).finally(() => { this._backingUp = false; });
  }

  async logout() {
    await this.shutdown();
    if (this.tg) { await this.tg.connect().catch(() => {}); await this.tg.logout(); await this.tg.disconnect(); }
    this.config.session = ''; this.config.channel = null; this.config.lastBackupMsgId = null; this.config.chaveCifra = ''; this.config.cifrar = false;
    if (this.tg) this.tg.chave = null;
    this.saveConfig(this.config);
    try { fs.rmSync(path.join(this.dataDir, 'index.json'), { force: true }); } catch {}
    try { fs.rmSync(this._arqBase(), { force: true }); } catch {}
    this.index._reset();
    this.user = null; this.status = 'desconectado';
    this._emit();
  }

  async shutdown() {
    this._pararTimers();
    this.miniaturas.parar();
    await this.mounter.unmount().catch(() => {});
    if (this.index.rev && this._backupTimer) { clearTimeout(this._backupTimer); this._backupTimer = null; await this.backupNow().catch(() => {}); }
    try { this.index.saveNow(); } catch {}
    if (this.server) { await this.server.aguardarOrfas().catch(() => {}); await this.server.close(); this.server = null; }
    if (this.status === 'montado') this.status = 'conectado';
  }
}

module.exports = { Engine, normalizaTelefone };
