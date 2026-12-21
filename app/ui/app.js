// TeleDisk interface (no Node: only window.api via preload)
const $ = (id) => document.getElementById(id);
const api = window.api;
let estado = null;
let telaAtual = 'unidade';
let aba = api.abaInicial || 'qr'; // the phone app starts on Phone: its own screen can't scan a QR code
let qrPedido = false;

const fmt = (b) => {
  if (!b) return '0 B';
  const u = ['B', 'KB', 'MB', 'GB', 'TB', 'PB'];
  const i = Math.min(Math.floor(Math.log(b) / Math.log(1024)), u.length - 1);
  return (b / 1024 ** i).toFixed(i ? 1 : 0) + ' ' + u[i];
};

function toast(msg, erro) {
  const t = $('toast');
  t.textContent = msg; t.className = 'toast' + (erro ? ' erro' : '');
  t.setAttribute('role', erro ? 'alert' : 'status');
  clearTimeout(toast.t); toast.t = setTimeout(() => t.classList.add('oculto'), erro ? 7000 : 3500);
}

async function chamar(botao, fn, ...args) {
  if (botao) botao.disabled = true;
  const erroEl = botao && botao.closest('.cartao') ? botao.closest('.cartao').querySelector('.erro-inline') : null;
  if (erroEl) erroEl.classList.add('oculto');
  try {
    const r = await api[fn](...args);
    if (!r.ok) { toast(r.error, true); if (erroEl) { erroEl.textContent = r.error; erroEl.classList.remove('oculto'); } return null; }
    return r.data === undefined ? true : r.data;
  } finally { if (botao) botao.disabled = false; }
}

function mostrar(id) {
  for (const s of document.querySelectorAll('.tela')) s.classList.toggle('oculto', s.id !== id);
}

let contaAtual = null; // the account the window shows (states of the others are ignored)
function render(s) {
  if (contaAtual && s.conta && s.conta !== contaAtual) return; // late state of the account we left
  if (s.conta) contaAtual = s.conta;
  if (!s.log) s.log = estado ? estado.log : []; // the log only comes when it changed
  estado = s;
  if (s.contas) renderContas(s.contas);
  const logado = s.status === 'conectado' || s.status === 'montado';
  document.querySelector('nav').classList.toggle('oculto', !logado);
  $('usuario').innerHTML = s.user ? `Signed in as<br><b></b>` : '';
  if (s.user) $('usuario').querySelector('b').textContent = s.user.name || s.user.phone;

  if (!logado) {
    // no key yet (public download) or the user asked to change it: the key screen comes first
    const pedeChave = !s.hasApi || (trocandoChave && ['desconectado', 'aguardando-qr'].includes(s.status));
    $('passoChave').classList.toggle('oculto', !pedeChave);
    $('btCancelarChave').classList.toggle('oculto', !s.hasApi);
    $('trocarChave').classList.toggle('oculto', pedeChave || !['desconectado', 'aguardando-qr'].includes(s.status));
    if (pedeChave) {
      mostrar('telaLogin');
      for (const id of ['passoReconectando', 'abas', 'passoQr', 'passoTel', 'passoCod', 'passoSenha']) $(id).classList.add('oculto');
      return renderResto(s, logado);
    }
    mostrar('telaLogin');
    const reconectando = s.status === 'reconectando';
    $('passoReconectando').classList.toggle('oculto', !reconectando);
    $('dicaReconectando').textContent = s.semRede ? 'No internet or Telegram did not respond. Retrying automatically... (your login is still saved)' : 'Using the saved login. You don\'t need to scan again.';
    const inicio = s.status === 'desconectado' || s.status === 'aguardando-qr';
    $('abas').classList.toggle('oculto', !inicio);
    $('passoQr').classList.toggle('oculto', !(inicio && aba === 'qr'));
    $('passoTel').classList.toggle('oculto', !(inicio && aba === 'tel'));
    $('passoCod').classList.toggle('oculto', s.status !== 'aguardando-codigo');
    $('passoSenha').classList.toggle('oculto', s.status !== 'aguardando-senha');
    $('dicaSenha').textContent = s.dicaSenha ? `Your password hint: ${s.dicaSenha}` : '';
    $('dicaSenha').classList.toggle('oculto', !s.dicaSenha);
    document.querySelectorAll('.aba').forEach((x) => x.classList.toggle('ativo', x.dataset.aba === aba));
    if (s.qr) { $('qrImg').src = s.qr.dataUrl; $('qrCarregando').classList.add('oculto'); }
    else { $('qrImg').removeAttribute('src'); $('qrCarregando').classList.remove('oculto'); }
    // The QR code starts on its own, no click needed
    if (s.hasApi && aba === 'qr' && s.status === 'desconectado' && !qrPedido) { qrPedido = true; api.qrIniciar(); }
    if (s.status === 'aguardando-qr') qrPedido = true;
  } else {
    qrPedido = false;
    mostrar({ unidade: 'telaUnidade', sync: 'telaSync', opcoes: 'telaOpcoes', registro: 'telaRegistro' }[telaAtual]);
    renderSync(s.sync);
  }
  renderResto(s, logado);
}

