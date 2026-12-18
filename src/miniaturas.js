'use strict';
// Icon and thumbnail preloader.
// What makes a folder slow is not the file list (that is instant): it is Windows opening each
// file to draw the thumbnail (photos, videos, PDF, Office) or to extract the icon from inside an .exe.
// Here a separate, low-priority process asks Windows itself to generate those thumbnails
// and icons for the whole drive, one file at a time. Windows keeps them in its own cache (thumbcache/iconcache),
// which survives restarts, so when you open the folder the icons are already there.
// IMPORTANT: it runs in another process (powershell) because this process serves the drive.
const { spawn } = require('child_process');
const fs = require('fs');
const fsp = fs.promises;
const path = require('path');
const os = require('os');

const EXT = /\.(jpe?g|png|gif|webp|bmp|heic|tiff?|mp4|mkv|mov|avi|wmv|webm|m4v|3gp|mp3|m4a|flac|wma|pdf|docx|xlsx|pptx|exe|epub|psd|svg)$/i;
const LOTE = 40;
const SEM_RESPOSTA = 3 * 60 * 1000; // stuck file: skip it
const VALIDADE = 30 * 24 * 3600 * 1000; // redo after 30 days (Windows may have cleared its cache)

// ASCII only (PowerShell 5.1 reads a .ps1 without BOM as ANSI).
const SCRIPT = String.raw`param([string]$Lista)
$ErrorActionPreference = 'Continue'
Add-Type -TypeDefinition @"
using System; using System.Runtime.InteropServices;
public static class TdMini {
  [StructLayout(LayoutKind.Sequential)] public struct SIZE { public int cx; public int cy; }
  [ComImport, Guid("bcc18b79-ba16-442f-80c4-8a59c30c463b"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
  interface IShellItemImageFactory { [PreserveSig] int GetImage(SIZE size, int flags, out IntPtr phbm); }
  [DllImport("shell32.dll", CharSet = CharSet.Unicode, PreserveSig = false)]
  static extern void SHCreateItemFromParsingName(string path, IntPtr pbc, [MarshalAs(UnmanagedType.LPStruct)] Guid riid, [MarshalAs(UnmanagedType.Interface)] out object ppv);
  [DllImport("gdi32.dll")] static extern bool DeleteObject(IntPtr h);
  static int Um(IShellItemImageFactory f, int tam, int flags) {
    IntPtr h; SIZE s = new SIZE(); s.cx = tam; s.cy = tam;
    int hr = f.GetImage(s, flags, out h);
    if (hr == 0 && h != IntPtr.Zero) DeleteObject(h);
    return hr;
  }
  public static int Gerar(string p) {
    object o = null;
    try {
      SHCreateItemFromParsingName(p, IntPtr.Zero, new Guid("bcc18b79-ba16-442f-80c4-8a59c30c463b"), out o);
      IShellItemImageFactory f = (IShellItemImageFactory)o;
      if (Um(f, 256, 0x18) == 0 && Um(f, 96, 0x18) == 0) return 1;
      int hr = Um(f, 256, 0);
      Um(f, 96, 0);
      Um(f, 32, 0);
      return hr == 0 ? 2 : hr;
    } catch (Exception e) { return Marshal.GetHRForException(e); }
    finally { if (o != null) Marshal.ReleaseComObject(o); }
  }
}
"@
$arqs = [IO.File]::ReadAllLines($Lista, [Text.Encoding]::UTF8)
for ($i = 0; $i -lt $arqs.Length; $i++) {
  [Console]::Out.WriteLine("A $i")
  [Console]::Out.Flush()
  $r = [TdMini]::Gerar($arqs[$i])
  [Console]::Out.WriteLine("R $i $r")
  [Console]::Out.Flush()
}
[Console]::Out.WriteLine("FIM")
`;

const chave = (n) => `${n.path}|${n.mtime}|${n.size}`;

