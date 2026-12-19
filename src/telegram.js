'use strict';
// Telegram connection (MTProto via GramJS).
// Logs in with the user's account, uses a private channel as the "disk", uploads/reads in parts.
const bigInt = require('big-integer');
const { TelegramClient, Api } = require('telegram');
const { StringSession } = require('telegram/sessions');
const { computeCheck } = require('telegram/Password');
const { Previas } = require('./previas');
const { aplicarCTR, novoCifrador } = require('./cifra');
const zlib = require('zlib');
const { promisify } = require('util');
const gzip = promisify(zlib.gzip); // async: the main process also serves the drive, do not block it
const gunzip = promisify(zlib.gunzip);
const INDEX_MAX = 512 * 1024 * 1024; // an index backup never expands beyond this (guards against a corrupt or hostile file)
const APP_VERSION = require('../package.json').version;
const { retry } = require('./retry');
const { LruCache } = require('./lru');

const CHANNEL_TITLE = 'TeleDisk';
const CHANNEL_MARK = '#teledisk-v1';
const INDEX_FILE_NAME = 'teledisk-index.json.gz';
const LEGACY_INDEX_NAMES = ['teledisk-index.json']; // uncompressed backups from earlier versions
const MSG_CACHE_MAX = 2000;
const MSG_CACHE_TTL = 30 * 60 * 1000; // a cached message (and its file reference) is trusted this long

/** Cache key of a message: where it lives (TeleDisk's channel or a chat) + its id. */
const msgKey = (ref, id) => (ref ? `${ref.type}${ref.id || ''}` : 'tdc') + ':' + id;
const CHUNK = 1024 * 1024; // 1 MiB per request (the maximum of upload.GetFile)
const PARALLEL = 4;
const UP_PARTE = 512 * 1024;            // size of each uploaded piece (Telegram's maximum)
const UP_GRANDE = 10 * 1024 * 1024;     // above this, Telegram requires the "big file" upload
const UP_PARALELO = 6;                  // pieces uploaded at the same time

/** Where the resources (icons) of an .exe/.dll live: reads the PE header of the first chunk. */
function regiaoIconesPE(buf) {
  try {
    if (!buf || buf.length < 64 || buf.readUInt16LE(0) !== 0x5a4d) return null;
    const pe = buf.readUInt32LE(0x3c);
    if (pe + 24 > buf.length || buf.readUInt32LE(pe) !== 0x4550) return null;
    const nSec = buf.readUInt16LE(pe + 6), optTam = buf.readUInt16LE(pe + 20), opt = pe + 24;
    const magic = buf.readUInt16LE(opt);
    const dirs = opt + (magic === 0x20b ? 112 : 96);
    if (dirs + 24 > buf.length) return null;
    const rva = buf.readUInt32LE(dirs + 16), tam = buf.readUInt32LE(dirs + 20);
    if (!rva || !tam) return null;
    for (let i = 0, s = opt + optTam; i < nSec && s + 40 <= buf.length; i++, s += 40) {
      const va = buf.readUInt32LE(s + 12), vtam = Math.max(buf.readUInt32LE(s + 8), buf.readUInt32LE(s + 16));
      if (rva >= va && rva < va + vtam) return { inicio: rva - va + buf.readUInt32LE(s + 20), tam };
    }
  } catch {}
  return null;
}

class TelegramStorage {
  constructor({ apiId, apiHash, session, log, cacheDir }) {
    this.apiId = Number(apiId);
    this.apiHash = String(apiHash);
    this.log = log || (() => {});
    this.client = new TelegramClient(new StringSession(session || ''), this.apiId, this.apiHash, {
      connectionRetries: 10,
      autoReconnect: true,
      deviceModel: 'TeleDisk',
      appVersion: APP_VERSION,
      systemVersion: 'Windows',
    });
    this.client.setLogLevel('error');
    this.peer = null; // InputPeerChannel
    this._msgCache = new LruCache(MSG_CACHE_MAX); // key -> {msg, at}
    this._login = null;
    this.previas = cacheDir ? new Previas(cacheDir) : null;
    this._filaPrev = [];
    this._naFila = new Set();
    this._trabalhando = 0;
    this._regioes = new LruCache(5000); // key -> Set(offsets) of .exe icons (bounded: it used to grow forever)
    this.chave = null; // master key for encryption (Settings), when turned on/unlocked
  }

  sessionString() { return this.client.session.save(); }

  async connect() { await this.client.connect(); }

  /** true = logged in; false = session ended by Telegram; throws on network problems. */
  async sessaoValida() {
    try { await this.client.invoke(new Api.updates.GetState()); return true; }
    catch (e) {
      if (/AUTH_KEY_UNREGISTERED|AUTH_KEY_INVALID|SESSION_REVOKED|SESSION_EXPIRED|USER_DEACTIVATED|AUTH_KEY_DUPLICATED/.test(e.errorMessage || '')) return false;
      throw e;
    }
  }

