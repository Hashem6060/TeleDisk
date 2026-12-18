'use strict';
// Drive index: tree of folders/files -> Telegram messages.
// Stored as local JSON and backed up in the channel itself (see telegram.js).
const fs = require('fs');
const fsp = fs.promises;
const path = require('path');

const ESPERA_GRAVAR = 1000; // changes are written to disk at most about once a second

function norm(p) {
  p = String(p || '/').replace(/\\/g, '/');
  const parts = [];
  for (const seg of p.split('/')) {
    if (!seg || seg === '.') continue;
    if (seg === '..') parts.pop();
    else parts.push(seg);
  }
  return '/' + parts.join('/');
}
const keyOf = (p) => norm(p).toLowerCase(); // Windows: names are case-insensitive
const parentOf = (p) => { const n = norm(p); const i = n.lastIndexOf('/'); return i <= 0 ? '/' : n.slice(0, i); };
const baseOf = (p) => { const n = norm(p); return n.slice(n.lastIndexOf('/') + 1); };
/** Identifies the message of a part: "tdc:12" (main channel), "c123:45" (channel), "self:9" (Saved Messages)... */
/** True if 'a' is the same path as 'b' or inside it (case-insensitive). */
const dentroDe = (a, b) => { const ka = keyOf(a), kb = keyOf(b); return ka === kb || kb === '/' || ka.startsWith(kb + '/'); };
const tagParte = (pt) => (pt.chat ? (pt.chat.type === 'self' ? 'self' : (pt.chat.type === 'channel' ? 'c' : pt.chat.type === 'chat' ? 'g' : 'u') + pt.chat.id) + ':' + pt.msgId : 'tdc:' + pt.msgId);

class IndexStore {
  constructor(file) {
    this.file = file;
    this.nodes = new Map();   // key -> node
    this.children = new Map(); // folder key -> Set(child key)
    this.rev = 0;
    this.versao = 0; // bumped on every change to the tree (memo key for stats and per-folder counts)
    this._stats = null;
    this._usados = null; // memo of usedTags()
    this._seqGravar = 0; // bumped by every write: an older background write never replaces a newer file
    this._gravando = false;
    this.onChange = null;
    this._saveTimer = null;
    this._reset();
  }

  _reset() {
    this._mudou();
    this.nodes.clear(); this.children.clear();
    this.meta = {};
    const now = Date.now();
    this.nodes.set('/', { path: '/', type: 'dir', mtime: now, ctime: now });
    this.children.set('/', new Set());
  }

  load() {
    try {
      const data = JSON.parse(fs.readFileSync(this.file, 'utf8'));
      this.fromJSON(data);
      return true;
    } catch { return false; }
  }

  fromJSON(data) {
    this._reset();
    this.rev = data.rev || 0;
    this.meta = data.meta && typeof data.meta === 'object' ? data.meta : {};
    const list = (data.nodes || []).slice().sort((a, b) => a.path.length - b.path.length);
    for (const n of list) {
      if (n.path === '/') continue;
      this._insert(n);
    }
  }

  toJSON() {
    return { app: 'teledisk', version: 1, rev: this.rev, savedAt: Date.now(), nodes: [...this.nodes.values()], meta: this.meta };
  }

  _mudou() { this.versao++; this._stats = null; this._usados = null; }

  _insert(node) {
    this._mudou();
    const k = keyOf(node.path);
    const pk = keyOf(parentOf(node.path));
    if (!this.nodes.has(pk)) this.mkdirp(parentOf(node.path), true);
    this.nodes.set(k, node);
    this.children.get(pk).add(k);
    if (node.type === 'dir' && !this.children.has(k)) this.children.set(k, new Set());
  }

  changed() {
    this._mudou();
    this.rev++;
    clearTimeout(this._saveTimer);
    this._saveTimer = setTimeout(() => this._gravarDepois(), ESPERA_GRAVAR);
    if (this.onChange) this.onChange();
  }

