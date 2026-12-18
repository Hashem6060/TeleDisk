'use strict';
// Folders = private channels.
//  - Every folder created in the drive root (except \Telegram) gets a private channel with the same name;
//    the files of that folder (and its subfolders) go to that channel.
//  - Each of your private channels (including ones created on the phone) becomes a folder in the drive;
//    what is uploaded to the channel shows up in the folder, and what is deleted in the channel disappears from it.
//  - Renaming the folder renames the channel (and vice versa).
//  - Deleting the whole folder only removes it from the drive: the channel and the files stay on Telegram
//    (protection against loss). It can be brought back in the Sync tab.
// Everything lives in the index (meta.pastas), so the other computers receive it too.
const path = require('path');
const { keyOf, parentOf, baseOf, norm } = require('./index-store');
const { nomeSeguro, chaveDaParte, PASTA_RAIZ } = require('./sync');

const ESPERA_LEGENDA = 10 * 60 * 1000; // files uploaded by the drive on another PC: wait for that PC's index to arrive
const tag = (pt) => chaveDaParte(pt) || 'tdc:' + pt.msgId;

class Pastas {
  /** @param {import('./engine').Engine} engine */
  constructor(engine) {
    this.e = engine;
    this.pendentes = new Set();
    this._criando = new Map();
    this._timer = null;
  }

  get index() { return this.e.index; }
  get tg() { return this.e.tg; }
  log(...a) { this.e.log(...a); }

  mapa() { const m = this.index.meta; if (!m.pastas || typeof m.pastas !== 'object') m.pastas = {}; return m.pastas; }

  /** Root folder that contains p ("/Photos/2024/a.jpg" -> "/Photos"); null for the root and for \Telegram. */
  topo(p) {
    const n = norm(p);
    const seg = n.split('/')[1];
    if (!seg) return null;
    const t = '/' + seg;
    if (keyOf(t) === keyOf(PASTA_RAIZ)) return null;
    return t;
  }

  entrada(top) { return top ? this.mapa()[keyOf(top)] || null : null; }
  porCanal(id) { return Object.values(this.mapa()).find((x) => x.ref && String(x.ref.id) === String(id)) || null; }

  /** Channel where a new file at p is stored (null = TeleDisk's main channel). Creates the channel if needed. */
  async canalPara(p) {
    const top = this.topo(p);
    if (!top || norm(p) === top) return null;
    const node = this.index.get(top);
    if (!node || node.type !== 'dir') return null;
    const e = this.entrada(top);
    if (e && !e.off) return e.ref;
    return (await this._criar(top)).ref;
  }

  _criar(top) {
    const k = keyOf(top);
    if (this._criando.has(k)) return this._criando.get(k);
    const pr = (async () => {
      const antiga = this.mapa()[k];
      if (antiga && antiga.off) { // the folder is back: reuse the old channel
        antiga.off = false; antiga.at = Date.now(); antiga.lastId = 0;
        this.index.changed();
        this.log(`Folder "${baseOf(top)}" linked again to channel "${antiga.title}".`);
        return antiga;
      }
      const titulo = baseOf(top);
      const ref = await this.tg.criarCanal(titulo);
      const e = { path: top, title: titulo, ref, lastId: 0, at: Date.now() };
      this.mapa()[k] = e;
      this.index.changed();
      this.log(`Private channel "${titulo}" created for folder ${top}.`);
      return e;
    })().finally(() => this._criando.delete(k));
    this._criando.set(k, pr);
    return pr;
  }

  // ---------- drive hooks (webdav) ----------
  aoCriarPasta(p) { const t = this.topo(p); if (t) { this.pendentes.add(t); this._agendar(); } }