  async isAuthorized() {
    try { return await this.client.checkAuthorization(); } catch { return false; }
  }

  async me() {
    const u = await this.client.getMe();
    return { id: String(u.id), name: [u.firstName, u.lastName].filter(Boolean).join(' '), username: u.username || '', phone: u.phone || '' };
  }

  // ---------- Step-by-step login (the UI asks for phone, code, 2FA password) ----------
  async sendCode(phone) {
    const r = await this.client.sendCode({ apiId: this.apiId, apiHash: this.apiHash }, phone);
    this._login = { phone, hash: r.phoneCodeHash };
    return { viaApp: r.isCodeViaApp };
  }

  async signIn(code) {
    if (!this._login) throw new Error('Request the code first');
    try {
      const r = await this.client.invoke(new Api.auth.SignIn({
        phoneNumber: this._login.phone, phoneCodeHash: this._login.hash, phoneCode: String(code).trim(),
      }));
      if (r instanceof Api.auth.AuthorizationSignUpRequired) throw new Error('This number has no Telegram account. Create the account in the Telegram app first.');
      return { needPassword: false };
    } catch (e) {
      if (e.errorMessage === 'SESSION_PASSWORD_NEEDED') return { needPassword: true };
      throw e;
    }
  }

  /**
   * QR code login (like Telegram Desktop). Calls onQr(url, expiresAt) for every new token.
   * Resolves {needPassword} when the user scans it; rejects if cancelled.
   */
  async qrLogin(onQr, cancel) {
    const creds = { apiId: this.apiId, apiHash: this.apiHash };
    let scanned = false;
    let wake = null;
    const handler = (u) => { if (u instanceof Api.UpdateLoginToken) { scanned = true; if (wake) wake(); } };
    this.client.addEventHandler(handler);
    const exportar = () => this.client.invoke(new Api.auth.ExportLoginToken({ apiId: creds.apiId, apiHash: creds.apiHash, exceptIds: [] }));
    const tratar = async (r) => {
      if (r instanceof Api.auth.LoginTokenMigrateTo) {
        await this.client._switchDC(r.dcId);
        r = await this.client.invoke(new Api.auth.ImportLoginToken({ token: r.token }));
      }
      if (r instanceof Api.auth.LoginTokenSuccess) return { done: true };
      return { done: false, token: r };
    };
    try {
      while (!cancel.cancelled) {
        let r;
        try { r = await exportar(); }
        catch (e) { if (e.errorMessage === 'SESSION_PASSWORD_NEEDED') return { needPassword: true }; throw e; }
        const t = await tratar(r);
        if (t.done) return { needPassword: false };
        const tok = t.token;
        const url = 'tg://login?token=' + Buffer.from(tok.token).toString('base64url');
        onQr(url, tok.expires * 1000);
        // wait for a scan, for expiry (renews) or for cancellation
        const ms = Math.max(5000, Math.min(tok.expires * 1000 - Date.now() - 2000, 30000));
        await new Promise((res) => { wake = res; cancel.wake = res; setTimeout(res, ms); });
        wake = null;
        if (scanned) {
          scanned = false;
          try {
            const t2 = await tratar(await exportar());
            if (t2.done) return { needPassword: false };
          } catch (e) { if (e.errorMessage === 'SESSION_PASSWORD_NEEDED') return { needPassword: true }; throw e; }
        }
      }
      throw Object.assign(new Error('QR login cancelled'), { cancelled: true });
    } finally {
      this.client.removeEventHandler(handler);
    }
  }

  /** The hint the user set for the two-step verification password ('' if none). */
  async passwordHint() {
    const pwd = await this.client.invoke(new Api.account.GetPassword());
    return pwd.hint || '';
  }

  async checkPassword(password) {
    const pwd = await this.client.invoke(new Api.account.GetPassword());
    const srp = await computeCheck(pwd, password);
    await this.client.invoke(new Api.auth.CheckPassword({ password: srp }));
    return true;
  }

  async logout() {
    try { await this.client.invoke(new Api.auth.LogOut()); } catch {}
  }