function renderResto(s, logado) {

  // drive panel
  const m = s.mounted;
  const win = s.plataforma === 'windows';
  const android = s.plataforma === 'android'; // the phone app: no mount, the drive is in the Files app
  $('disco').classList.toggle('montado', !!m);
  const vol = s.volume || 'TeleDisk';
  if (document.activeElement !== $('nomeUnidade')) $('nomeUnidade').value = vol;
  $('lblNome').classList.toggle('oculto', !logado || s.plataforma === 'linux'); // FUSE on Linux has no drive name
  $('discoTitulo').textContent = m ? (win ? `${vol} (${m.letter}:)` : vol) : vol;
  $('discoSub').textContent = android ? (!logado ? 'Disconnected' : s.servidor ? 'Ready — open it in the Files app or in My Files' : 'Starting...') : m ? (win ? 'Mounted — open it from File Explorer like a regular drive' : `Mounted at ${m.letter}`) : (logado ? 'Ready to mount' : 'Disconnected');
  // Linux/macOS: the drive is a folder, not a letter
  $('lblLetra').classList.toggle('oculto', !win);
  $('lblPasta').classList.toggle('oculto', win);
  if (!win && document.activeElement !== $('pastaMontagem')) $('pastaMontagem').value = m ? m.letter : (s.pastaMontagem || '');
  $('pastaMontagem').disabled = !!m;
  $('btAbrir').textContent = win ? 'Open in Explorer' : android ? 'Open in Files' : 'Open folder';
  $('avisoFuse').classList.toggle('oculto', s.fuse !== false);
  $('discoUso').textContent = `${fmt(s.stats.bytes)} used · unlimited space`;
  $('btMontar').classList.toggle('oculto', !!m);
  $('btAbrir').classList.toggle('oculto', !m);
  $('btDesmontar').classList.toggle('oculto', !m);
  $('letra').disabled = !logado;
  const sel = $('letra');
  const letras = [...new Set([...(m ? [m.letter] : []), ...s.freeLetters])].sort();
  const atual = m ? m.letter : (sel.value || s.letter);
  if (sel.dataset.l !== letras.join()) {
    sel.innerHTML = letras.map((L) => `<option value="${L}">${L}:</option>`).join('');
    sel.dataset.l = letras.join();
  }
  sel.value = letras.includes(atual) ? atual : (letras.includes(s.letter) ? s.letter : letras[letras.length - 1] || '');
  $('nArq').textContent = s.stats.files.toLocaleString('en-US');
  $('nPastas').textContent = s.stats.dirs.toLocaleString('en-US');
  $('nUso').textContent = fmt(s.stats.bytes);
  $('nModo').textContent = m ? (m.mode === 'rclone' ? 'Full' : 'Native') : '—';
  $('avisoWinfsp').classList.toggle('oculto', s.winfsp || !win);
  if (s.channel) $('nomeCanal').textContent = s.channel.title;
  const mi = s.miniaturas;
  $('infoMiniaturas').textContent = !mi || !mi.ligado ? 'Off.' : !s.mounted ? 'Starts when the drive is mounted.'
    : mi.total ? `${mi.feitos.toLocaleString('en-US')} of ${mi.total.toLocaleString('en-US')} ready${mi.rodando ? ' — preparing...' : mi.feitos >= mi.total ? ' ✓' : ''}` : (mi.ativo ? 'Starting...' : '');
  $('infoPrevias').textContent = s.previas ? `In use: ${fmt(s.previas.bytes)} of ${fmt(s.previas.limite)} (${s.previas.arquivos.toLocaleString('en-US')} previews)` : (s.cachePreviasMB === 0 ? 'Off: nothing is stored on disk.' : '');
  $('infoPastaCache').textContent = s.pastaCache || '';
  renderCifra(s.cifra);
  renderAtualizacao(s.atualizacao, s.versao, s.plataforma === 'android');

  renderStatus(s, logado);
  renderAtividade(s.activity);
  // the log is only redrawn when it changed and the Log screen is open
  const log = $('log');
  const txt = s.log.join('\n');
  if (telaAtual === 'registro' && log.dataset.txt !== txt) {
    const fim = log.scrollTop + log.clientHeight >= log.scrollHeight - 10;
    log.textContent = txt; log.dataset.txt = txt;
    if (fim) log.scrollTop = log.scrollHeight;
  }
}

