// Android bridge: the same window.api as the desktop's app/ui/api.js, so app.js is shared.
// Calls go to MainActivity (window.TeleDisk), which answers through window.__tdResposta.
// The engine has no events here: the state is read every second.
(() => {
  document.body.classList.add('android');
  const css = document.createElement('link');
  css.rel = 'stylesheet';
  css.href = 'android.css';
  document.head.appendChild(css);

  const espera = new Map();
  let n = 0;
  window.__tdResposta = (id, r) => {
    const f = espera.get(id);
    espera.delete(id);
    if (f) f(r && r.ok ? { ok: true, data: r.valor } : { ok: false, error: (r && r.erro) || 'Error' });
  };
  const chamar = (nome, args) => new Promise((res) => {
    const id = String(++n);
    espera.set(id, res);
    window.TeleDisk.chamar(id, nome, JSON.stringify(args));
  });

  const nomes = ['estado', 'enviarCodigo', 'entrar', 'senha', 'qrIniciar', 'qrCancelar', 'pararReconexao', 'voltarLogin',
    'limparPrevias', 'montar', 'desmontar', 'instalarWinfsp', 'abrirUnidade', 'letras', 'backup', 'conversas', 'salvarSync',
    'sincronizar', 'buscarMudancas', 'reativarPasta', 'sair', 'abrirLink', 'abrirDados', 'salvarChaveApi', 'abrirTelegramApi',
    'atualizacaoVerificar', 'atualizacaoInstalar', 'atualizacaoAbrir', 'opcoes', 'salvarOpcoes', 'escolherPastaCache',
    'cifraLigar', 'cifraDesligar', 'cifraDesbloquear', 'cifraTrocar', 'contas', 'contaTrocar', 'contaAdicionar', 'contaRemover', 'mudarUnidade',
    'abrirMeusArquivos'];
  const api = { abaInicial: 'tel' };
  for (const nome of nomes) api[nome] = (...args) => chamar(nome, args);
  api.aoErro = () => {};
  api.aoMudarContas = () => {};
  api.aoMudarEstado = (fn) => {
    const ler = async () => {
      const r = await chamar('estado', []);
      if (r.ok) { fn(r.data); pintar(r.data); }
      setTimeout(ler, 1000);
    };
    setTimeout(ler, 1000);
  };
  window.api = api;

  // ---------- phone only: the My Files (FTP) card ----------
  const $ = (id) => document.getElementById(id);
  let senha = '';
  function pintar(s) {
    const f = s.ftp || {};
    senha = f.senha || '';
    $('ftpHost').textContent = f.host || '127.0.0.1';
    $('ftpPorta').textContent = String(f.porta || '');
    $('ftpUsuario').textContent = f.usuario || '';
    $('ftpSenha').textContent = senha;
  }
  $('btMeusArquivos').onclick = () => api.abrirMeusArquivos();
  $('btCopiarSenha').onclick = () => {
    if (!senha) return;
    window.TeleDisk.copiar(senha);
    const t = $('toast');
    t.textContent = 'Password copied.';
    t.className = 'toast';
    setTimeout(() => t.classList.add('oculto'), 2500);
  };
})();