  // ---------- Private channel ----------
  /** Uses the saved channel, looks for an existing (marked) one, or creates a new one. */
  async ensureChannel(saved) {
    if (saved && saved.id && saved.hash) {
      this.peer = new Api.InputPeerChannel({ channelId: bigInt(saved.id), accessHash: bigInt(saved.hash) });
      try {
        await this.client.invoke(new Api.channels.GetChannels({ id: [new Api.InputChannel({ channelId: bigInt(saved.id), accessHash: bigInt(saved.hash) })] }));
        return { ...saved, created: false };
      } catch (e) { this.log('Saved channel is invalid, searching...', e.message); this.peer = null; }
    }
    // look in the dialogs for a channel created by the app
    for await (const d of this.client.iterDialogs({ limit: 500 })) {
      const ent = d.entity;
      if (ent instanceof Api.Channel && ent.creator && ent.title === CHANNEL_TITLE) {
        try {
          const full = await this.client.invoke(new Api.channels.GetFullChannel({ channel: ent }));
          if ((full.fullChat.about || '').includes(CHANNEL_MARK)) {
            this.peer = new Api.InputPeerChannel({ channelId: ent.id, accessHash: ent.accessHash });
            return { id: ent.id.toString(), hash: ent.accessHash.toString(), title: ent.title, created: false };
          }
        } catch {}
      }
    }
    const res = await this.client.invoke(new Api.channels.CreateChannel({
      title: CHANNEL_TITLE,
      about: `Storage for the TeleDisk drive. Do not delete the messages here. ${CHANNEL_MARK}`,
      broadcast: true,
    }));
    const ch = res.chats.find((c) => c instanceof Api.Channel);
    this.peer = new Api.InputPeerChannel({ channelId: ch.id, accessHash: ch.accessHash });
    return { id: ch.id.toString(), hash: ch.accessHash.toString(), title: ch.title, created: true };
  }

  // ---------- Upload ----------
  /**
   * Direct upload, no temp file: the bytes arriving from the drive are sent to Telegram on the fly
   * in 512 KB pieces. If 'tamanho' (size) is known nothing needs to be buffered; without it, up to 10 MB are held in memory.
   * Returns {escrever(buf), concluir(caption) -> {msgId, size, cx?}, cancelar()}   (write, finish, cancel).
   */
  novoEnvio({ nome, tamanho, ref, cifrar, onProgress }) {
    const tg = this;
    const fileId = bigInt.randBetween(bigInt(1), bigInt('9223372036854775807'));
    const cif = cifrar ? novoCifrador(cifrar) : null;
    const conhecido = Number.isFinite(tamanho) && tamanho >= 0;
    let grande = conhecido ? tamanho > UP_GRANDE : null; // null = not known yet
    const totalConhecido = conhecido ? Math.max(1, Math.ceil(tamanho / UP_PARTE)) : -1;
    let pend = [], pendTam = 0, idx = 0, recebido = 0, enviado = 0, erro = null, cancelado = false;
    const voando = new Set();
    const mandar = (i, bytes, total) => {
      const p = (async () => {
        await retry(async () => {
          const sender = await tg.client.getSender(tg.client.session.dcId);
          await sender.send(grande
            ? new Api.upload.SaveBigFilePart({ fileId, filePart: i, fileTotalParts: total, bytes })
            : new Api.upload.SaveFilePart({ fileId, filePart: i, bytes }));
        }, { tries: 9, check: () => { if (cancelado) throw new Error('Upload cancelled'); } });
        enviado += bytes.length;
        if (onProgress) onProgress(enviado);
      })();
      voando.add(p);
      p.catch((e) => { erro = erro || e; }).finally(() => voando.delete(p));
      return p;
    };
    const juntar = (n) => {
      const out = Buffer.allocUnsafe(n);
      let o = 0;
      while (o < n) {
        const b = pend[0], take = Math.min(b.length, n - o);
        b.copy(out, o, 0, take);
        o += take;
        if (take === b.length) pend.shift(); else pend[0] = b.subarray(take);
      }
      pendTam -= n;
      return out;
    };
    // sends the complete pieces; in "no size" mode the last one is always held back (it carries the total)
    const despejar = async (fim) => {
      const pronto = () => {
        if (grande === null || pendTam === 0) return false;
        if (conhecido) return pendTam >= UP_PARTE || fim;
        return pendTam > UP_PARTE; // no size: the last piece is left for concluir()
      };
      while (pronto()) {
        while (voando.size >= UP_PARALELO) await Promise.race(voando).catch(() => {});
        if (erro) throw erro;
        mandar(idx++, juntar(Math.min(UP_PARTE, pendTam)), totalConhecido);
      }
    };
    return {
      async escrever(buf) {
        if (erro) throw erro;
        if (!buf.length) return;
        if (cif) buf = cif.cifrar(buf);
        pend.push(buf); pendTam += buf.length; recebido += buf.length; // no copy: callers never reuse the buffers they hand over
        if (grande === null && recebido > UP_GRANDE) grande = true;
        await despejar(false);
      },
      async concluir(caption) {
        if (grande === null) grande = false;
        await despejar(true);
        if (!conhecido && pendTam > 0) { // last piece: the total is known now
          await Promise.all([...voando]).catch(() => {});
          if (erro) throw erro;
          const total = idx + 1;
          await mandar(idx++, juntar(pendTam), grande ? total : -1);
        }
        await Promise.all([...voando]).catch(() => {});
        if (erro) throw erro;
        if (conhecido && recebido !== tamanho) throw new Error(`Incomplete upload (${recebido} of ${tamanho} bytes)`);
        const partes = Math.max(idx, 1);
        if (!recebido) throw new Error('Empty files are not sent to Telegram');
        const arq = grande ? new Api.InputFileBig({ id: fileId, parts: partes, name: nome }) : new Api.InputFile({ id: fileId, parts: partes, name: nome, md5Checksum: '' });
        const ref2 = ref || null;
        // The pieces are already on Telegram's servers: if this last call fails (network, FLOOD_WAIT)
        // retry it instead of throwing away a multi-GB upload.
        const msg = await retry(() => tg.client.sendFile(ref2 ? tg._peerDe(ref2) : tg.peer, {
          file: arq, caption: (caption || '').slice(0, 1000), forceDocument: true,
          attributes: [new Api.DocumentAttributeFilename({ fileName: nome })],
        }), { tries: 6, check: () => { if (cancelado) throw new Error('Upload cancelled'); } });
        tg._msgCache.set(msgKey(ref2, msg.id), { msg, at: Date.now() });
        return cif ? { msgId: msg.id, size: recebido, cx: cif.iv } : { msgId: msg.id, size: recebido };
      },
      cancelar() { cancelado = true; },
      get recebido() { return recebido; },
    };
  }