  /** Writes the index right now (synchronous: used on startup, merges and shutdown). */
  saveNow() {
    clearTimeout(this._saveTimer);
    this._seqGravar++;
    fs.mkdirSync(path.dirname(this.file), { recursive: true });
    const tmp = this.file + '.tmp';
    fs.writeFileSync(tmp, JSON.stringify(this.toJSON()));
    fs.renameSync(tmp, this.file);
  }

  /**
   * Routine save after changes, without blocking: this process also serves the drive, and a synchronous
   * write of a large index used to stall Explorer. Writes never overlap; a change made during a write
   * triggers one more write at the end.
   */
  async _gravarDepois() {
    if (this._gravando) { this._denovo = true; return; }
    this._gravando = true;
    try {
      do {
        this._denovo = false;
        const seq = ++this._seqGravar;
        const txt = JSON.stringify(this.toJSON());
        const tmp = this.file + '.tmp-a';
        await fsp.mkdir(path.dirname(this.file), { recursive: true });
        await fsp.writeFile(tmp, txt);
        if (seq === this._seqGravar) await fsp.rename(tmp, this.file);
        else await fsp.rm(tmp, { force: true }); // saveNow() wrote a newer version meanwhile
      } while (this._denovo);
    } catch (e) {
      this.erroGravar = e;
      console.error('Could not save the index:', e.message);
    } finally { this._gravando = false; }
  }

  get(p) { return this.nodes.get(keyOf(p)) || null; }

  list(p) {
    const set = this.children.get(keyOf(p));
    if (!set) return [];
    return [...set].map((k) => this.nodes.get(k)).filter(Boolean);
  }

  mkdirp(p, silent) {
    const n = norm(p);
    if (n === '/') return this.nodes.get('/');
    const existing = this.get(n);
    if (existing) {
      if (existing.type !== 'dir') throw Object.assign(new Error('A file with that name already exists'), { code: 'ENOTDIR' });
      return existing;
    }
    this.mkdirp(parentOf(n), true);
    const now = Date.now();
    const node = { path: n, type: 'dir', mtime: now, ctime: now };
    this._insert(node);
    if (!silent) this.changed(); else this.rev++;
    return node;
  }

  mkdir(p) {
    const n = norm(p);
    if (this.get(n)) throw Object.assign(new Error('Already exists'), { code: 'EEXIST' });
    const parent = this.get(parentOf(n));
    if (!parent || parent.type !== 'dir') throw Object.assign(new Error('Parent folder does not exist'), { code: 'ENOENT' });
    const node = this.mkdirp(n, true);
    this.changed();
    return node;
  }

  /** Writes/updates a file. Returns the old parts (to delete on Telegram if they become orphans). */
  putFile(p, { size, parts, mtime }) {
    const n = norm(p);
    const parent = this.get(parentOf(n));
    if (!parent || parent.type !== 'dir') throw Object.assign(new Error('Parent folder does not exist'), { code: 'ENOENT' });
    const old = this.get(n);
    if (old && old.type === 'dir') throw Object.assign(new Error('It is a folder'), { code: 'EISDIR' });
    const now = Date.now();
    const node = { path: old ? old.path : n, type: 'file', size, parts, mtime: mtime || now, ctime: old ? old.ctime : now };
    if (old) this.nodes.set(keyOf(n), node); else this._insert(node);
    this.changed();
    return old ? old.parts || [] : [];
  }

  /** Removes a file or folder (recursively). Returns all the parts removed. */
  remove(p) {
    const k = keyOf(p);
    if (k === '/') throw Object.assign(new Error('Cannot delete the root'), { code: 'EPERM' });
    const node = this.nodes.get(k);
    if (!node) throw Object.assign(new Error('Not found'), { code: 'ENOENT' });
    const removed = [];
    const walk = (key) => {
      const nd = this.nodes.get(key);
      if (!nd) return;
      if (nd.type === 'dir') for (const c of [...(this.children.get(key) || [])]) walk(c);
      else removed.push(...(nd.parts || []));
      this.nodes.delete(key);
      this.children.delete(key);
    };
    walk(k);
    this.children.get(keyOf(parentOf(node.path)))?.delete(k);
    this.changed();
    return removed;
  }