const STATUS = {
  montado: ['ok', 'Drive mounted'], conectado: ['ok', 'Connected'], reconectando: ['espera', 'Reconnecting...'],
  'aguardando-qr': ['espera', 'Waiting for sign-in'], 'aguardando-codigo': ['espera', 'Waiting for code'], 'aguardando-senha': ['espera', 'Waiting for password'],
  desconectado: ['off', 'Signed out'],
};
function renderStatus(s, logado) {
  let [cls, txt] = STATUS[s.status] || ['off', s.status];
  if (s.semRede) { cls = 'erro'; txt = 'No connection'; }
  if (logado && s.plataforma === 'android' && s.servidor && !s.semRede) txt = 'Drive ready';
  else if (logado && s.mounted) txt = s.plataforma === 'windows' ? `Drive ${s.mounted.letter}: mounted` : 'Drive mounted';
  const el = $('statusPill');
  el.className = 'status ' + cls;
  el.querySelector('span').textContent = txt;
}

let atividadeAssin = '';
function renderAtividade(lista) {
  const assin = JSON.stringify(lista.map((a) => [a.id, a.done, a.total]));
  if (assin === atividadeAssin) return; // nothing moved: leave the DOM alone
  atividadeAssin = assin;
  const at = $('atividade');
  if (!lista.length) at.innerHTML = '<p class="vazio">No transfers right now.</p>';
  else {
    at.innerHTML = '';
    for (const a of lista) {
      const pct = a.total ? Math.min(100, (a.done / a.total) * 100) : 0;
      const el = document.createElement('div');
      el.className = 'item';
      el.innerHTML = `<span class="tipo"></span><span class="nome"></span><span></span><div class="barra"><i></i></div>`;
      el.querySelector('.barra i').style.width = pct.toFixed(1) + '%'; // set via CSSOM: the CSP forbids inline style attributes
      el.children[0].textContent = TIPO_TRANSFERENCIA[a.type] || a.type;
      el.children[1].textContent = a.name;
      el.children[2].textContent = a.total ? `${fmt(a.done)} / ${fmt(a.total)}` : fmt(a.done);
      at.appendChild(el);
    }
  }
}

const TIPO_TRANSFERENCIA = { baixando: 'Downloading', enviando: 'Uploading', recebendo: 'Receiving' };

// ---------- events ----------
document.querySelectorAll('.nav').forEach((b) => b.addEventListener('click', async () => {
  document.querySelectorAll('.nav').forEach((x) => x.classList.toggle('ativo', x === b));
  telaAtual = b.dataset.tela;
  if (telaAtual === 'opcoes') carregarOpcoes();
  if (telaAtual === 'sync' && !conversas && estado) carregarConversas();
  if (estado) render(estado);
}));

$('lnkRepo').onclick = (e) => { e.preventDefault(); api.abrirLink(); };
// The country code is required: "+1 555 000 0000" or "001 555 000 0000".
function normalizaTelefone(p) {
  const s = String(p || '').trim();
  if (!s.startsWith('+') && !s.startsWith('00')) return null;
  let d = s.replace(/[^0-9]/g, '');
  if (s.startsWith('00')) d = d.slice(2);
  if (d.length < 8 || d.length > 15) return null;
  return '+' + d;
}