  /** Decrypts (if the file was uploaded with encryption) a chunk read at byte 'offset'. */
  _abrir(part, offset, buf) {
    if (!part || typeof part !== 'object' || !part.cx) return buf;
    if (!this.chave) throw Object.assign(new Error('This file is encrypted. Enter the encryption password in Settings to open it.'), { code: 'EACCES' });
    return aplicarCTR(this.chave, part.cx, offset, buf);
  }

  async deleteMessages(ids, ref) {
    const list = [...new Set(ids)].filter((x) => Number.isInteger(x));
    if (ref && ref.type !== 'channel') return; // only deletes in TeleDisk's channels
    const canal = ref ? new Api.InputChannel({ channelId: bigInt(ref.id), accessHash: bigInt(ref.hash || 0) }) : this.peer;
    for (let i = 0; i < list.length; i += 100) {
      const slice = list.slice(i, i + 100);
      await this.client.invoke(new Api.channels.DeleteMessages({ channel: canal, id: slice }));
      slice.forEach((id) => this._msgCache.delete(msgKey(ref, id)));
    }
  }

  // ---------- Folders = private channels ----------
  async criarCanal(titulo) {
    const res = await this.client.invoke(new Api.channels.CreateChannel({
      title: String(titulo).slice(0, 128),
      about: 'Folder of the TeleDisk drive. What you upload here shows up in the folder on your computer. #teledisk-folder',
      broadcast: true,
    }));
    const ch = res.chats.find((c) => c instanceof Api.Channel);
    return { type: 'channel', id: ch.id.toString(), hash: ch.accessHash.toString() };
  }

  async renomearCanal(ref, titulo) {
    await this.client.invoke(new Api.channels.EditTitle({ channel: new Api.InputChannel({ channelId: bigInt(ref.id), accessHash: bigInt(ref.hash || 0) }), title: String(titulo).slice(0, 128) }));
  }

  /** Forwards messages (without re-uploading the file). Returns the new ids in the same order. */
  async encaminhar(deRef, ids, paraRef) {
    const r = await this.client.forwardMessages(this._peerDe(paraRef), { messages: ids, fromPeer: deRef ? this._peerDe(deRef) : this.peer, dropAuthor: true, silent: true });
    return ids.map((_, i) => (r[i] && r[i].id) || null);
  }

  /** For each id, true if the message still exists with a file. */
  async mensagensExistem(ref, ids) {
    const msgs = await this.client.getMessages(this._peerDe(ref), { ids });
    return ids.map((_, i) => !!(msgs[i] && msgs[i].media && !(msgs[i] instanceof Api.MessageEmpty)));
  }

  async canalExiste(ref) {
    try {
      const r = await this.client.invoke(new Api.channels.GetChannels({ id: [new Api.InputChannel({ channelId: bigInt(ref.id), accessHash: bigInt(ref.hash || 0) })] }));
      const c = r.chats && r.chats[0];
      return !!c && !(c instanceof Api.ChannelForbidden) && !c.left;
    } catch (e) {
      const m = e.errorMessage || '';
      if (/CHANNEL_INVALID|CHANNEL_PRIVATE|CHANNEL_PUBLIC_GROUP_NA/.test(m)) return false;
      return true; // network error: when in doubt, leave it alone
    }
  }