class Miniaturas {
  /**
   * @param {object} o
   * @param {string} o.dir     data folder
   * @param {object} o.index   IndexStore
   * @param {()=>string|null} o.letra  mounted drive letter (null = stop)
   */
  constructor({ dir, index, letra, log, onChange, powershell }) {
    this.dir = dir;
    this.index = index;
    this.letra = letra;
    this.log = log || (() => {});
    this.onChange = onChange || (() => {});
    this.ps = powershell || path.join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'WindowsPowerShell', 'v1.0', 'powershell.exe');
    this.arqFeitos = path.join(dir, 'thumbnails.json');
    this.feitos = new Map();
    try { for (const [k, t] of Object.entries(JSON.parse(fs.readFileSync(this.arqFeitos, 'utf8')))) if (Date.now() - t < VALIDADE) this.feitos.set(k, t); } catch {}
    this.prioridade = [];
    this.ativo = false;
    this.proc = null;
    this.atual = null;
    this._info = { feitos: 0, total: 0 };
  }

  iniciar(atraso = 45000) {
    if (this.ativo) return;
    this.ativo = true;
    clearTimeout(this._t1);
    this._t1 = setTimeout(() => this._ciclo(), atraso);
    this._t = setInterval(() => this._ciclo(), 10 * 60 * 1000); // new files
  }

  parar() {
    this.ativo = false;
    clearTimeout(this._t1); clearTimeout(this._t2); clearInterval(this._t);
    this._matar();
    this._salvar();
    this.onChange();
  }

  _matar() {
    const p = this.proc;
    this.proc = null;
    if (p && p.pid) { try { p.kill(); } catch {} spawn('taskkill', ['/PID', String(p.pid), '/T', '/F'], { windowsHide: true }).on('error', () => {}); }
  }

  /** The folder just opened: its files go first. */
  priorizar(arquivos) {
    if (!this.ativo) return;
    const novos = arquivos.filter((n) => n.type === 'file' && EXT.test(n.path) && !this.feitos.has(chave(n))).map((n) => n.path);
    if (!novos.length) return;
    const ja = new Set(novos);
    this.prioridade = novos.concat(this.prioridade.filter((p) => !ja.has(p))).slice(0, 500);
    if (!this.proc) { clearTimeout(this._t1); this._t1 = setTimeout(() => this._ciclo(), 3000); }
  }

  _candidatos() {
    const todos = [];
    for (const n of this.index.nodes.values()) if (n.type === 'file' && n.size > 0 && EXT.test(n.path)) todos.push(n);
    const pend = todos.filter((n) => !this.feitos.has(chave(n)));
    this._info = { feitos: todos.length - pend.length, total: todos.length };
    const porPath = new Map(pend.map((n) => [n.path, n]));
    const lote = [];
    for (const p of this.prioridade) { const n = porPath.get(p); if (n) { lote.push(n); porPath.delete(p); } if (lote.length >= LOTE) break; }
    this.prioridade = this.prioridade.filter((p) => porPath.has(p));
    if (lote.length < LOTE) {
      const resto = [...porPath.values()].sort((a, b) => (b.mtime || 0) - (a.mtime || 0)); // newest first
      lote.push(...resto.slice(0, LOTE - lote.length));
    }
    return lote;
  }

  async _ciclo() {
    if (!this.ativo || this.proc) return;
    const L = this.letra();
    if (!L) return;
    const lote = this._candidatos();
    this.onChange();
    if (!lote.length) return;
    const lista = path.join(this.dir, 'thumbnails-list.txt');
    const script = path.join(this.dir, 'thumbnails.ps1');
    try {
      await fsp.writeFile(script, SCRIPT, 'ascii');
      await fsp.writeFile(lista, lote.map((n) => `${L}:` + n.path.replace(/\//g, '\\')).join('\r\n'), 'utf8');
    } catch (e) { this.log('Thumbnails: could not prepare:', e.message); return; }

    const proc = spawn(this.ps, ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', script, '-Lista', lista], { windowsHide: true, stdio: ['ignore', 'pipe', 'ignore'] });
    this.proc = proc;
    try { os.setPriority(proc.pid, os.constants.priority.PRIORITY_BELOW_NORMAL); } catch {}
    let buf = '', ultimo = Date.now(), atual = -1;
    const marcar = (i) => { const n = lote[i]; if (n) { this.feitos.set(chave(n), Date.now()); this._info.feitos++; } };
    proc.stdout.on('data', (d) => {
      ultimo = Date.now();
      buf += d.toString();
      let k;
      while ((k = buf.indexOf('\n')) >= 0) {
        const linha = buf.slice(0, k).trim(); buf = buf.slice(k + 1);
        let m;
        if ((m = /^A (\d+)/.exec(linha))) { atual = Number(m[1]); this.atual = lote[atual] && lote[atual].path; }
        else if ((m = /^R (\d+)/.exec(linha))) { marcar(Number(m[1])); this.onChange(); }
      }
    });
    let acordar = null;
    const vigia = setInterval(() => {
      if (Date.now() - ultimo <= SEM_RESPOSTA) return;
      clearInterval(vigia);
      const i = Math.max(atual, 0);
      this.log('Thumbnails: file took too long, skipping:', (lote[i] && lote[i].path) || '?');
      marcar(i);
      this._matar();
      // a process stuck reading from the drive can take a while to exit: move on after 30 s
      setTimeout(() => acordar && acordar(), 30000);
    }, 10000);
    proc.on('error', () => {});
    await new Promise((r) => { acordar = r; proc.on('exit', r); });
    clearInterval(vigia);
    if (this.proc === proc) this.proc = null;
    this.atual = null;
    this._salvar();
    this.onChange();
    if (this.ativo && this.letra()) { clearTimeout(this._t2); this._t2 = setTimeout(() => this._ciclo(), 1500); }
  }

  /** Saves the list of files already done, in the background; writes never overlap (one more runs at the end if asked). */
  async _salvar() {
    if (this._gravando) { this._denovo = true; return; }
    this._gravando = true;
    try {
      do {
        this._denovo = false;
        const tmp = this.arqFeitos + '.tmp';
        await fsp.writeFile(tmp, JSON.stringify(Object.fromEntries(this.feitos)));
        await fsp.rename(tmp, this.arqFeitos);
      } while (this._denovo);
    } catch {} finally { this._gravando = false; }
  }

  info() { return { ativo: this.ativo, rodando: !!this.proc, feitos: this._info.feitos, total: this._info.total, atual: this.atual }; }
}

module.exports = { Miniaturas, EXT_MINIATURA: EXT };