const previa = () => { const v = $('tel').value.trim(); const n = normalizaTelefone(v); $('telPrevia').textContent = v ? (n ? 'The code will be sent to: ' + n : 'Incomplete number: start with + and the country code, e.g. +1 555 000 0000.') : ''; };
$('tel').addEventListener('input', previa);
document.querySelectorAll('.aba').forEach((b) => b.addEventListener('click', () => {
  aba = b.dataset.aba;
  document.querySelectorAll('.aba').forEach((x) => x.classList.toggle('ativo', x === b));
  if (aba === 'tel') { api.qrCancelar(); setTimeout(() => $('tel').focus(), 50); }
  else qrPedido = false; // go back to generating the QR
  if (estado) render(estado);
}));
api.aoErro((m) => { toast(m, true); qrPedido = aba === 'qr'; setTimeout(() => { qrPedido = false; if (estado) render(estado); }, 5000); });
$('btCodigo').onclick = async () => {
  const r = await chamar($('btCodigo'), 'enviarCodigo', $('tel').value);
  if (r) { $('dicaCod').textContent = r.viaApp ? 'The code arrived in the Telegram app (chat "Telegram").' : 'The code was sent by SMS.'; setTimeout(() => $('cod').focus(), 50); }
};
$('btVoltarTel').onclick = () => { aba = 'tel'; api.voltarLogin(); render({ ...estado, status: 'desconectado' }); };
$('btVoltarSenha').onclick = () => { qrPedido = false; $('senha').value = ''; api.voltarLogin(); render({ ...estado, status: 'desconectado' }); };
for (const ev of ['keydown', 'keyup']) {
  $('senha').addEventListener(ev, (e) => { if (e.getModifierState) $('capsSenha').classList.toggle('oculto', !e.getModifierState('CapsLock')); });
}
$('btEntrar').onclick = async () => {
  const r = await chamar($('btEntrar'), 'entrar', $('cod').value);
  if (r && !r.needPassword) toast('Connected! Mounting the drive...');
  if (r && r.needPassword) setTimeout(() => $('senha').focus(), 50);
};
$('btSenha').onclick = async () => {
  const r = await chamar($('btSenha'), 'senha', $('senha').value);
  $('senha').value = '';
  if (r) toast('Connected! Mounting the drive...');
};
for (const [inp, bt] of [['tel', 'btCodigo'], ['cod', 'btEntrar'], ['senha', 'btSenha']]) {
  $(inp).addEventListener('keydown', (e) => { if (e.key === 'Enter') $(bt).click(); });
}

$('btMontar').onclick = async () => {
  toast('Mounting the drive...');
  const alvo = estado && estado.plataforma !== 'windows' ? $('pastaMontagem').value : $('letra').value;
  if (await chamar($('btMontar'), 'montar', alvo)) toast(estado && estado.plataforma !== 'windows' ? 'Drive mounted! Open the folder.' : 'Drive mounted! Open File Explorer.');
};
$('btAbrir').onclick = () => api.abrirUnidade();
$('btOutraConta').onclick = () => { qrPedido = false; api.pararReconexao(); };
$('btWinfsp').onclick = async () => { toast('Installing WinFsp... confirm the Windows permission prompt.'); if (await chamar($('btWinfsp'), 'instalarWinfsp')) toast('WinFsp installed! The drive now accepts files of any size.'); };
$('btDesmontar').onclick = () => chamar($('btDesmontar'), 'desmontar');
$('letra').addEventListener('focus', () => api.letras());
// changing the letter saves it; a mounted drive moves to the new letter right away
$('letra').addEventListener('change', async () => {
  const l = $('letra').value;
  if (!estado || !l) return;
  const montado = !!estado.mounted;
  if (montado) toast(`Moving the drive to ${l}:...`);
  const r = await chamar($('letra'), 'mudarUnidade', { letter: l });
  if (r) { render(r); toast(montado ? `The drive is now ${l}:.` : `Saved: the drive will use ${l}:.`); }
});
async function renomearUnidade() {
  const n = $('nomeUnidade').value.trim();
  if (!estado || n === (estado.volume || 'TeleDisk')) return;
  const r = await chamar(null, 'mudarUnidade', { nome: n });
  if (r) { render(r); toast(`Drive renamed to "${r.volume}".`); }
  else $('nomeUnidade').value = estado.volume || 'TeleDisk';
}
$('nomeUnidade').addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); $('nomeUnidade').blur(); } });
$('nomeUnidade').addEventListener('change', renomearUnidade);