  /** Private channels (not groups) created by you, except TeleDisk's main channel. */
  async meusCanais() {
    const principal = this.peer && this.peer.channelId ? this.peer.channelId.toString() : null;
    const lista = [];
    for await (const d of this.client.iterDialogs({ limit: 2000 })) {
      const e = d.entity;
      if (!(e instanceof Api.Channel) || !e.broadcast || !e.creator || e.username || e.left) continue;
      if (e.id.toString() === principal) continue;
      lista.push({ id: e.id.toString(), hash: e.accessHash.toString(), title: e.title || 'Channel' });
    }
    return lista;
  }

  /** All messages with a file in a channel, with id > minId. Yields {msg, info}. */
  async *varrerCanal(ref, minId) {
    for await (const msg of this.client.iterMessages(this._peerDe(ref), { minId: minId || 0, waitTime: 1 })) {
      if (!msg || !msg.media) continue;
      yield { msg, info: infoMidia(msg) };
    }
  }

  // ---------- Reading ----------
  /** InputPeer of a chat (ref saved in the index) or TeleDisk's channel. */
  _peerDe(ref) {
    if (!ref) return this.peer;
    if (ref.type === 'self') return new Api.InputPeerSelf();
    if (ref.type === 'channel') return new Api.InputPeerChannel({ channelId: bigInt(ref.id), accessHash: bigInt(ref.hash || 0) });
    if (ref.type === 'chat') return new Api.InputPeerChat({ chatId: bigInt(ref.id) });
    if (ref.type === 'user') return new Api.InputPeerUser({ userId: bigInt(ref.id), accessHash: bigInt(ref.hash || 0) });
    throw new Error('Unknown chat');
  }

  /** Accepts the message number (TeleDisk's channel) or an index part {msgId, chat, thumb}. */
  async _message(part, fresh) {
    const ref = typeof part === 'object' ? part.chat : null;
    const msgId = typeof part === 'object' ? part.msgId : part;
    const ck = msgKey(ref, msgId);
    const c = this._msgCache.get(ck);
    if (!fresh && c && Date.now() - c.at < MSG_CACHE_TTL) return c.msg;
    const [msg] = await this.client.getMessages(this._peerDe(ref), { ids: [msgId] });
    if (!msg || !msg.media || !(msg.media.document || msg.media.photo)) {
      throw Object.assign(new Error(`Message ${msgId} not found (was it deleted on Telegram?)`), { code: 'ENOENT' });
    }
    this._msgCache.set(ck, { msg, at: Date.now() });
    return msg;
  }

  _localizacao(msg, part) {
    if (msg.media.document) {
      const doc = msg.media.document;
      return { dcId: doc.dcId, loc: new Api.InputDocumentFileLocation({ id: doc.id, accessHash: doc.accessHash, fileReference: doc.fileReference, thumbSize: '' }) };
    }
    const ph = msg.media.photo;
    const thumb = (typeof part === 'object' && part.thumb) || maiorFoto(ph).type;
    return { dcId: ph.dcId, loc: new Api.InputPhotoFileLocation({ id: ph.id, accessHash: ph.accessHash, fileReference: ph.fileReference, thumbSize: thumb }) };
  }

  async _getChunk(part, offset, state) {
    for (let attempt = 0; attempt < 5; attempt++) {
      try {
        const msg = await this._message(part, attempt > 0 && state.refRefresh);
        const { dcId: dcDoc, loc } = this._localizacao(msg, part);
        const dcId = state.dcId || dcDoc;
        const sender = await this.client.getSender(dcId);
        const r = await this.client.invokeWithSender(new Api.upload.GetFile({
          location: loc,
          offset: bigInt(offset),
          limit: CHUNK,
          precise: false,
          cdnSupported: false,
        }), sender);
        return Buffer.from(r.bytes);
      } catch (e) {
        const m = e.errorMessage || '';
        if (e.code === 'ENOENT') throw e;
        if (m.startsWith('FILE_REFERENCE')) { state.refRefresh = true; continue; }
        if (e.newDc || m.startsWith('FILE_MIGRATE')) { state.dcId = e.newDc; continue; }
        if (e.seconds) { await new Promise((r) => setTimeout(r, Math.min(e.seconds, 30) * 1000)); continue; }
        if (attempt < 4) { await new Promise((r) => setTimeout(r, 500 * (attempt + 1))); continue; }
        throw e;
      }
    }
    throw new Error('Failed to download chunk');
  }

  // ---------- Loading cache (previews) ----------
  _chavePrev(part) {
    const ref = typeof part === 'object' ? part.chat : null;
    const id = typeof part === 'object' ? part.msgId : part;
    return msgKey(ref, id) + (part && part.thumb ? ':' + part.thumb : '');
  }

  /** The first chunk of every file and the last one (if the size is known) are stored on disk. */
  _cacheavel(part, offset) {
    if (!this.previas) return false;
    if (offset === 0) return true;
    const size = typeof part === 'object' ? part.size : 0;
    if (size && offset === Math.floor((size - 1) / CHUNK) * CHUNK) return true;
    const r = this._regioes.get(this._chavePrev(part));
    return !!r && r.has(offset);
  }

