// Bridge to the Rust side (Tauri): the same window.api the Electron preload exposes,
// so app.js is shared. Every call goes through one command, "chamar", which answers {ok, data | error}.
(() => {
  const { invoke } = window.__TAURI__.core;
  const { listen } = window.__TAURI__.event;
  const nomes = ['estado', 'enviarCodigo', 'entrar', 'senha', 'qrIniciar', 'qrCancelar', 'pararReconexao', 'voltarLogin',
    'limparPrevias', 'montar', 'desmontar', 'instalarWinfsp', 'abrirUnidade', 'letras', 'backup', 'conversas', 'salvarSync',
    'sincronizar', 'buscarMudancas', 'reativarPasta', 'sair', 'abrirLink', 'abrirDados', 'salvarChaveApi', 'abrirTelegramApi',
    'atualizacaoVerificar', 'atualizacaoInstalar', 'atualizacaoAbrir', 'opcoes', 'salvarOpcoes', 'escolherPastaCache',
    'cifraLigar', 'cifraDesligar', 'cifraDesbloquear', 'cifraTrocar', 'contas', 'contaTrocar', 'contaAdicionar', 'contaRemover', 'mudarUnidade'];
  const api = {};
  for (const nome of nomes) {
    api[nome] = (...args) => invoke('chamar', { nome, args }).catch((e) => ({ ok: false, error: String(e) }));
  }
  api.aoErro = (fn) => { listen('erro', (e) => fn(e.payload)); };
  api.aoMudarEstado = (fn) => { listen('estado', (e) => fn(e.payload)); };
  api.aoMudarContas = (fn) => { listen('contas', (e) => fn(e.payload)); };
  window.api = api;
})();