let pastaCacheEscolhida; // undefined = unchanged; '' = default
const modoEscolhido = () => (document.querySelector('input[name=modoEnvio]:checked') || {}).value || 'direto';
const atualizaModo = () => $('lblCache').classList.toggle('oculto', modoEscolhido() !== 'cache');
document.querySelectorAll('input[name=modoEnvio]').forEach((r) => r.addEventListener('change', atualizaModo));
async function carregarOpcoes() {
  const o = await chamar(null, 'opcoes');
  if (!o) return;
  $('optAutoMount').checked = o.autoMount;
  $('optAutoStart').checked = o.autoStart;
  $('optCache').value = o.cacheSizeGB;
  $('optMiniaturas').checked = o.miniaturas;
  document.querySelectorAll('input[name=modoEnvio]').forEach((r) => { r.checked = r.value === o.modoEnvio; });
  const sel = $('optPrevias');
  if (![...sel.options].some((x) => Number(x.value) === o.cachePreviasMB)) sel.add(new Option(`${o.cachePreviasMB} MB`, String(o.cachePreviasMB)));
  sel.value = String(o.cachePreviasMB);
  pastaCacheEscolhida = undefined;
  $('infoPastaCache').textContent = o.pastaCache;
  atualizaModo();
}
$('btPastaCache').onclick = async () => {
  const p = await chamar($('btPastaCache'), 'escolherPastaCache');
  if (p) { pastaCacheEscolhida = p; $('infoPastaCache').textContent = p + '  (click Save)'; }
};
$('btPastaPadrao').onclick = () => { pastaCacheEscolhida = ''; $('infoPastaCache').textContent = 'Default folder (click Save)'; };
$('btSalvarOpc').onclick = async () => {
  const o = { autoMount: $('optAutoMount').checked, autoStart: $('optAutoStart').checked, cacheSizeGB: Number($('optCache').value), miniaturas: $('optMiniaturas').checked, modoEnvio: modoEscolhido(), cachePreviasMB: Number($('optPrevias').value) };
  if (pastaCacheEscolhida !== undefined) o.pastaCache = pastaCacheEscolhida;
  const r = await chamar($('btSalvarOpc'), 'salvarOpcoes', o);
  if (!r) return;
  pastaCacheEscolhida = undefined;
  toast(r.remontar === 'feito' ? 'Settings saved. The drive was remounted with the new mode.' : r.remontar === 'depois' ? 'Settings saved. The new mode applies once uploads finish and the drive is mounted again.' : 'Settings saved.');
  carregarOpcoes();
};

// ---------- the user's own Telegram API key ----------
let trocandoChave = false;
$('lnkTelegramApi').onclick = (e) => { e.preventDefault(); api.abrirTelegramApi(); };
$('lnkTrocarChave').onclick = (e) => { e.preventDefault(); trocandoChave = true; api.qrCancelar(); if (estado) render(estado); setTimeout(() => $('apiId').focus(), 50); };
$('btCancelarChave').onclick = () => { trocandoChave = false; qrPedido = false; if (estado) render(estado); };
$('btSalvarChave').onclick = async () => {
  if (await chamar($('btSalvarChave'), 'salvarChaveApi', $('apiId').value, $('apiHash').value)) {
    $('apiId').value = ''; $('apiHash').value = '';
    trocandoChave = false; qrPedido = false;
    toast('API key saved. Now sign in with your Telegram account.');
  }
};
for (const id of ['apiId', 'apiHash']) $(id).addEventListener('keydown', (e) => { if (e.key === 'Enter') $('btSalvarChave').click(); });

// ---------- updates ----------
// the phone app installs updates through Android's installer: no restart, no drive to unmount
let atualizaNoCelular = false;
function renderAtualizacao(u, versao, celular) {
  atualizaNoCelular = celular;
  $('infoVersao').textContent = versao ? `You have TeleDisk ${versao}.` : '';
  const pronta = u && u.estado === 'pronto', disponivel = u && u.estado === 'disponivel';
  $('avisoAtualizacao').classList.toggle('oculto', !(pronta || disponivel));
  $('btAtualizarAgora').classList.toggle('oculto', !pronta);
  $('btBaixarAtualizacao').classList.toggle('oculto', !disponivel);
  $('btInstalarAtualizacao').classList.toggle('oculto', !pronta);
  for (const id of ['btAtualizarAgora', 'btInstalarAtualizacao']) $(id).textContent = celular ? 'Install update' : 'Restart and update';
  if (pronta) $('txtAtualizacao').textContent = celular ? `TeleDisk ${u.nova} is downloaded and ready to install.`
    : `TeleDisk ${u.nova} is ready. Restart to update (the drive is unmounted for a moment), or it installs the next time you quit TeleDisk.`;
  else if (disponivel) $('txtAtualizacao').textContent = celular ? `TeleDisk ${u.nova} is available. Tap Download (it is about 15 MB).`
    : `TeleDisk ${u.nova} is available. Download it from the Releases page.`;
  $('btVerificarAtualizacao').disabled = !u || ['verificando', 'baixando'].includes(u.estado);
  $('infoAtualizacao').textContent = !u ? 'Automatic updates only work in the installed or portable app, not in development mode.'
    : { verificando: 'Checking for updates...', atual: 'You have the latest version. TeleDisk checks for updates on its own every few hours.', baixando: `Downloading TeleDisk ${u.nova}... ${u.progresso}%`,
      pronto: celular ? `TeleDisk ${u.nova} is downloaded. Tap Install update.` : `TeleDisk ${u.nova} is downloaded and ready. Click Restart and update, or it installs the next time you quit TeleDisk.`,
      disponivel: celular ? `TeleDisk ${u.nova} is available. On mobile data it is only downloaded when you tap Download.` : `TeleDisk ${u.nova} is available to download.`,
      erro: `Could not check for updates: ${u.erro || 'unknown error'}. It will try again later.`, parado: 'TeleDisk checks for updates shortly after it starts.' }[u.estado] || '';
}
$('btVerificarAtualizacao').onclick = () => chamar($('btVerificarAtualizacao'), 'atualizacaoVerificar');
async function instalarAtualizacao(bt) {
  if (!atualizaNoCelular && !confirm('Restart TeleDisk now to install the update? The drive is unmounted and mounted again by the new version.')) return;
  await chamar(bt, 'atualizacaoInstalar');
}
$('btAtualizarAgora').onclick = () => instalarAtualizacao($('btAtualizarAgora'));
$('btInstalarAtualizacao').onclick = () => instalarAtualizacao($('btInstalarAtualizacao'));
$('btBaixarAtualizacao').onclick = () => api.atualizacaoAbrir();