  /** Chunks holding an .exe's icons (up to 6 MB), derived from the first chunk. */
  _anotarRegiao(part, buf0) {
    const r = regiaoIconesPE(buf0);
    if (!r) return [];
    const size = typeof part === 'object' ? part.size : 0;
    const offs = [];
    for (let o = Math.floor(r.inicio / CHUNK) * CHUNK; o < r.inicio + r.tam && offs.length < 6; o += CHUNK) {
      if (o > 0 && (!size || o < size)) offs.push(o);
    }
    if (offs.length) this._regioes.set(this._chavePrev(part), new Set(offs));
    return offs;
  }

  async _trecho(part, offset, state) {
    const anotar = (b) => { try { this._anotarRegiao(part, this._abrir(part, 0, b)); } catch {} };
    if (this.previas) { const b = await this.previas.ler(this._chavePrev(part), offset); if (b) { if (offset === 0) anotar(b); return b; } }
    const buf = await this._getChunk(part, offset, state);
    if (offset === 0 && this.previas) anotar(buf);
    if (this._cacheavel(part, offset)) this.previas.gravar(this._chavePrev(part), offset, buf).catch(() => {});
    return buf;
  }

  /**
   * When a folder is opened: fetches the message data in one go and downloads in the background the beginning
   * of the files Windows reads for thumbnails/properties (photos, videos, music, PDF, Office, .exe).
   */
  preaquecer(arquivos) {
    if (!this.previas) return;
    const RE = /\.(jpe?g|png|gif|webp|bmp|heic|tiff?|mp4|mkv|mov|avi|wmv|webm|m4v|3gp|mp3|m4a|flac|wav|ogg|opus|pdf|docx?|xlsx?|pptx?|exe|dll|epub|psd|zip|apk)$/i;
    const FIM = /\.(mp4|mov|m4v|3gp|mkv|webm|avi|pdf|docx|xlsx|pptx|epub|zip|apk)$/i; // index/table of contents at the end of the file
    const novos = [];
    for (const f of arquivos.slice(0, 300)) {
      if (!RE.test(f.path) || !f.parts || !f.parts.length) continue;
      const pts = [{ part: f.parts[0], o: 0 }];
      const ult = f.parts[f.parts.length - 1];
      if (FIM.test(f.path) && ult.size > CHUNK) pts.push({ part: ult, o: Math.floor((ult.size - 1) / CHUNK) * CHUNK });
      for (const x of pts) {
        const k = this._chavePrev(x.part) + '@' + x.o;
        if (this._naFila.has(k)) continue;
        this._naFila.add(k);
        novos.push({ ...x, k });
      }
    }
    if (!novos.length) return;
    this._filaPrev = novos.concat(this._filaPrev).slice(0, 600); // the folder just opened has priority
    this._aquecerMensagens(novos.map((x) => x.part)).catch(() => {}).finally(() => this._rodarFila());
  }

  async _aquecerMensagens(partes) {
    const grupos = new Map();
    for (const pt of partes) {
      const ref = pt.chat || null;
      const c = this._msgCache.get(msgKey(ref, pt.msgId));
      if (c && Date.now() - c.at < MSG_CACHE_TTL) continue;
      const g = JSON.stringify(ref);
      if (!grupos.has(g)) grupos.set(g, { ref, ids: [] });
      grupos.get(g).ids.push(pt.msgId);
    }
    for (const { ref, ids } of grupos.values()) {
      for (let i = 0; i < ids.length; i += 100) {
        const lote = ids.slice(i, i + 100);
        const msgs = await this.client.getMessages(this._peerDe(ref), { ids: lote });
        msgs.forEach((m) => {
          if (m && m.media && (m.media.document || m.media.photo)) this._msgCache.set(msgKey(ref, m.id), { msg: m, at: Date.now() });
        });
      }
    }
  }

  _rodarFila() {
    while (this._trabalhando < 3 && this._filaPrev.length) {
      const x = this._filaPrev.shift();
      this._trabalhando++;
      (async () => {
        const buf = await this._trecho(x.part, x.o, {});
        if (x.o === 0) { // .exe: also fetches the chunk where the icons live
          let claro = null; try { claro = this._abrir(x.part, 0, buf); } catch {}
          const extra = this._anotarRegiao(x.part, claro).map((o) => ({ part: x.part, o, k: this._chavePrev(x.part) + '@' + o }))
            .filter((y) => !this._naFila.has(y.k));
          extra.forEach((y) => this._naFila.add(y.k));
          this._filaPrev = extra.concat(this._filaPrev);
        }
      })().catch(() => {}).finally(() => { this._trabalhando--; this._naFila.delete(x.k); this._rodarFila(); });
    }
  }

