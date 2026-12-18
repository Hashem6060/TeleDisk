'use strict';
// Automatic updates from the GitHub Releases page.
//  - Installed version: electron-updater downloads the new installer in the background (checking the
//    sha512 listed in latest.yml) and installs it when the app quits, or right away with "Restart and update".
//  - Portable version: a single .exe cannot replace itself, so it only checks for a newer release
//    and shows a link to download it.
// Only runs in the packaged app (in development there is nothing to update).

const REPO = 'Hashem6060/TeleDisk';
const PRIMEIRA = 30 * 1000;              // first check, after startup has settled
const INTERVALO = 6 * 60 * 60 * 1000;    // then every 6 hours

/** Compares two "1.2.3" versions (a leading "v" is ignored): >0 if a is newer, <0 if older, 0 if equal. */
function compararVersoes(a, b) {
  const pa = String(a).replace(/^v/i, '').split(/[.+-]/).slice(0, 3).map((n) => parseInt(n, 10) || 0);
  const pb = String(b).replace(/^v/i, '').split(/[.+-]/).slice(0, 3).map((n) => parseInt(n, 10) || 0);
  for (let i = 0; i < 3; i++) if (pa[i] !== pb[i]) return pa[i] - pb[i];
  return 0;
}

class Atualizador {
  /**
   * @param {object} o
   * @param {string} o.versao        current app version
   * @param {boolean} o.portatil      portable .exe (no self-install)
   * @param {(...a:any[])=>void} o.log
   * @param {()=>void} o.onChange     the state changed (UI/tray)
   * @param {(url:string)=>Promise<any>} [o.buscar]  fetch of the latest release (tests)
   * @param {object} [o.autoUpdater]  electron-updater instance (tests)
   */
  constructor({ versao, portatil, log, onChange, buscar, autoUpdater }) {
    this.versao = versao;
    this.portatil = !!portatil;
    this.log = log || (() => {});
    this.onChange = onChange || (() => {});
    this.buscar = buscar;
    this.au = autoUpdater || null;
    // estado: parado | verificando | atual | baixando | pronto | disponivel | erro
    // (idle | checking | up to date | downloading | ready to install | available to download | error)
    this.s = { estado: 'parado', nova: null, progresso: 0, url: `https://github.com/${REPO}/releases/latest`, erro: null, verificadoEm: null };
  }

  info() { return { ...this.s, atual: this.versao, portatil: this.portatil }; }

  _set(o) { Object.assign(this.s, o); this.onChange(); }

  iniciar() {
    if (!this.portatil) this._prepararAutoUpdater();
    this._t1 = setTimeout(() => this.verificar().catch(() => {}), PRIMEIRA);
    this._t = setInterval(() => this.verificar().catch(() => {}), INTERVALO);
    if (this._t1.unref) { this._t1.unref(); this._t.unref(); }
  }

  parar() { clearTimeout(this._t1); clearInterval(this._t); }

  _prepararAutoUpdater() {
    if (!this.au) this.au = require('electron-updater').autoUpdater;
    const au = this.au;
    au.autoDownload = true;
    au.autoInstallOnAppQuit = true; // quitting from the tray installs the downloaded update silently
    au.allowPrerelease = false;
    au.logger = { info: (m) => this.log('[update]', m), warn: (m) => this.log('[update]', m), error: (m) => this.log('[update] error:', m), debug: () => {} };
    au.on('update-available', (i) => this._set({ estado: 'baixando', nova: i.version, progresso: 0 }));
    au.on('update-not-available', () => this._set({ estado: 'atual', nova: null }));
    au.on('download-progress', (p) => {
      const pct = Math.floor(p.percent || 0);
      if (pct !== this.s.progresso) this._set({ progresso: pct });
    });
    au.on('update-downloaded', (i) => { this.log(`Update ${i.version} downloaded: it installs when TeleDisk restarts.`); this._set({ estado: 'pronto', nova: i.version, progresso: 100 }); });
    au.on('error', (e) => this._set({ estado: this.s.estado === 'pronto' ? 'pronto' : 'erro', erro: (e && e.message) || String(e) }));
  }

  /** Looks for a newer version now. */
  async verificar() {
    if (this.s.estado === 'verificando' || this.s.estado === 'baixando' || this.s.estado === 'pronto') return this.info();
    this._set({ estado: 'verificando', erro: null });
    try {
      if (this.portatil) await this._verificarPortatil();
      else await this.au.checkForUpdates();
    } catch (e) {
      this._set({ estado: 'erro', erro: e.message || String(e) });
    } finally {
      this.s.verificadoEm = Date.now();
      if (this.s.estado === 'verificando') this._set({ estado: 'atual' });
    }
    return this.info();
  }

  async _verificarPortatil() {
    const buscar = this.buscar || ((url) => require('electron').net.fetch(url, { headers: { Accept: 'application/vnd.github+json' } }));
    const r = await buscar(`https://api.github.com/repos/${REPO}/releases/latest`);
    if (r.status === 404) return this._set({ estado: 'atual', nova: null }); // no release published yet
    if (!r.ok) throw new Error(`GitHub answered ${r.status}`);
    const rel = await r.json();
    if (compararVersoes(rel.tag_name, this.versao) > 0) {
      this.log(`TeleDisk ${String(rel.tag_name).replace(/^v/i, '')} is available: download it from the Releases page.`);
      this._set({ estado: 'disponivel', nova: String(rel.tag_name).replace(/^v/i, ''), url: rel.html_url || this.s.url });
    } else this._set({ estado: 'atual', nova: null });
  }

  /** Installs the downloaded update and starts the new version (the caller shuts the drive down first). */
  instalarAgora() {
    if (this.s.estado !== 'pronto' || !this.au) throw new Error('No update is ready to install.');
    this.au.quitAndInstall(true, true); // silent installer, then start TeleDisk again
  }
}

module.exports = { Atualizador, compararVersoes };