  aoMover(from, to, copia) {
    const deTop = this.topo(from), paraTop = this.topo(to);
    const e = this.entrada(deTop);
    if (!copia && e && norm(from) === deTop) {
      if (paraTop && norm(to) === paraTop) { // root folder renamed -> rename the channel
        delete this.mapa()[keyOf(deTop)];
        e.path = paraTop; e.title = baseOf(paraTop); e.at = Date.now();
        this.mapa()[keyOf(paraTop)] = e;
        this.index.changed();
        if (!e.off) this.tg.renomearCanal(e.ref, e.title).then(() => this.log(`Channel renamed to "${e.title}".`)).catch((x) => this.log('Could not rename the channel:', x.errorMessage || x.message));
        return;
      }
      // the folder is no longer in the root: the channel is kept (switched off)
      e.off = true; e.at = Date.now(); this.index.changed();
    }
    if (paraTop) { this.pendentes.add(paraTop); this._agendar(); }
  }

  /** Before deleting p. Returns true if the messages must NOT be deleted (a whole channel folder). */
  antesDeApagar(p) {
    const top = this.topo(p);
    const e = this.entrada(top);
    if (!e || norm(p) !== top || e.off) return false;
    e.off = true; e.at = Date.now();
    this.index.changed();
    this.log(`Folder "${baseOf(top)}" removed from the drive. The channel "${e.title}" and the files stay on Telegram (you can bring it back in the Sync tab).`);
    return true;
  }

  _agendar() {
    clearTimeout(this._timer);
    this._timer = setTimeout(() => this.processarPendentes().catch((x) => this.log('Folders:', x.errorMessage || x.message)), 8000);
  }

  /** Creates channels for the new folders and moves files that changed folder to the right channel. */
  async processarPendentes() {
    const lista = [...this.pendentes];
    this.pendentes.clear();
    for (const top of lista) {
      const node = this.index.get(top);
      if (!node || node.type !== 'dir') continue;
      const e = this.entrada(top);
      const ref = e && !e.off ? e.ref : (await this._criar(top)).ref;
      await this.realocar(top, ref);
    }
  }

  /** Files in the folder that live in another channel are forwarded to the folder's channel (no re-upload). */
  async realocar(top, ref) {
    const grupos = new Map(); // source -> [{node, i}]
    const walk = (k) => {
      for (const ck of this.index.children.get(k) || []) {
        const n = this.index.nodes.get(ck);
        if (!n) continue;
        if (n.type === 'dir') { walk(ck); continue; }
        (n.parts || []).forEach((pt, i) => {
          if (pt.chat && pt.chat.type === 'channel' && String(pt.chat.id) === String(ref.id)) return;
          const og = pt.chat ? JSON.stringify(pt.chat) : 'tdc';
          if (!grupos.has(og)) grupos.set(og, []);
          grupos.get(og).push({ n, i });
        });
      }
    };
    walk(keyOf(top));
    let movidos = 0;
    for (const [og, itens] of grupos) {
      const de = og === 'tdc' ? null : JSON.parse(og);
      for (let a = 0; a < itens.length; a += 100) {
        const lote = itens.slice(a, a + 100);
        let novos;
        try { novos = await this.tg.encaminhar(de, lote.map((x) => x.n.parts[x.i].msgId), ref); }
        catch (x) { this.log('Could not move files to the folder channel:', x.errorMessage || x.message); continue; }
        const antigos = [];
        lote.forEach((x, j) => {
          if (!novos[j]) return;
          const velho = x.n.parts[x.i];
          antigos.push(velho);
          x.n.parts[x.i] = { ...velho, msgId: novos[j], chat: ref, dono: true };
          movidos++;
        });
        this.index.changed();
        await this.e.apagarOrfas(antigos);
      }
    }
    if (movidos) this.log(`${movidos} file(s) stored in the channel of folder ${top}.`);
  }