  /** Reads bytes [start, end] (inclusive) of a part. Async generator of Buffers, with parallel downloads. */
  async *readRange(part, start, end) {
    if (end < start) return;
    if (part && part.cx && !this.chave) this._abrir(part, 0, Buffer.alloc(0)); // clear error: the password is missing
    const first = Math.floor(start / CHUNK) * CHUNK;
    const offsets = [];
    for (let o = first; o <= end; o += CHUNK) offsets.push(o);
    const state = {};
    const pending = [];
    let next = 0;
    // Windows only reads the beginning of dozens of files to build icons/thumbnails: 1 chunk at a time
    // until it is clear that this is a continuous read (copy/video), then it downloads 4 in parallel.
    let paralelo = 1, lidos = 0;
    const launch = () => { while (pending.length < paralelo && next < offsets.length) { const o = offsets[next++]; pending.push({ o, p: this._trecho(part, o, state) }); } };
    try {
      launch();
      while (pending.length) {
        const { o, p } = pending.shift();
        const buf = this._abrir(part, o, await p);
        if (++lidos >= 2) paralelo = PARALLEL;
        launch();
        const s = Math.max(start - o, 0);
        const e = Math.min(end - o + 1, buf.length);
        if (s < e) yield buf.subarray(s, e);
        if (buf.length < CHUNK) break; // end of file
      }
    } finally {
      // the reader stopped early (client gone, error): chunks still in flight must not become unhandled rejections
      for (const x of pending) x.p.catch(() => {});
    }
  }

  // ---------- Sync: chats and media ----------
  /** Saved Messages + the account's channels and groups (except TeleDisk's own channel). */
  async listarConversas() {
    const meuCanal = this.peer && this.peer.channelId ? this.peer.channelId.toString() : null;
    const lista = [{ key: 'self', title: 'Saved Messages', kind: 'salvas', ref: { type: 'self' }, criador: true }];
    for await (const d of this.client.iterDialogs({ limit: 2000 })) {
      const e = d.entity;
      if (e instanceof Api.Channel) {
        if (e.left || e.id.toString() === meuCanal) continue;
        lista.push({ key: 'c' + e.id, title: e.title || 'Untitled', kind: e.megagroup ? 'grupo' : 'canal', ref: { type: 'channel', id: e.id.toString(), hash: e.accessHash.toString() }, criador: !!e.creator, admin: !!e.adminRights, privado: !e.username });
      } else if (e instanceof Api.Chat) {
        if (e.deactivated || e.left || e.migratedTo) continue;
        lista.push({ key: 'g' + e.id, title: e.title || 'Untitled', kind: 'grupo', ref: { type: 'chat', id: e.id.toString() }, criador: !!e.creator, admin: !!e.adminRights, privado: true });
      }
    }
    return lista;
  }

  /** Walks the photos, videos, files and music of a chat with id > minId. Yields {msg, info}. */
  async *varrerMidia(ref, minId) {
    const peer = ref.type === 'self' ? 'me' : this._peerDe(ref);
    const vistos = new Set();
    const filtros = [new Api.InputMessagesFilterPhotoVideo(), new Api.InputMessagesFilterDocument(), new Api.InputMessagesFilterMusic()];
    for (const filter of filtros) {
      for await (const msg of this.client.iterMessages(peer, { filter, minId: minId || 0, waitTime: 1 })) {
        if (!msg || vistos.has(msg.id)) continue;
        vistos.add(msg.id);
        yield { msg, info: infoMidia(msg) };
      }
    }
  }

  // ---------- Index backup inside the channel itself ----------
  async backupIndex(json) {
    const buf = await gzip(Buffer.from(JSON.stringify(json)));
    const envio = this.novoEnvio({ nome: INDEX_FILE_NAME, tamanho: buf.length });
    for (let o = 0; o < buf.length; o += UP_PARTE) await envio.escrever(buf.subarray(o, o + UP_PARTE));
    const { msgId } = await envio.concluir(`${CHANNEL_MARK} index rev ${json.rev}`);
    try { await this.client.invoke(new Api.messages.UpdatePinnedMessage({ peer: this.peer, id: msgId, silent: true })); } catch {}
    return msgId;
  }