// ---------- optional encryption ----------
function renderCifra(c) {
  if (!c) return;
  $('cifraNova').classList.toggle('oculto', c.existe);
  $('cifraDesbloq').classList.toggle('oculto', !c.precisaSenha);
  $('cifraAtiva').classList.toggle('oculto', !(c.existe && c.desbloqueada));
  if (document.activeElement !== $('optCifrar')) $('optCifrar').checked = c.ligado;
  $('cifraStatus').textContent = !c.existe ? 'Off.'
    : c.precisaSenha ? 'This account has encrypted files. Enter the password to open them on this computer.'
    : c.ligado ? '🔒 On: the next files you upload will be encrypted.' : 'Off for future uploads (files that are already encrypted still open).';
}
const limpaSenhas = () => ['cifraSenha1', 'cifraSenha2', 'cifraSenhaDesbloq', 'cifraAtual', 'cifraNova1', 'cifraNova2'].forEach((id) => { $(id).value = ''; });
$('btCifraLigar').onclick = async () => {
  if ($('cifraSenha1').value.length < 6) return toast('The password must be at least 6 characters.', true);
  if ($('cifraSenha1').value !== $('cifraSenha2').value) return toast('The two passwords do not match.', true);
  if (!confirm('Write this password down somewhere safe. If you forget it, nobody can open the encrypted files. Turn on encryption?')) return;
  if (await chamar($('btCifraLigar'), 'cifraLigar', $('cifraSenha1').value)) { limpaSenhas(); toast('Encryption turned on.'); }
};
$('btCifraDesbloq').onclick = async () => {
  if (await chamar($('btCifraDesbloq'), 'cifraDesbloquear', $('cifraSenhaDesbloq').value)) { limpaSenhas(); toast('Password accepted: encrypted files now open here.'); }
};
$('optCifrar').onchange = async () => {
  const r = await chamar(null, $('optCifrar').checked ? 'cifraLigar' : 'cifraDesligar', '');
  if (r) toast($('optCifrar').checked ? 'The next files will be encrypted.' : 'Encryption turned off for future uploads.');
};
$('btCifraTrocar').onclick = async () => {
  if ($('cifraNova1').value !== $('cifraNova2').value) return toast('The two new passwords do not match.', true);
  if (await chamar($('btCifraTrocar'), 'cifraTrocar', $('cifraAtual').value, $('cifraNova1').value)) { limpaSenhas(); toast('Password changed.'); }
};
$('btBackup').onclick = async () => { if (await chamar($('btBackup'), 'backup')) toast('Index saved to the channel.'); };
$('btDados').onclick = () => api.abrirDados();
$('btLimparPrevias').onclick = async () => { if (await chamar($('btLimparPrevias'), 'limparPrevias')) toast('Loading cache cleared.'); };
$('btSair').onclick = async () => {
  if (!confirm('Sign out? The drive will be unmounted. Your files stay in the Telegram channel.')) return;
  await chamar($('btSair'), 'sair');
};