  // ---------- channels created on the phone ----------
  /** Looks for your private channels: new ones become folders; renamed ones rename the folder; deleted ones leave the drive. */
  async detectar() {
    const canais = await this.tg.meusCanais();
    const chats = this.index.meta.sync?.chats || {};
    const vistos = new Set();
    for (const c of canais) {
      vistos.add(String(c.id));
      const e = this.porCanal(c.id);
      if (e) {
        if (e.off || c.title === e.title) continue;
        const novo = '/' + nomeSeguro(c.title, 'Channel');
        if (keyOf(novo) !== keyOf(e.path) && !this.index.get(novo) && this.index.get(e.path)) {
          this.index.move(e.path, novo);
          delete this.mapa()[keyOf(e.path)];
          this.mapa()[keyOf(novo)] = e;
          this.log(`Channel renamed on Telegram: folder ${e.path} is now ${novo}.`);
          e.path = novo;
        }
        e.title = c.title; e.at = Date.now();
        this.index.changed();
        continue;
      }
      if (chats['c' + c.id] && chats['c' + c.id].on) continue; // already comes through the Sync tab (\Telegram)
      let p = '/' + nomeSeguro(c.title, 'Channel');
      const existente = this.index.get(p);
      if (existente && existente.type !== 'dir') continue;
      const ocupada = this.entrada(p);
      if (ocupada && !ocupada.off) { p = p + ' (channel)'; if (this.index.get(p) || this.entrada(p)) continue; }
      this.index.mkdirp(p, true);
      this.mapa()[keyOf(p)] = { path: this.index.get(p).path, title: c.title, ref: { type: 'channel', id: String(c.id), hash: String(c.hash) }, lastId: 0, at: Date.now() };
      this.index.changed();
      this.log(`Private channel "${c.title}" found: it became folder ${p} in the drive.`);
    }
    // channels deleted on Telegram
    for (const e of Object.values(this.mapa())) {
      if (e.off || vistos.has(String(e.ref.id))) continue;
      if (await this.tg.canalExiste(e.ref)) continue;
      e.off = true; e.apagado = true; e.at = Date.now();
      if (this.index.get(e.path)) this.index.remove(e.path);
      this.index.changed();
      this.log(`The channel "${e.title}" was deleted on Telegram: folder ${e.path} left the drive.`);
    }
  }

  /** Brings into the folders what was uploaded directly in the channels (from the phone, for example). */
  async importar() {
    const conhecidas = new Set();
    for (const n of this.index.nodes.values()) if (n.type === 'file') for (const pt of n.parts || []) conhecidas.add(tag(pt));
    let total = 0;
    for (const e of Object.values(this.mapa())) {
      if (e.off) continue;
      if (!this.index.get(e.path)) this.index.mkdirp(e.path, true);
      const ck = 'c' + e.ref.id;
      let maior = e.lastId || 0, novos = 0, menorAdiado = Infinity;
      for await (const { msg, info } of this.tg.varrerCanal(e.ref, e.lastId || 0)) {
        maior = Math.max(maior, msg.id);
        if (!info || conhecidas.has(ck + ':' + msg.id)) continue;
        const legenda = String(msg.message || '');
        let destino = `${e.path}/${nomeSeguro(info.name, 'file_' + msg.id)}`;
        if (legenda.startsWith('🔒 ')) continue; // encrypted file uploaded by the drive: only the index knows its name
        if (legenda.startsWith('📁 ')) {
          // uploaded by the drive (maybe on another PC): wait for that PC's index; then recover at the original path
          if (/\(part \d+(\/\d+)?\)$/.test(legenda)) continue;
          if (Date.now() - msg.date * 1000 < ESPERA_LEGENDA) { menorAdiado = Math.min(menorAdiado, msg.id); continue; }
          const orig = norm(legenda.slice(2).trim());
          const rel = orig.split('/').slice(2).join('/');
          if (rel) destino = `${e.path}/${rel.split('/').map((s) => nomeSeguro(s)).join('/')}`;
        }
        const dir = parentOf(destino);
        const dn = this.index.get(dir);
        if (dn && dn.type !== 'dir') continue;
        this.index.mkdirp(dir, true);
        let p = destino;
        if (this.index.get(p)) { const ext = path.posix.extname(p); const b = p.slice(0, p.length - ext.length); for (let i = 2; this.index.get(p); i++) p = `${b} (${i})${ext}`; }
        const parte = { msgId: msg.id, size: info.size, chat: e.ref, dono: true };
        if (info.thumb) parte.thumb = info.thumb;
        this.index.putFile(p, { size: info.size, parts: [parte], mtime: (msg.date || 0) * 1000 || Date.now() });
        conhecidas.add(ck + ':' + msg.id);
        novos++; total++;
      }
      if (menorAdiado !== Infinity) maior = Math.max(e.lastId || 0, Math.min(maior, menorAdiado - 1));
      if (maior !== e.lastId) { e.lastId = maior; this.index.changed(); }
      if (novos) this.log(`Channel "${e.title}": ${novos} new file(s) in folder ${e.path}.`);
    }
    return total;
  }