  /**
   * Finds the most recent index backup in the channel. If it is the same as 'conhecido' (known), it does not download.
   * rapido (quick): first asks which message is pinned (every backup pins itself); if that is the known one,
   * nothing changed and no search is needed. Callers still do a full search now and then, in case a pin failed.
   */
  async findLatestIndex(conhecido, { rapido } = {}) {
    if (rapido && conhecido) {
      try {
        const full = await this.client.invoke(new Api.channels.GetFullChannel({ channel: this.peer }));
        if (full.fullChat.pinnedMsgId === conhecido) return { msgId: conhecido, igual: true };
      } catch {} // fall back to the search
    }
    const names = [INDEX_FILE_NAME, ...LEGACY_INDEX_NAMES];
    const melhor = (msgs) => {
      let best = null;
      for (const m of msgs || []) {
        const name = m.media?.document?.attributes?.find((a) => a.fileName)?.fileName;
        if (!names.includes(name)) continue;
        if (!best || m.id > best.id) best = m;
      }
      return best;
    };
    // one search; the names used by old versions are only looked up when there is no current backup
    let best = melhor(await this.client.getMessages(this.peer, { limit: 30, search: INDEX_FILE_NAME }));
    if (!best) best = melhor((await Promise.all(LEGACY_INDEX_NAMES.map((n) => this.client.getMessages(this.peer, { limit: 30, search: n })))).flat());
    if (!best) return null;
    if (conhecido && best.id === conhecido) return { msgId: best.id, igual: true };
    const buf = await this.client.downloadMedia(best, {});
    return { msgId: best.id, data: await lerIndexBackup(Buffer.from(buf)) };
  }

  async disconnect() { try { await this.client.disconnect(); } catch {} }
}

/** Index backups are gzip (magic 1f 8b); older ones are plain JSON. */
const ehGzip = (buf) => buf.length > 2 && buf[0] === 0x1f && buf[1] === 0x8b;
function parseIndexBackup(buf) {
  const raw = ehGzip(buf) ? zlib.gunzipSync(buf, { maxOutputLength: INDEX_MAX }) : buf;
  return JSON.parse(raw.toString('utf8'));
}
/** Same as parseIndexBackup, but decompresses off the main thread (a large index used to freeze the drive for a moment). */
async function lerIndexBackup(buf) {
  const raw = ehGzip(buf) ? await gunzip(buf, { maxOutputLength: INDEX_MAX }) : buf;
  return JSON.parse(raw.toString('utf8'));
}

function maiorFoto(ph) {
  let melhor = { type: 'x', size: 0 };
  for (const sz of ph.sizes || []) {
    if (sz instanceof Api.PhotoStrippedSize || sz instanceof Api.PhotoPathSize || sz instanceof Api.PhotoCachedSize) continue;
    const tam = sz.sizes ? Math.max(...sz.sizes) : sz.size || 0;
    if (sz.type && tam >= melhor.size) melhor = { type: sz.type, size: tam };
  }
  return melhor;
}

const EXT_MIME = { 'video/mp4': '.mp4', 'video/quicktime': '.mov', 'video/x-matroska': '.mkv', 'video/webm': '.webm', 'audio/mpeg': '.mp3', 'audio/ogg': '.ogg', 'audio/mp4': '.m4a', 'audio/x-flac': '.flac', 'audio/flac': '.flac', 'image/jpeg': '.jpg', 'image/png': '.png', 'image/webp': '.webp', 'application/pdf': '.pdf', 'application/zip': '.zip', 'application/vnd.android.package-archive': '.apk' };

function dataNome(msg) {
  const d = new Date((msg.date || 0) * 1000);
  const z = (n) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${z(d.getMonth() + 1)}-${z(d.getDate())}_${z(d.getHours())}${z(d.getMinutes())}${z(d.getSeconds())}`;
}

/** Name, size and type of a message's file; null if it is not a file (sticker, GIF, voice, round video). */
function infoMidia(msg) {
  const m = msg.media;
  if (!m) return null;
  if (m.photo && m.photo.sizes) {
    const f = maiorFoto(m.photo);
    if (!f.size) return null;
    return { name: `photo_${dataNome(msg)}_${msg.id}.jpg`, size: f.size, mime: 'image/jpeg', thumb: f.type };
  }
  const doc = m.document;
  if (!doc || !doc.attributes) return null;
  const at = (cls) => doc.attributes.find((a) => a instanceof cls);
  if (at(Api.DocumentAttributeSticker) || at(Api.DocumentAttributeAnimated)) return null;
  const audio = at(Api.DocumentAttributeAudio);
  if (audio && audio.voice) return null;
  const video = at(Api.DocumentAttributeVideo);
  if (video && video.roundMessage) return null;
  const mime = doc.mimeType || '';
  let name = at(Api.DocumentAttributeFilename)?.fileName;
  if (!name && audio && (audio.performer || audio.title)) name = [audio.performer, audio.title].filter(Boolean).join(' - ') + (EXT_MIME[mime] || '.mp3');
  if (!name) name = `${video ? 'video' : audio ? 'audio' : 'file'}_${dataNome(msg)}_${msg.id}${EXT_MIME[mime] || ''}`;
  return { name, size: Number(doc.size), mime };
}

module.exports = { regiaoIconesPE, infoMidia, parseIndexBackup, lerIndexBackup, TelegramStorage, CHANNEL_TITLE, INDEX_FILE_NAME };