// ---------- sync ----------
let conversas = null;
const quando = (t) => (t ? new Date(t).toLocaleString('en-US', { dateStyle: 'short', timeStyle: 'short' }) : '');
function renderSync(sy) {
  if (!sy) return;
  const st = $('syncStatus');
  if (sy.rodando) {
    const p = sy.progresso;
    st.textContent = p ? `Syncing "${p.conversa}"... ${p.vistos} checked, ${p.novos} new` : 'Syncing...';
  } else if (sy.ultimo) st.textContent = `Last sync: ${quando(sy.ultimo)} · ${sy.marcadas} chat(s) selected`;
  else st.textContent = sy.marcadas ? `${sy.marcadas} chat(s) selected. Click Sync now.` : 'Not synced yet. Select chats below and click Sync now.';
  $('syncBarra').classList.toggle('oculto', !sy.rodando);
  $('btSincronizar').disabled = !!sy.rodando;
  if (document.activeElement !== $('optSyncAuto')) $('optSyncAuto').checked = sy.auto;
  if (!agendaMexida) {
    $('syncModo').value = sy.modo;
    const si = $('syncIntervalo');
    if (![...si.options].some((x) => Number(x.value) === sy.intervaloMin)) si.add(new Option(`${sy.intervaloMin} minutes`, String(sy.intervaloMin)));
    si.value = String(sy.intervaloMin);
    $('syncHorario').value = sy.horario;
    atualizaAgenda();
  }
  $('syncProxima').textContent = !sy.auto ? 'Automatic sync is off.' : !sy.marcadas ? 'Select at least one chat for automatic sync to work.' : sy.proxima ? `Next sync: ${quando(Math.max(sy.proxima, Date.now()))}` : '';
  desenharPastas(sy.pastas || []);
}
let pastasAssin = '';
function desenharPastas(lista) {
  const assin = JSON.stringify(lista);
  if (assin === pastasAssin) return;
  pastasAssin = assin;
  const el = $('listaPastas');
  if (!lista.length) { el.innerHTML = '<p class="vazio">No folders yet. Create a folder in the drive or a private channel on Telegram.</p>'; return; }
  el.innerHTML = '';
  for (const p of lista) {
    const row = document.createElement('div');
    row.className = 'conv';
    row.innerHTML = '<span class="t"></span><span class="tag"></span>';
    row.querySelector('.t').textContent = p.path.slice(1) + (p.title && p.title !== p.path.slice(1) ? `  (channel "${p.title}")` : '');
    row.querySelector('.tag').textContent = p.apagado ? 'channel deleted on Telegram' : p.off ? 'removed from the drive' : `${p.arquivos} file(s) · synced`;
    if (p.off && !p.apagado) {
      const b = document.createElement('button');
      b.className = 'sec'; b.textContent = 'Bring back';
      b.onclick = async () => { if (await chamar(b, 'reativarPasta', p.chave)) toast('Folder is back in the drive. Files will appear gradually.'); };
      row.appendChild(b);
    }
    el.appendChild(row);
  }
}
const rotulo = { salvas: 'Saved Messages', canal: 'Channel', grupo: 'Group' };
function desenharConversas() {
  const lista = $('listaConv');
  const f = $('filtroConv').value.trim().toLowerCase();
  lista.innerHTML = '';
  const mostrar = conversas.filter((c) => !f || c.title.toLowerCase().includes(f));
  if (!mostrar.length) { lista.innerHTML = '<p class="vazio">No chats found.</p>'; return; }
  for (const c of mostrar) {
    const el = document.createElement('label');
    el.className = 'conv';
    el.innerHTML = '<input type="checkbox"><span class="t"></span><span class="tag"></span>';
    el.querySelector('input').checked = c.on;
    el.querySelector('input').onchange = (e) => { c.on = e.target.checked; };
    el.querySelector('.t').textContent = c.title;
    el.querySelector('.tag').textContent = [rotulo[c.kind], c.kind !== 'salvas' && c.criador ? 'yours' : '', c.jaSincronizada ? 'synced' : ''].filter(Boolean).join(' · ');
    lista.appendChild(el);
  }
}
async function carregarConversas() {
  $('listaConv').innerHTML = '<p class="vazio">Loading your chats...</p>';
  const r = await chamar(null, 'conversas');
  if (!r) { $('listaConv').innerHTML = '<p class="vazio">Could not load your chats.</p>'; return; }
  conversas = r;
  desenharConversas();
}
const escolha = () => (conversas || []).map(({ key, title, kind, ref, on }) => ({ key, title, kind, ref, on }));
$('filtroConv').addEventListener('input', () => conversas && desenharConversas());
$('btMarcarMeus').onclick = () => { if (!conversas) return; conversas.forEach((c) => { c.on = c.kind === 'salvas' || c.criador; }); desenharConversas(); };
$('btDesmarcar').onclick = () => { if (!conversas) return; conversas.forEach((c) => { c.on = false; }); desenharConversas(); };
$('btSalvarConv').onclick = async () => { if (conversas && await chamar($('btSalvarConv'), 'salvarSync', { conversas: escolha() })) toast('Selection saved.'); };
$('optSyncAuto').onchange = () => chamar(null, 'salvarSync', { conversas: [], auto: $('optSyncAuto').checked });
let agendaMexida = false;
function atualizaAgenda() {
  $('lblIntervalo').classList.toggle('oculto', $('syncModo').value !== 'intervalo');
  $('lblHorario').classList.toggle('oculto', $('syncModo').value !== 'horario');
}
for (const id of ['syncModo', 'syncIntervalo', 'syncHorario']) $(id).addEventListener('input', () => { agendaMexida = true; atualizaAgenda(); });
$('btSalvarAgenda').onclick = async () => {
  const r = await chamar($('btSalvarAgenda'), 'salvarSync', { conversas: [], auto: $('optSyncAuto').checked, modo: $('syncModo').value, intervaloMin: Number($('syncIntervalo').value), horario: $('syncHorario').value });
  if (r) { agendaMexida = false; toast($('syncModo').value === 'horario' ? `Schedule saved: every day at ${$('syncHorario').value}.` : 'Schedule saved.'); }
};
$('btSincronizar').onclick = async () => {
  if (conversas && !(await chamar($('btSincronizar'), 'salvarSync', { conversas: escolha() }))) return;
  if (conversas && !conversas.some((c) => c.on)) return toast('Select at least one chat.', true);
  if (await chamar($('btSincronizar'), 'sincronizar')) toast('Syncing... files will appear in the Telegram folder of the drive.');
};
$('btBuscar').onclick = async () => {
  const r = await chamar($('btBuscar'), 'buscarMudancas');
  if (r !== null) toast(r === true ? 'Changes from the other computer applied.' : 'Everything is already up to date.');
};