  /** Moves/renames. Only touches the index: nothing is re-uploaded to Telegram. */
  move(from, to, overwrite) {
    const src = this.get(from);
    if (!src) throw Object.assign(new Error('Source does not exist'), { code: 'ENOENT' });
    const dst = norm(to);
    if (keyOf(dst) === keyOf(from) && src.path === dst) return [];
    if ((keyOf(dst) + '/').startsWith(keyOf(from) + '/') && keyOf(dst) !== keyOf(from)) {
      throw Object.assign(new Error('Cannot move into itself'), { code: 'EINVAL' });
    }
    // overwriting a folder that contains the source would delete the source itself
    if (keyOf(dst) !== keyOf(from) && dentroDe(from, dst)) throw Object.assign(new Error('Cannot overwrite a folder with something inside it'), { code: 'EINVAL' });
    const parent = this.get(parentOf(dst));
    if (!parent || parent.type !== 'dir') throw Object.assign(new Error('Destination folder does not exist'), { code: 'ENOENT' });
    let removed = [];
    const existing = this.get(dst);
    if (existing && keyOf(dst) !== keyOf(from)) {
      if (!overwrite) throw Object.assign(new Error('Destination exists'), { code: 'EEXIST' });
      removed = this.remove(dst);
    }
    // collect the subtree
    const items = [];
    const walk = (key) => {
      const nd = this.nodes.get(key);
      items.push(nd);
      if (nd.type === 'dir') for (const c of this.children.get(key) || []) walk(c);
    };
    const srcKey = keyOf(from);
    walk(srcKey);
    const srcPath = src.path;
    // remove from the tree
    for (const nd of items) { this.nodes.delete(keyOf(nd.path)); this.children.delete(keyOf(nd.path)); }
    this.children.get(keyOf(parentOf(srcPath)))?.delete(srcKey);
    // reinsert with the new path (parents before children)
    for (const nd of items) {
      nd.path = dst + nd.path.slice(srcPath.length);
      this._insert(nd);
    }
    this.changed();
    return removed;
  }

  copy(from, to, overwrite) {
    const src = this.get(from);
    if (!src) throw Object.assign(new Error('Source does not exist'), { code: 'ENOENT' });
    const dst = norm(to);
    // copying onto itself, into itself or over a folder that contains it would delete or loop over the source
    if (dentroDe(dst, from) || dentroDe(from, dst)) throw Object.assign(new Error('Cannot copy a file or folder onto or into itself'), { code: 'EINVAL' });
    let removed = [];
    if (this.get(dst)) {
      if (!overwrite) throw Object.assign(new Error('Destination exists'), { code: 'EEXIST' });
      removed = this.remove(dst);
    }
    const srcPath = src.path;
    const items = [];
    const walk = (key) => {
      const nd = this.nodes.get(key);
      items.push(nd);
      if (nd.type === 'dir') for (const c of this.children.get(key) || []) walk(c);
    };
    walk(keyOf(from));
    for (const nd of items) {
      const copy = JSON.parse(JSON.stringify(nd));
      copy.path = dst + nd.path.slice(srcPath.length);
      this._insert(copy); // the copy shares the same messages (no re-upload)
    }
    this.changed();
    return removed;
  }

  /** Messages still used by some file (copies share messages). A set of tagParte values. */
  usedTags() {
    if (this._usados) return this._usados;
    const s = new Set();
    for (const n of this.nodes.values()) if (n.type === 'file') for (const pt of n.parts || []) s.add(tagParte(pt));
    this._usados = s; // cached until the next change (anyone who edits parts in place calls changed())
    return s;
  }

  /** Totals of the drive. Cached until the tree changes (the UI asks for them several times a second). */
  stats() {
    if (this._stats) return { ...this._stats };
    let files = 0, dirs = 0, bytes = 0;
    for (const n of this.nodes.values()) {
      if (n.type === 'file') { files++; bytes += n.size || 0; } else dirs++;
    }
    this._stats = { files, dirs: dirs - 1, bytes };
    return { ...this._stats };
  }
}

module.exports = { IndexStore, norm, keyOf, parentOf, baseOf, tagParte };