  /** Files deleted directly in the channel (from the phone) disappear from the folder. */
  async verificarApagados() {
    for (const e of Object.values(this.mapa())) {
      if (e.off) continue;
      const itens = [];
      const walk = (k) => {
        for (const ck of this.index.children.get(k) || []) {
          const n = this.index.nodes.get(ck);
          if (!n) continue;
          if (n.type === 'dir') walk(ck);
          else for (const pt of n.parts || []) if (pt.chat && String(pt.chat.id) === String(e.ref.id)) itens.push({ n, id: pt.msgId });
        }
      };
      walk(keyOf(e.path));
      const sumiram = new Set();
      for (let a = 0; a < itens.length; a += 100) {
        const lote = itens.slice(a, a + 100);
        const existe = await this.tg.mensagensExistem(e.ref, lote.map((x) => x.id));
        lote.forEach((x, j) => { if (!existe[j]) sumiram.add(x.n.path); });
      }
      for (const p of sumiram) {
        if (!this.index.get(p)) continue;
        const restos = this.index.remove(p);
        await this.e.apagarOrfas(restos.filter((pt) => !(pt.chat && String(pt.chat.id) === String(e.ref.id))));
      }
      if (sumiram.size) this.log(`Channel "${e.title}": ${sumiram.size} file(s) deleted on Telegram left the folder.`);
    }
  }

  /** Brings back a folder that was removed from the drive. */
  reativar(chave) {
    const e = this.mapa()[chave];
    if (!e) throw new Error('Folder not found.');
    if (e.apagado) throw new Error('That channel was deleted on Telegram.');
    let p = e.path;
    if (this.index.get(p) && this.entrada(p) !== e) throw new Error(`Another folder ${p} already exists. Rename it first.`);
    e.off = false; e.lastId = 0; e.at = Date.now();
    this.index.mkdirp(p, true);
    this.index.changed();
    return e;
  }

  /** Files per root folder, in one pass over the index; cached until the tree changes (the UI asks often). */
  _contagem() {
    const ix = this.index;
    if (this._cont && this._cont.v === ix.versao && this._cont.ix === ix) return this._cont.mapa;
    const mapa = new Map();
    for (const n of ix.nodes.values()) {
      if (n.type !== 'file') continue;
      const k = keyOf(n.path), i = k.indexOf('/', 1);
      if (i < 0) continue; // file in the drive root
      const top = k.slice(0, i);
      mapa.set(top, (mapa.get(top) || 0) + 1);
    }
    this._cont = { v: ix.versao, ix, mapa };
    return mapa;
  }

  lista() {
    const cont = this._contagem();
    return Object.entries(this.mapa()).map(([k, e]) => {
      const arquivos = e.off ? 0 : cont.get(k) || 0;
      return { chave: k, path: e.path, title: e.title, off: !!e.off, apagado: !!e.apagado, arquivos };
    }).sort((a, b) => a.path.localeCompare(b.path, 'en'));
  }
}

module.exports = { Pastas, tag };