// ---------- several accounts ----------
let contasAssin = '';
function renderContas(lista) {
  const assin = JSON.stringify(lista);
  if (assin === contasAssin) return;
  contasAssin = assin;
  const sel = $('contaSel');
  sel.innerHTML = '';
  for (const c of lista) {
    const quem = c.nome || (c.status === 'reconectando' ? 'Signing in...' : 'Not signed in');
    const onde = c.unidade ? c.unidade.replace(/\\$/, '') : c.volume;
    const o = new Option(`${quem} · ${onde}`, c.id);
    o.title = `${quem} — drive "${c.volume}"${c.unidade ? ' at ' + c.unidade : ''}`;
    sel.add(o);
  }
  const ativa = lista.find((c) => c.ativa) || lista[0];
  if (ativa) sel.value = ativa.id;
  $('btContaRemover').classList.toggle('oculto', !ativa || ativa.id === 'main');
  $('contaRepetida').classList.toggle('oculto', !ativa || !ativa.repetida);
}
// the window now shows another account: forget what belonged to the previous one
function contaMudou(s) {
  contaAtual = s.conta;
  qrPedido = false; aba = 'qr'; trocandoChave = false;
  conversas = null; atividadeAssin = ''; pastasAssin = '';
  $('log').dataset.txt = '';
  $('listaConv').innerHTML = '<p class="vazio">Open this tab while connected to load your chats.</p>';
  estado = null;
  render(s);
  if (telaAtual === 'opcoes') carregarOpcoes();
  if (telaAtual === 'sync' && ['conectado', 'montado'].includes(s.status)) carregarConversas();
}
$('contaSel').onchange = async () => {
  const s = await chamar(null, 'contaTrocar', $('contaSel').value);
  if (s) contaMudou(s);
};
$('btContaNova').onclick = async () => {
  const s = await chamar($('btContaNova'), 'contaAdicionar');
  if (s) { contaMudou(s); toast('New account added. Sign in with another Telegram account: it gets its own drive.'); }
};
$('btContaRemover').onclick = async () => {
  const c = (estado && estado.contas || []).find((x) => x.ativa);
  if (!c || c.id === 'main') return;
  if (!confirm(`Remove the account "${c.nome || c.volume}" from TeleDisk on this computer? Its drive is unmounted and it is signed out. Its files stay in its Telegram channel.`)) return;
  const s = await chamar($('btContaRemover'), 'contaRemover', c.id);
  if (s) { contaMudou(s); toast('Account removed.'); }
};
api.aoMudarContas((lista) => { renderContas(lista); if (estado) estado.contas = lista; });

api.aoMudarEstado(render);
chamar(null, 'estado').then((s) => s && render(s));
