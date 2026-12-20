//! Wires everything together: Telegram + index + local server + drive mount (port of src/engine.js).
//! The state it reports has the same shape as the JS version's, so the same window works on top of it.

use crate::cifra;
use crate::cofre_local::CofreLocal;
use crate::index::{now_ms, IndexJson, IndexStore, Part};
use crate::pastas::{Ctx, Pastas};
use std::sync::atomic::{AtomicBool, Ordering};
use crate::mount::{self, Mounter, Opcoes as OpcoesMontagem};
use crate::sessao::Sessao;
use crate::tg::{Canal, Passo, Tg, Usuario};
use crate::webdav::{DriveServer, Ganchos};
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::Notify;

/// Saved settings (config.json). Secrets are sealed with the local key (see `cofre_local`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_id: Option<String>,
    /// Sealed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<Canal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub letter: Option<String>,
    /// Linux/macOS: folder where the drive is mounted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pasta_montagem: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_size_gb: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modo_envio: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pasta_cache: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_backup_msg_id: Option<i64>,
    /// The channel was once cleared of old index backups and "pinned" notices (see `limpar_canal`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub canal_limpo: bool,
    /// Sealed master key of the file encryption.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chave_cifra: Option<String>,
    #[serde(default)]
    pub cifrar: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_mount: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_start: Option<bool>,
    /// Sync schedule: on/off, "intervalo" (every N minutes) or "horario" (daily at HH:MM)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_auto: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_modo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_intervalo_min: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_horario: Option<String>,
    /// Port for the Telegram connection instead of 443 (80 or 5222), for networks that block it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tg_porta: Option<u16>,
    /// Name of the drive in Explorer / Finder (default "TeleDisk"); each extra account has its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Turns Telegram / internal errors into messages for people.
pub fn traduz(e: &anyhow::Error) -> String {
    let m = e.to_string();
    if m.contains("FLOOD") {
        let s: u64 = m.split("value: ").nth(1).and_then(|x| x.trim_end_matches(')').parse().ok()).unwrap_or(0);
        let quando = if s >= 3600 {
            format!("about {} hour(s)", s.div_ceil(3600))
        } else if s >= 60 {
            format!("about {} minute(s)", s.div_ceil(60))
        } else if s > 0 {
            format!("{s} seconds")
        } else {
            "a few minutes".into()
        };
        return format!("Too many attempts: Telegram blocked new tries for {quando}. Wait, then try again.");
    }
    let mapa = [
        ("PHONE_NUMBER_INVALID", "Invalid phone number. Include the country code, e.g. +1 555 000 0000"),
        ("PHONE_CODE_INVALID", "Wrong code."),
        ("PHONE_CODE_EXPIRED", "The code expired. Request a new one."),
        ("PASSWORD_HASH_INVALID", "Wrong two-step verification password."),
        ("API_ID_INVALID", "Telegram rejected this API key (api_id / api_hash). Check both values at my.telegram.org > API development tools and enter them again."),
        ("PHONE_NUMBER_BANNED", "Telegram has banned this number."),
    ];
    for (k, v) in mapa {
        if m.contains(k) {
            return v.into();
        }
    }
    m
}

/// The country code is required: "+1 555 000 0000" or "001 555 000 0000".
pub fn normaliza_telefone(p: &str) -> Result<String> {
    let s = p.trim();
    let erro = || anyhow!("Incomplete number. Start with + and the country code, e.g. +1 555 000 0000");
    if !s.starts_with('+') && !s.starts_with("00") {
        return Err(erro());
    }
    let mut d: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    if s.starts_with("00") {
        d = d[2..].to_string();
    }
    if d.len() < 8 || d.len() > 15 {
        return Err(erro());
    }
    Ok(format!("+{d}"))
}

async fn com_tempo<T>(f: impl std::future::Future<Output = Result<T>>, s: u64) -> Result<T> {
    tokio::time::timeout(Duration::from_secs(s), f).await.map_err(|_| anyhow!("timed out"))?
}

type OnState = Box<dyn Fn(Value) + Send + Sync>;
type LogFn = Box<dyn Fn(&str) + Send + Sync>;

struct Estado {
    status: &'static str,
    sem_rede: bool,
    user: Option<Usuario>,
    qr: Option<Value>,
    dica_senha: String,
    letras: Vec<String>,
    log: VecDeque<String>,
    log_ver: u64,
    ultima_busca: Option<i64>,
}

pub struct Engine {
    pub data_dir: PathBuf,
    config_file: PathBuf,
    pub config: Mutex<Config>,
    cofre: CofreLocal,
    pub index: Arc<Mutex<IndexStore>>,
    tg: Mutex<Option<Arc<Tg>>>,
    server: Mutex<Option<Arc<DriveServer>>>,
    pub mounter: Mounter,
    st: Mutex<Estado>,
    on_state: Mutex<Option<OnState>>,
    emit_pendente: Mutex<bool>,
    qr_cancel: Mutex<Option<Arc<Notify>>>,
    acordar: Notify,
    fila: tokio::sync::Mutex<()>,
    salvar_index: Arc<Notify>,
    backup_agendado: Mutex<Option<tokio::task::JoinHandle<()>>>,
    timers: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    eu: Mutex<Weak<Engine>>,
    pub versao: String,
    canal_perdido: std::sync::atomic::AtomicBool,
    /// folders = channels
    pastas: Pastas,
    pastas_timer: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Sync of chats: running, progress, stop request, schedule bookkeeping
    sync_rodando: AtomicBool,
    sync_prog: Mutex<Option<Value>>,
    parando: AtomicBool,
    inicio_timers: Mutex<i64>,
    ultima_auto: Mutex<i64>,
    pub log_externo: Mutex<Option<LogFn>>,
}

/// Hooks given to the WebDAV server (holds a weak link: the engine owns the server).
struct GanchosEngine(Weak<Engine>);
impl Ganchos for GanchosEngine {
    fn mudou(&self) {
        if let Some(e) = self.0.upgrade() {
            e.index_mudou();
        }
    }
    fn log(&self, linha: String) {
        if let Some(e) = self.0.upgrade() {
            e.log(linha);
        }
    }
    fn atividade(&self) {
        if let Some(e) = self.0.upgrade() {
            e.emit();
        }
    }
    fn chave_cifra(&self) -> Option<cifra::Key> {
        let e = self.0.upgrade()?;
        if !e.config.lock().unwrap().cifrar {
            return None;
        }
        let tg = e.tg.lock().unwrap().clone()?;
        let k = *tg.chave.lock().unwrap();
        k
    }
    fn pasta_pendente(&self, p: &str) {
        if let Some(e) = self.0.upgrade() {
            e.pasta_pendente(p);
        }
    }
}

impl Engine {
    pub fn new(data_dir: PathBuf, rclone: PathBuf, versao: &str) -> Result<Arc<Engine>> {
        std::fs::create_dir_all(&data_dir)?;
        let config_file = data_dir.join("config.json");
        let config: Config = std::fs::read(&config_file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let cofre = CofreLocal::abrir(&data_dir, &conta_chaveiro(&data_dir))?;
        let cache = PathBuf::from(config.pasta_cache.clone().unwrap_or_else(|| data_dir.to_string_lossy().into_owned())).join("cache");
        let e = Arc::new_cyclic(|w: &Weak<Engine>| {
            let w2 = w.clone();
            Engine {
                index: Arc::new(Mutex::new(IndexStore::new(data_dir.join("index.json")))),
                data_dir: data_dir.clone(),
                config_file,
                config: Mutex::new(config),
                cofre,
                tg: Mutex::new(None),
                server: Mutex::new(None),
                mounter: Mounter::new(rclone, cache, Arc::new(move |l| {
                    if let Some(e) = w2.upgrade() {
                        e.log(l);
                    }
                })),
                st: Mutex::new(Estado { status: "desconectado", sem_rede: false, user: None, qr: None, dica_senha: String::new(), letras: vec![], log: VecDeque::new(), log_ver: 0, ultima_busca: None }),
                on_state: Mutex::new(None),
                emit_pendente: Mutex::new(false),
                qr_cancel: Mutex::new(None),
                acordar: Notify::new(),
                fila: tokio::sync::Mutex::new(()),
                salvar_index: Arc::new(Notify::new()),
                backup_agendado: Mutex::new(None),
                timers: Mutex::new(vec![]),
                eu: Mutex::new(w.clone()),
                versao: versao.to_string(),
                canal_perdido: std::sync::atomic::AtomicBool::new(false),
                pastas: Pastas::default(),
                pastas_timer: Mutex::new(None),
                sync_rodando: AtomicBool::new(false),
                sync_prog: Mutex::new(None),
                parando: AtomicBool::new(false),
                inicio_timers: Mutex::new(0),
                ultima_auto: Mutex::new(0),
                log_externo: Mutex::new(None),
            }
        });
        if !e.cofre.no_chaveiro && !cfg!(target_os = "android") {
            e.log("No system keychain found: the login is protected by a key file in the data folder.".into());
        }
        e.index.lock().unwrap().load();
        // background saver: writes the index at most about once a second, off the request path
        let w = Arc::downgrade(&e);
        let aviso = Arc::clone(&e.salvar_index);
        tokio::spawn(async move {
            loop {
                aviso.notified().await;
                tokio::time::sleep(Duration::from_secs(1)).await;
                let Some(e) = w.upgrade() else { return };
                let (arq, dados) = {
                    let ix = e.index.lock().unwrap();
                    (ix.file.clone(), serde_json::to_vec(&ix.to_json()))
                };
                if let Ok(d) = dados {
                    let _ = tokio::task::spawn_blocking(move || crate::index::write_atomic(&arq, &d)).await;
                }
            }
        });
        Ok(e)
    }

    fn eu(&self) -> Arc<Engine> {
        self.eu.lock().unwrap().upgrade().expect("engine alive")
    }

    pub fn ao_mudar_estado(&self, f: impl Fn(Value) + Send + Sync + 'static) {
        *self.on_state.lock().unwrap() = Some(Box::new(f));
    }

    pub fn log(&self, linha: String) {
        let l = format!("[{}] {linha}", chrono::Local::now().format("%H:%M:%S"));
        if let Some(f) = self.log_externo.lock().unwrap().as_ref() {
            f(&l);
        }
        {
            let mut st = self.st.lock().unwrap();
            st.log.push_back(l);
            if st.log.len() > 300 {
                st.log.pop_front();
            }
            st.log_ver += 1;
        }
        self.emit();
    }

    /// Sends the state to the window at most every 100 ms.
    pub fn emit(&self) {
        {
            let mut p = self.emit_pendente.lock().unwrap();
            if *p {
                return;
            }
            *p = true;
        }
        let e = self.eu();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            *e.emit_pendente.lock().unwrap() = false;
            let s = e.state();
            if let Some(f) = e.on_state.lock().unwrap().as_ref() {
                f(s);
            }
        });
    }

    fn set_status(&self, s: &'static str) {
        self.st.lock().unwrap().status = s;
        self.emit();
    }
    pub fn status(&self) -> &'static str {
        self.st.lock().unwrap().status
    }

    pub fn save_config(&self) {
        let c = self.config.lock().unwrap().clone();
        if let Ok(b) = serde_json::to_vec_pretty(&c) {
            if let Err(e) = crate::index::write_atomic(&self.config_file, &b) {
                self.log(format!("Could not save the settings: {e}"));
            }
        }
    }

    /// The Telegram API key (to give a new account on this computer the same one).
    pub fn chave_api(&self) -> Option<(i32, String)> {
        self.api()
    }

    /// Who is signed in and where the drive is: for the account list (cheap).
    /// Port and token of the local WebDAV server (for a client in this app, e.g. Android's documents provider).
    pub fn webdav_local(&self) -> Option<(u16, String)> {
        let s = self.server.lock().unwrap().clone()?;
        let port = *s.port.lock().unwrap();
        Some((port, s_token(&s)))
    }

    pub fn resumo(&self) -> Value {
        let (status, user, uid) = {
            let st = self.st.lock().unwrap();
            (st.status, st.user.as_ref().map(|u| if u.name.is_empty() { u.phone.clone() } else { u.name.clone() }), st.user.as_ref().map(|u| u.id.clone()))
        };
        let c = self.config.lock().unwrap();
        json!({
            "status": status,
            "nome": user,
            "uid": uid,
            "unidade": self.mounter.caminho(),
            "letter": c.letter.clone().unwrap_or_else(|| "T".into()),
            "volume": c.volume.clone().unwrap_or_else(|| "TeleDisk".into()),
        })
    }

    fn api(&self) -> Option<(i32, String)> {
        let c = self.config.lock().unwrap();
        let id: i32 = c.api_id.as_ref()?.parse().ok()?;
        let hash = String::from_utf8(self.cofre.abrir_selado(c.api_hash.as_ref()?).ok()?).ok()?;
        Some((id, hash))
    }

    fn tg(&self) -> Result<Arc<Tg>> {
        self.tg.lock().unwrap().clone().ok_or_else(|| anyhow!("Connect to Telegram first."))
    }

    fn sessao_arquivo(&self) -> PathBuf {
        self.data_dir.join("session.dat")
    }

    fn novo_cliente(&self, limpo: bool) -> Result<Arc<Tg>> {
        if let Some(t) = self.tg.lock().unwrap().take() {
            t.desconectar();
        }
        let (id, hash) = self.api().ok_or_else(|| anyhow!("Telegram API key not configured."))?;
        let porta = self.config.lock().unwrap().tg_porta;
        let s = Arc::new(Sessao::abrir(self.sessao_arquivo(), self.cofre.clone()).com_porta(porta));
        if limpo {
            s.apagar();
        }
        let tg = Tg::conectar(id, &hash, s);
        *self.tg.lock().unwrap() = Some(Arc::clone(&tg));
        self.carregar_chave();
        Ok(tg)
    }

    // ---------- State for the window ----------
    pub fn state(&self) -> Value {
        let sync = self.sync_info();
        let stats = self.index.lock().unwrap().stats();
        let cifra = self.cifra_info();
        let atividade: Vec<Value> = self
            .server
            .lock()
            .unwrap()
            .as_ref()
            .map(|s| s.atividades().into_iter().filter(|a| a.kind != "baixando" || a.done >= 8 * 1024 * 1024).map(|a| serde_json::to_value(a).unwrap()).collect())
            .unwrap_or_default();
        let c = self.config.lock().unwrap().clone();
        let st = self.st.lock().unwrap();
        let montado = self.mounter.alvo().map(|a| json!({ "letter": a, "mode": self.mounter.modo() }));
        json!({
            "status": st.status,
            "semRede": st.sem_rede,
            "user": st.user,
            "hasApi": c.api_id.is_some() && c.api_hash.is_some(),
            "apiPropria": true,
            "qr": st.qr,
            "dicaSenha": if st.status == "aguardando-senha" { st.dica_senha.clone() } else { String::new() },
            "channel": c.channel.as_ref().map(|c| json!({ "title": c.title })),
            "mounted": montado,
            "letter": c.letter.clone().unwrap_or_else(|| "T".into()),
            "volume": c.volume.clone().unwrap_or_else(|| "TeleDisk".into()),
            "pastaMontagem": c.pasta_montagem.clone().unwrap_or_else(mount::pasta_padrao),
            "plataforma": std::env::consts::OS,
            "cacheSizeGB": c.cache_size_gb.unwrap_or(10),
            "modoEnvio": if c.modo_envio.as_deref() == Some("cache") { "cache" } else { "direto" },
            "pastaCache": c.pasta_cache.clone().unwrap_or_else(|| self.data_dir.to_string_lossy().into_owned()),
            "cachePreviasMB": 0,
            "cifra": cifra,
            "freeLetters": st.letras,
            "winfsp": mount::winfsp_instalado(),
            "fuse": mount::fuse_disponivel(),
            "rclone": self.mounter.tem_rclone(),
            "stats": stats,
            "activity": atividade,
            "log": st.log.iter().rev().take(80).rev().cloned().collect::<Vec<_>>(),
            "logVer": st.log_ver,
            "atualizacao": Value::Null,
            "versao": self.versao,
            "dataDir": self.data_dir,
            "sync": sync,
            "previas": Value::Null,
            "miniaturas": { "ligado": false },
            "nativo": "rust",
        })
    }

    // ---------- Optional file encryption ----------
    fn cofre_conta(&self) -> Option<cifra::Cofre> {
        self.index.lock().unwrap().meta.get("cifra").and_then(|v| serde_json::from_value(v.clone()).ok())
    }

    fn carregar_chave(&self) {
        let Some(tg) = self.tg.lock().unwrap().clone() else { return };
        let mut k = None;
        if let Some(sel) = self.config.lock().unwrap().chave_cifra.clone() {
            if let Ok(b) = self.cofre.abrir_selado(&sel) {
                if let Ok(key) = <[u8; 32]>::try_from(b.as_slice()) {
                    let ok = self.cofre_conta().map(|c| c.id.is_empty() || c.id == cifra::id_chave(&key)).unwrap_or(true);
                    if ok {
                        k = Some(key);
                    }
                }
            }
        }
        *tg.chave.lock().unwrap() = k;
    }

    fn cifra_info(&self) -> Value {
        let existe = self.index.lock().unwrap().meta.contains_key("cifra");
        let tem = self.tg.lock().unwrap().as_ref().is_some_and(|t| t.chave.lock().unwrap().is_some());
        json!({ "ligado": self.config.lock().unwrap().cifrar && tem, "existe": existe, "desbloqueada": tem, "precisaSenha": existe && !tem })
    }

    fn guardar_chave(&self, k: cifra::Key) -> Result<()> {
        self.config.lock().unwrap().chave_cifra = Some(self.cofre.selar(&k));
        *self.tg()?.chave.lock().unwrap() = Some(k);
        Ok(())
    }

    pub async fn cifra_ligar(&self, senha: &str) -> Result<Value> {
        let tg = self.tg()?;
        let _ = self.buscar_mudancas().await; // another PC may have already created the key
        let atual = *tg.chave.lock().unwrap();
        let k = match (self.cofre_conta(), atual) {
            (Some(_), Some(k)) if senha.is_empty() => k,
            (Some(c), _) => cifra::abrir_cofre(&c, senha)?,
            (None, _) => {
                let (k, c) = cifra::criar_cofre(senha)?;
                self.index.lock().unwrap().meta.insert("cifra".into(), serde_json::to_value(c)?);
                self.index_mudou();
                self.log("Encryption key created. Keep the password: without it nobody can open the encrypted files.".into());
                k
            }
        };
        self.guardar_chave(k)?;
        self.config.lock().unwrap().cifrar = true;
        self.save_config();
        self.log("Encryption on: the next files uploaded will be encrypted.".into());
        Ok(self.cifra_info())
    }

    pub fn cifra_desligar(&self) -> Value {
        self.config.lock().unwrap().cifrar = false;
        self.save_config();
        self.log("Encryption off for future uploads (files that are already encrypted still open).".into());
        self.cifra_info()
    }

    pub fn cifra_desbloquear(&self, senha: &str) -> Result<Value> {
        let c = self.cofre_conta().ok_or_else(|| anyhow!("No encrypted files in this account."))?;
        self.guardar_chave(cifra::abrir_cofre(&c, senha)?)?;
        self.save_config();
        self.log("Encryption password accepted: encrypted files now open on this computer.".into());
        Ok(self.cifra_info())
    }

    pub fn cifra_trocar(&self, atual: &str, nova: &str) -> Result<Value> {
        let c = self.cofre_conta().ok_or_else(|| anyhow!("Encryption has not been turned on yet."))?;
        let k = cifra::abrir_cofre(&c, atual)?;
        let novo = cifra::embrulhar(&k, nova)?;
        self.index.lock().unwrap().meta.insert("cifra".into(), serde_json::to_value(novo)?);
        self.index_mudou();
        self.guardar_chave(k)?;
        self.save_config();
        self.log("Encryption password changed.".into());
        Ok(self.cifra_info())
    }

    // ---------- API key and login ----------
    /// The user's own Telegram app key (public downloads ship without one). Only while signed out.
    pub fn salvar_chave_api(&self, api_id: &str, api_hash: &str) -> Result<()> {
        let id = api_id.trim();
        let hash = api_hash.trim().to_lowercase();
        if id.len() < 3 || id.len() > 12 || !id.chars().all(|c| c.is_ascii_digit()) {
            bail!("The api_id is a number (usually 5 to 10 digits). Copy it from my.telegram.org > API development tools.");
        }
        if hash.len() != 32 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
            bail!("The api_hash has 32 characters (0-9 and a-f). Copy it from my.telegram.org > API development tools.");
        }
        if !["desconectado", "aguardando-qr"].contains(&self.status()) {
            bail!("Sign out first to change the API key.");
        }
        self.qr_cancelar();
        if let Some(t) = self.tg.lock().unwrap().take() {
            t.desconectar();
        }
        {
            let mut c = self.config.lock().unwrap();
            c.api_id = Some(id.to_string());
            c.api_hash = Some(self.cofre.selar(hash.as_bytes()));
        }
        self.save_config();
        self.log(format!("Telegram API key saved (api_id {id})."));
        Ok(())
    }

    /// On app start: signs in with the saved login. Without internet it retries by itself until it works.
    pub async fn resume(&self) -> bool {
        let tem_sessao = Sessao::abrir(self.sessao_arquivo(), self.cofre.clone()).tem_chave();
        if self.api().is_none() || !tem_sessao {
            self.log(format!("No saved login (key: {}, session: {}). Showing the login screen.", if self.api().is_some() { "ok" } else { "missing" }, if tem_sessao { "ok" } else { "empty" }));
            self.set_status("desconectado");
            return false;
        }
        self.log("Signing in with the saved login...".into());
        self.set_status("reconectando");
        let mut t = 0u64;
        while self.status() == "reconectando" {
            let r: Result<bool> = async {
                let tg = self.novo_cliente(false)?;
                com_tempo(tg.sessao_valida(), 25).await
            }
            .await;
            match r {
                Ok(false) => {
                    self.log("Telegram ended this session (removed under Devices?). Sign in again.".into());
                    Sessao::abrir(self.sessao_arquivo(), self.cofre.clone()).apagar();
                    self.set_status("desconectado");
                    return false;
                }
                Ok(true) => {
                    if self.status() != "reconectando" {
                        return false;
                    }
                    match self.depois_do_login().await {
                        Ok(()) => return true,
                        Err(e) => self.log(format!("Sign-in did not finish ({}).", traduz(&e))),
                    }
                }
                Err(e) => self.log(format!("No connection to Telegram ({}).", traduz(&e))),
            }
            if self.status() != "reconectando" {
                return false;
            }
            let seg = (5 * (t + 1)).min(30);
            t += 1;
            self.st.lock().unwrap().sem_rede = true;
            self.log(format!("Retrying in {seg}s..."));
            tokio::select! {
                _ = self.acordar.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(seg)) => {}
            }
        }
        self.st.lock().unwrap().sem_rede = false;
        false
    }

    /// "Sign in with another account" while reconnecting.
    pub fn parar_reconexao(&self) {
        if self.status() != "reconectando" {
            return;
        }
        self.st.lock().unwrap().sem_rede = false;
        self.set_status("desconectado");
        self.acordar.notify_waiters();
        if let Some(t) = self.tg.lock().unwrap().take() {
            t.desconectar();
        }
    }

    pub async fn qr_iniciar(&self) -> Result<()> {
        if self.qr_cancel.lock().unwrap().is_some() || self.status() == "reconectando" {
            return Ok(());
        }
        let cancel = Arc::new(Notify::new());
        *self.qr_cancel.lock().unwrap() = Some(Arc::clone(&cancel));
        let r: Result<()> = async {
            let tg = self.novo_cliente(true)?;
            self.set_status("aguardando-qr");
            let me = self.eu();
            let passo = tg
                .qr_login(
                    move |url, expires| {
                        if let Ok(code) = qrcode::QrCode::new(url.as_bytes()) {
                            let svg = code.render::<qrcode::render::svg::Color>().min_dimensions(320, 320).quiet_zone(true).build();
                            let data = format!("data:image/svg+xml;base64,{}", base64::Engine::encode(&base64::engine::general_purpose::STANDARD, svg));
                            me.st.lock().unwrap().qr = Some(json!({ "dataUrl": data, "expires": expires, "url": url }));
                            me.emit();
                        }
                    },
                    Arc::clone(&cancel),
                )
                .await?;
            self.st.lock().unwrap().qr = None;
            match passo {
                Passo::PrecisaSenha { dica } => self.pedir_senha(dica),
                Passo::Pronto => self.depois_do_login().await?,
            }
            Ok(())
        }
        .await;
        {
            let mut q = self.qr_cancel.lock().unwrap();
            if q.as_ref().is_some_and(|c| Arc::ptr_eq(c, &cancel)) {
                *q = None;
            }
        }
        self.st.lock().unwrap().qr = None;
        if let Err(e) = r {
            if e.to_string().contains("QR login cancelled") {
                return Ok(());
            }
            if self.status() == "aguardando-qr" {
                self.set_status("desconectado");
            }
            return Err(e);
        }
        Ok(())
    }

    pub fn qr_cancelar(&self) {
        let Some(c) = self.qr_cancel.lock().unwrap().take() else { return };
        c.notify_one();
        self.st.lock().unwrap().qr = None;
        if self.status() == "aguardando-qr" {
            self.set_status("desconectado");
        }
    }

    pub async fn enviar_codigo(&self, phone: &str) -> Result<Value> {
        let phone = normaliza_telefone(phone)?;
        self.qr_cancelar();
        let tg = self.novo_cliente(true)?;
        tg.enviar_codigo(&phone).await?;
        self.set_status("aguardando-codigo");
        self.log(format!("Code sent to {phone}"));
        Ok(json!({ "viaApp": true }))
    }

    pub async fn entrar(&self, code: &str) -> Result<Value> {
        match self.tg()?.entrar(code).await? {
            Passo::PrecisaSenha { dica } => {
                self.pedir_senha(dica);
                Ok(json!({ "needPassword": true }))
            }
            Passo::Pronto => {
                self.depois_do_login().await?;
                Ok(json!({ "needPassword": false }))
            }
        }
    }

    fn pedir_senha(&self, dica: String) {
        self.st.lock().unwrap().dica_senha = dica;
        self.set_status("aguardando-senha");
    }

    pub async fn senha(&self, pw: &str) -> Result<Value> {
        self.tg()?.checar_senha(pw).await?;
        self.depois_do_login().await?;
        Ok(json!({ "ok": true }))
    }

    /// Back from the code or password step to the start of the login.
    pub fn voltar_login(&self) {
        if !["aguardando-codigo", "aguardando-senha"].contains(&self.status()) {
            return;
        }
        self.st.lock().unwrap().dica_senha.clear();
        if let Some(t) = self.tg.lock().unwrap().take() {
            t.desconectar();
        }
        self.set_status("desconectado");
    }

    async fn depois_do_login(&self) -> Result<()> {
        let tg = self.tg()?;
        self.st.lock().unwrap().qr = None;
        let user = com_tempo(tg.me(), 30).await?;
        self.log(format!("Connected as {}", if user.name.is_empty() { &user.phone } else { &user.name }));
        self.st.lock().unwrap().user = Some(user);
        let salvo = self.config.lock().unwrap().channel.clone();
        let (canal, criado) = com_tempo(tg.garantir_canal(salvo.as_ref()), 60).await?;
        self.log(format!("{} {}", if criado { "Private channel created:" } else { "Using channel:" }, canal.title));
        self.config.lock().unwrap().channel = Some(canal);
        self.save_config();
        self.carregar_index(criado).await;
        self.carregar_chave();
        if self.cofre_conta().is_some() && tg.chave.lock().unwrap().is_none() {
            self.log("This account has encrypted files: enter the password in Settings > Encryption to open them on this computer.".into());
        }
        self.st.lock().unwrap().sem_rede = false;
        self.set_status("conectado");
        self.iniciar_servidor().await?;
        self.iniciar_timers();
        // Android: no drive to mount; the app's documents provider reads the local server instead
        if !cfg!(target_os = "android") && self.config.lock().unwrap().auto_mount != Some(false) {
            let e = self.eu();
            tokio::spawn(async move {
                if let Err(x) = e.montar(None).await {
                    e.log(format!("Could not mount the drive: {}", traduz(&x)));
                }
            });
        }
        Ok(())
    }

    // ---------- Index: local file + backup in the channel + merge between computers ----------
    fn arq_base(&self) -> PathBuf {
        self.data_dir.join("index-base.json")
    }
    fn ler_base(&self) -> Option<IndexJson> {
        std::fs::read(self.arq_base()).ok().and_then(|b| serde_json::from_slice(&b).ok())
    }
    fn gravar_base(&self, j: &IndexJson) {
        if let Ok(b) = serde_json::to_vec(j) {
            let _ = crate::index::write_atomic(&self.arq_base(), &b);
        }
    }

    async fn carregar_index(&self, novo: bool) {
        let tem_local = self.index.lock().unwrap().load();
        if novo {
            if !tem_local {
                let _ = self.index.lock().unwrap().save_now();
            }
            return;
        }
        let conhecido = if tem_local { self.config.lock().unwrap().last_backup_msg_id } else { None };
        if let Ok(tg) = self.tg() {
            match tg.ultimo_index(conhecido, false).await {
                Ok(Some((id, Some(j)))) => {
                    if !tem_local {
                        {
                            let mut ix = self.index.lock().unwrap();
                            ix.from_json(j.clone());
                            let _ = ix.save_now();
                        }
                        self.gravar_base(&j);
                        self.config.lock().unwrap().last_backup_msg_id = Some(id);
                        self.save_config();
                        let n = self.index.lock().unwrap().stats().files;
                        self.log(format!("Index restored from Telegram ({n} files)."));
                    } else {
                        self.aplicar_remoto(id, j);
                    }
                }
                Ok(_) => {}
                Err(e) => self.log(format!("Could not read the index from the channel: {}", traduz(&e))),
            }
        }
        let s = self.index.lock().unwrap().stats();
        self.log(format!("Index: {} files, {} folders.", s.files, s.dirs));
    }

    /// Merges the index another computer saved in the channel with this one.
    fn aplicar_remoto(&self, msg_id: i64, remoto: IndexJson) {
        let base = self.ler_base();
        let antes = self.index.lock().unwrap().stats().files;
        let local = self.index.lock().unwrap().to_json();
        let (json, igual) = crate::merge::mesclar(base.as_ref(), &local, &remoto);
        {
            let mut ix = self.index.lock().unwrap();
            ix.from_json(json);
            let _ = ix.save_now();
        }
        self.gravar_base(&remoto);
        self.config.lock().unwrap().last_backup_msg_id = Some(msg_id);
        self.save_config();
        if !igual {
            self.index_mudou(); // uploads the merged version
        }
        self.carregar_chave();
        let depois = self.index.lock().unwrap().stats().files as i64;
        let d = depois - antes as i64;
        self.log(format!("Changes from another computer applied ({}{d} files).", if d >= 0 { "+" } else { "" }));
    }

    /// Looks in the channel for a newer index saved by another computer.
    pub async fn buscar_mudancas(&self) -> Result<bool> {
        self.buscar(false).await
    }

    async fn buscar(&self, rapido: bool) -> Result<bool> {
        let _f = self.fila.lock().await;
        let tg = self.tg()?;
        let conhecido = self.config.lock().unwrap().last_backup_msg_id;
        let r = tg.ultimo_index(conhecido, rapido).await?;
        self.st.lock().unwrap().ultima_busca = Some(now_ms());
        self.emit();
        match r {
            Some((id, Some(j))) => {
                self.aplicar_remoto(id, j);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// The tree changed: save soon and back up to the channel after 30 s of quiet.
    pub fn index_mudou(&self) {
        self.salvar_index.notify_one();
        self.emit();
        let mut b = self.backup_agendado.lock().unwrap();
        if let Some(h) = b.take() {
            h.abort();
        }
        let e = self.eu();
        *b = Some(tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(30)).await;
            e.backup_agendado.lock().unwrap().take();
            if let Err(x) = e.backup().await {
                e.log(format!("Index backup failed: {}", traduz(&x)));
            }
        }));
    }

    pub async fn backup(&self) -> Result<()> {
        let tg = self.tg()?;
        if tg.canal().is_none() {
            return Ok(());
        }
        let _f = self.fila.lock().await;
        // before saving, merge whatever another computer changed (so its work is not overwritten)
        let conhecido = self.config.lock().unwrap().last_backup_msg_id;
        match tg.ultimo_index(conhecido, false).await {
            Ok(Some((id, Some(j)))) => self.aplicar_remoto(id, j),
            Ok(_) => {}
            Err(e) => self.log(format!("Could not check the index in the channel: {}", traduz(&e))),
        }
        let json = self.index.lock().unwrap().to_json();
        let id = tg.backup_index(&json).await?;
        let rev = json.rev;
        let antigo = {
            let mut c = self.config.lock().unwrap();
            let a = c.last_backup_msg_id;
            c.last_backup_msg_id = Some(id);
            a
        };
        self.save_config();
        self.gravar_base(&json);
        if let Some(a) = antigo.filter(|a| *a != id) {
            let _ = tg.apagar_mensagens(&[a], None).await;
            self.limpar_canal(&tg, a).await;
        }
        self.log(format!("Index saved to Telegram (rev {rev})."));
        Ok(())
    }

    /// Deletes index backups older than `antes` (the one this save replaced) and, once, the old
    /// "pinned a message" notices. Backups newer than `antes` may be another computer's latest: kept.
    async fn limpar_canal(&self, tg: &Tg, antes: i64) {
        let tudo = !self.config.lock().unwrap().canal_limpo;
        let Ok(ids) = tg.lixo_do_canal(antes, tudo).await else { return };
        if !ids.is_empty() && tg.apagar_mensagens(&ids, None).await.is_err() {
            return;
        }
        if tudo {
            self.config.lock().unwrap().canal_limpo = true;
            self.save_config();
            if !ids.is_empty() {
                self.log(format!("Channel tidied: {} old index backup(s) and \"pinned\" notice(s) deleted.", ids.len()));
            }
        }
    }

    fn iniciar_timers(&self) {
        self.parar_timers();
        self.parando.store(false, Ordering::SeqCst);
        *self.inicio_timers.lock().unwrap() = now_ms();
        let e = self.eu();
        // every minute: the quick check (pinned message); a full search every 5 minutes in case a pin failed
        let h = tokio::spawn(async move {
            let mut n = 0u64;
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                n += 1;
                if let Err(x) = e.buscar(!n.is_multiple_of(5)).await {
                    let m = traduz(&x);
                    if m.contains("CHANNEL_PRIVATE") || m.contains("CHANNEL_INVALID") {
                        // the channel was deleted or left on Telegram: say it once, clearly, not every minute
                        if !e.canal_perdido.swap(true, std::sync::atomic::Ordering::Relaxed) {
                            e.log("The TeleDisk channel cannot be reached anymore (deleted or left on Telegram?). New files cannot be saved. Sign out and sign in again to create a new channel.".into());
                        }
                    } else {
                        e.log(format!("Checking for changes failed: {m}"));
                    }
                }
                if e.mounter.caiu() {
                    e.log("The drive was unmounted unexpectedly.".into());
                    if e.status() == "montado" {
                        e.set_status("conectado");
                    }
                }
            }
        });
        self.timers.lock().unwrap().push(h);
        // automatic Sync: every N minutes or daily at a set time (Sync > Schedule)
        let e = self.eu();
        let h = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(21)).await;
            loop {
                let prox = e.proxima_sync();
                if prox.is_some_and(|p| now_ms() >= p) && !e.sync_rodando.load(Ordering::SeqCst) && e.marcadas() > 0 {
                    *e.ultima_auto.lock().unwrap() = now_ms();
                    e.sincronizar();
                }
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        });
        self.timers.lock().unwrap().push(h);
        // folders = channels: new channels, files posted in them, new folders
        let e = self.eu();
        let h = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(10)).await;
            loop {
                if !e.sync_rodando.load(Ordering::SeqCst) {
                    if let Err(x) = e.ciclo_pastas(false).await {
                        e.log(format!("Folders: {}", traduz(&x)));
                    }
                }
                tokio::time::sleep(Duration::from_secs(120)).await;
            }
        });
        self.timers.lock().unwrap().push(h);
    }

    // ---------- Folders = private channels ----------
    /// Deletes (later, batched) the messages no file uses anymore; only TeleDisk's own.
    fn orfas(&self, partes: Vec<Part>) {
        if partes.is_empty() {
            return;
        }
        if let Some(s) = self.server.lock().unwrap().clone() {
            s.apagar_orfas_depois(partes, None);
        }
    }

    /// Runs folder work with the engine's pieces (one at a time, like the index checks); saves and
    /// backs up the index if it changed.
    async fn com_pastas(&self, completo: Option<bool>) -> Result<()> {
        let tg = self.tg()?;
        if tg.canal().is_none() {
            bail!("Connect to Telegram first.");
        }
        let _f = self.fila.lock().await;
        let antes = self.index.lock().unwrap().versao;
        let log = |l: String| self.log(l);
        let orfas = |v: Vec<Part>| self.orfas(v);
        let c = Ctx { tg: &tg, index: &self.index, log: &log, orfas: &orfas };
        let pa = &self.pastas;
        let r = async {
            pa.processar_pendentes(&c).await?;
            // None: only the pending folders; Some: the whole cycle
            if let Some(completo) = completo {
                pa.detectar(&c).await?;
                pa.importar(&c).await?;
                if completo {
                    pa.verificar_apagados(&c).await?;
                }
            }
            Ok(())
        }
        .await;
        if self.index.lock().unwrap().versao != antes {
            self.index_mudou();
        } else {
            self.emit();
        }
        r
    }

    /// A root folder got something new: create its channel / forward files into it in ~8 s.
    pub fn pasta_pendente(&self, p: &str) {
        if !self.pastas.adicionar(p) {
            return;
        }
        let mut t = self.pastas_timer.lock().unwrap();
        if let Some(h) = t.take() {
            h.abort();
        }
        let e = self.eu();
        *t = Some(tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(8)).await;
            e.pastas_timer.lock().unwrap().take();
            if let Err(x) = e.com_pastas(None).await {
                e.log(format!("Folders: {}", traduz(&x)));
            }
        }));
    }

    /// Creates channels for new folders, finds new channels, brings in what was posted in them;
    /// `completo` also removes files deleted in the channels.
    pub async fn ciclo_pastas(&self, completo: bool) -> Result<()> {
        {
            // older indexes: folders that already existed also get a channel (once)
            let mut ix = self.index.lock().unwrap();
            if ix.meta.get("pastasMigradas").and_then(|v| v.as_bool()) != Some(true) {
                let tops: Vec<String> = ix.list("/").iter().filter(|n| n.is_dir()).map(|n| n.path.clone()).collect();
                for t in tops {
                    self.pastas.adicionar(&t);
                }
                ix.meta.insert("pastasMigradas".into(), Value::Bool(true));
                ix.changed();
            }
            // before 0.14.1 silent videos (marked "animated" by Telegram) were skipped: read every
            // folder channel again once (files already in the drive are not added twice)
            if ix.meta.get("pastasRelidas").and_then(|v| v.as_i64()) != Some(1) {
                if let Some(m) = ix.meta.get_mut("pastas").and_then(|m| m.as_object_mut()) {
                    for e in m.values_mut().filter_map(|e| e.as_object_mut()) {
                        e.insert("lastId".into(), json!(0));
                    }
                }
                ix.meta.insert("pastasRelidas".into(), json!(1));
                ix.changed();
            }
        }
        self.com_pastas(Some(completo)).await
    }

    pub fn reativar_pasta(&self, chave: &str) -> Result<Value> {
        let e = crate::pastas::reativar(&mut self.index.lock().unwrap(), chave)?;
        self.index_mudou();
        self.log(format!("Folder {} is back in the drive (channel \"{}\").", e["path"].as_str().unwrap_or(""), e["title"].as_str().unwrap_or("")));
        let me = self.eu();
        tokio::spawn(async move {
            let _ = me.ciclo_pastas(false).await;
        });
        Ok(self.sync_info())
    }

    // ---------- Sync with Telegram chats ----------
    fn marcadas(&self) -> usize {
        crate::sync::chats(&self.index.lock().unwrap()).values().filter(|c| c["on"].as_bool() == Some(true)).count()
    }

    fn intervalo_sync(&self) -> i64 {
        self.config.lock().unwrap().sync_intervalo_min.unwrap_or(15).clamp(5, 24 * 60) as i64
    }

    /// When the next automatic Sync runs (ms), or None if it is off.
    fn proxima_sync(&self) -> Option<i64> {
        let c = self.config.lock().unwrap().clone();
        if c.sync_auto == Some(false) {
            return None;
        }
        let ultimo_idx = self.index.lock().unwrap().meta.get("sync").and_then(|s| s.get("ultimo")).and_then(|v| v.as_i64()).unwrap_or(0);
        let ua = *self.ultima_auto.lock().unwrap();
        let ultimo = if ua > 0 { ua } else { ultimo_idx };
        if c.sync_modo.as_deref() == Some("horario") {
            use chrono::{Local, NaiveTime, TimeZone};
            let hm = c.sync_horario.clone().unwrap_or_else(|| "03:00".into());
            let t = NaiveTime::parse_from_str(&hm, "%H:%M").unwrap_or(NaiveTime::from_hms_opt(3, 0, 0).unwrap());
            let hoje = Local::now().date_naive().and_time(t);
            let mut alvo = Local.from_local_datetime(&hoje).earliest().map(|d| d.timestamp_millis()).unwrap_or(0);
            if ultimo >= alvo || now_ms() - alvo > 6 * 3600 * 1000 {
                alvo += 24 * 3600 * 1000; // already done today (or very late): tomorrow
            }
            return Some(alvo);
        }
        let inicio = *self.inicio_timers.lock().unwrap();
        Some((ultimo + self.intervalo_sync() * 60 * 1000).max(if inicio > 0 { inicio + 20 * 1000 } else { 0 }))
    }

    pub fn sync_info(&self) -> Value {
        let (chats, ultimo, pastas) = {
            let ix = self.index.lock().unwrap();
            (crate::sync::chats(&ix), ix.meta.get("sync").and_then(|s| s.get("ultimo")).cloned().unwrap_or(Value::Null), crate::pastas::lista(&ix))
        };
        let c = self.config.lock().unwrap().clone();
        let ultima_busca = self.st.lock().unwrap().ultima_busca;
        json!({
            "rodando": self.sync_rodando.load(Ordering::SeqCst),
            "progresso": self.sync_prog.lock().unwrap().clone(),
            "ultimo": ultimo,
            "marcadas": chats.values().filter(|c| c["on"].as_bool() == Some(true)).count(),
            "auto": c.sync_auto != Some(false),
            "ultimaBusca": ultima_busca,
            "modo": if c.sync_modo.as_deref() == Some("horario") { "horario" } else { "intervalo" },
            "intervaloMin": self.intervalo_sync(),
            "horario": c.sync_horario.clone().unwrap_or_else(|| "03:00".into()),
            "proxima": self.proxima_sync(),
            "pastas": pastas,
        })
    }

    /// The chats that can be synced (folder channels and your own private channels are not listed:
    /// they are folders already).
    pub async fn conversas(&self) -> Result<Value> {
        let tg = self.tg()?;
        let lista = tg.listar_conversas().await?;
        let (salvas, pasta_ids) = {
            let ix = self.index.lock().unwrap();
            let s = ix.meta.get("sync").and_then(|s| s.get("chats")).and_then(|c| c.as_object()).cloned();
            let ids: std::collections::HashSet<String> = crate::pastas::mapa(&ix).values().filter_map(|e| e.get("ref").and_then(|r| r.get("id")).map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string()))).collect();
            (s, ids)
        };
        let mut out = Vec::new();
        for c in lista {
            if c.r.kind == "channel" && (c.r.id.as_ref().is_some_and(|i| pasta_ids.contains(i)) || (c.kind == "canal" && c.criador && c.privado)) {
                continue;
            }
            let s = salvas.as_ref().and_then(|m| m.get(&c.key));
            // first time: Saved Messages + what is yours
            let on = match s {
                Some(s) => s["on"].as_bool() == Some(true),
                None => salvas.is_none() && (c.kind == "salvas" || c.criador),
            };
            let mut v = serde_json::to_value(&c)?;
            v["on"] = json!(on);
            v["jaSincronizada"] = json!(s.is_some_and(|s| s["lastId"].as_i64().unwrap_or(0) > 0));
            out.push(v);
        }
        Ok(Value::Array(out))
    }

    pub fn salvar_sync(&self, o: &Value) -> Value {
        {
            let mut c = self.config.lock().unwrap();
            if let Some(m) = o.get("modo").and_then(|v| v.as_str()) {
                c.sync_modo = Some(if m == "horario" { "horario" } else { "intervalo" }.into());
            }
            if let Some(n) = o.get("intervaloMin").and_then(|v| v.as_f64()) {
                c.sync_intervalo_min = Some((n as u32).clamp(5, 24 * 60));
            }
            if let Some(h) = o.get("horario").and_then(|v| v.as_str()) {
                if let Ok(t) = chrono::NaiveTime::parse_from_str(h, "%H:%M") {
                    c.sync_horario = Some(t.format("%H:%M").to_string());
                }
            }
            if let Some(a) = o.get("auto").and_then(|v| v.as_bool()) {
                c.sync_auto = Some(a);
            }
        }
        self.save_config();
        {
            let mut ix = self.index.lock().unwrap();
            let antigos = crate::sync::chats(&ix);
            for c in o.get("conversas").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
                let Some(key) = c["key"].as_str() else { continue };
                let on = c["on"].as_bool() == Some(true);
                let old = antigos.get(key);
                if old.is_some_and(|x| (x["on"].as_bool() == Some(true)) == on && x["title"] == c["title"]) || (old.is_none() && !on) {
                    continue;
                }
                let mut v = old.cloned().unwrap_or_else(|| json!({}));
                for k in ["key", "title", "kind", "ref"] {
                    v[k] = c[k].clone();
                }
                v["on"] = json!(on);
                v["at"] = json!(now_ms());
                crate::sync::gravar_chat(&mut ix, key, v);
            }
            ix.changed();
        }
        self.index_mudou();
        self.sync_info()
    }

    /// Brings the new files of the selected chats into the drive (in the background).
    pub fn sincronizar(&self) -> bool {
        if self.sync_rodando.swap(true, Ordering::SeqCst) {
            return true;
        }
        let e = self.eu();
        tokio::spawn(async move {
            e.emit();
            if let Err(x) = e.buscar_mudancas().await {
                e.log(format!("Could not check for changes: {}", traduz(&x)));
            }
            if let Err(x) = e.ciclo_pastas(true).await {
                e.log(format!("Folders: {}", traduz(&x)));
            }
            let sel: Vec<Value> = crate::sync::chats(&e.index.lock().unwrap()).into_values().filter(|c| c["on"].as_bool() == Some(true)).collect();
            if !sel.is_empty() {
                e.log(format!("Syncing {} chat(s)...", sel.len()));
                if let Ok(tg) = e.tg() {
                    let _f = e.fila.lock().await;
                    let log = |l: String| e.log(l);
                    let prog = |p: Option<crate::sync::Progresso>| {
                        *e.sync_prog.lock().unwrap() = p.map(|p| json!({ "conversa": p.conversa, "novos": p.novos, "vistos": p.vistos }));
                        e.emit();
                    };
                    let parar = || e.parando.load(Ordering::SeqCst);
                    match crate::sync::importar_conversas(&tg, &e.index, sel, &log, &prog, &parar).await {
                        Ok(n) => e.log(format!("Sync finished: {n} new file(s) in the drive (Telegram folder).")),
                        Err(x) => e.log(format!("Sync failed: {}", traduz(&x))),
                    }
                }
            }
            {
                let mut ix = e.index.lock().unwrap();
                let s = ix.meta.entry("sync").or_insert_with(|| json!({}));
                if s.is_object() {
                    s["ultimo"] = json!(now_ms());
                }
                ix.changed();
            }
            e.index_mudou();
            *e.sync_prog.lock().unwrap() = None;
            e.sync_rodando.store(false, Ordering::SeqCst);
            e.emit();
        });
        true
    }

    fn parar_timers(&self) {
        self.parando.store(true, Ordering::SeqCst);
        for h in self.timers.lock().unwrap().drain(..) {
            h.abort();
        }
    }

    async fn iniciar_servidor(&self) -> Result<()> {
        if self.server.lock().unwrap().is_some() {
            return Ok(());
        }
        let token = hex::encode(rand::random::<[u8; 24]>());
        let s = DriveServer::new(Arc::clone(&self.index), self.tg()?, token, Arc::new(GanchosEngine(self.eu.lock().unwrap().clone())));
        let port = s.listen().await?;
        *self.server.lock().unwrap() = Some(s);
        self.log(format!("Local server ready on port {port}"));
        Ok(())
    }

    // ---------- Drive ----------
    pub async fn letras(&self) -> Vec<String> {
        let l = mount::letras_livres(self.mounter.alvo().as_deref()).await;
        self.st.lock().unwrap().letras = l.clone();
        self.emit();
        l
    }

    /// Changes the drive letter (Windows) and/or the drive's name, saves them, and remounts the
    /// drive if it is mounted so the change shows right away. An empty name means "TeleDisk".
    pub async fn mudar_unidade(&self, letra: Option<String>, nome: Option<String>) -> Result<Value> {
        let letra = letra.map(|l| l.chars().filter(|c| c.is_ascii_alphabetic()).take(1).collect::<String>().to_uppercase()).filter(|l| !l.is_empty());
        let nome = nome.map(|n| nome_volume(&n));
        let atual = self.mounter.alvo();
        if let Some(l) = &letra {
            if atual.as_deref() != Some(l.as_str()) && !mount::letras_livres(atual.as_deref()).await.contains(l) {
                bail!("The letter {l}: is already used by another drive. Choose another one.");
            }
        }
        let mudou = {
            let mut c = self.config.lock().unwrap();
            let antes = (c.letter.clone(), c.volume.clone());
            if let Some(l) = &letra {
                c.letter = Some(l.clone());
            }
            if let Some(n) = nome {
                c.volume = if n == "TeleDisk" { None } else { Some(n) };
            }
            antes != (c.letter.clone(), c.volume.clone())
        };
        self.save_config();
        if mudou && atual.is_some() {
            if self.enviando() {
                bail!("Saved. It applies after the current uploads finish: unmount and mount the drive then.");
            }
            self.desmontar().await;
            let l = self.config.lock().unwrap().letter.clone();
            self.montar(if cfg!(windows) { l } else { None }).await?;
        }
        self.emit();
        Ok(self.state())
    }

    /// Mounts the drive. `alvo`: a letter on Windows, a folder elsewhere (None = the saved one).
    pub async fn montar(&self, alvo: Option<String>) -> Result<Value> {
        let s = self.server.lock().unwrap().clone().ok_or_else(|| anyhow!("Connect to Telegram first."))?;
        if self.mounter.alvo().is_some() {
            return Ok(self.state());
        }
        let alvo = if cfg!(windows) {
            match alvo.filter(|a| !a.is_empty()) {
                Some(l) => {
                    self.config.lock().unwrap().letter = Some(l.clone());
                    l
                }
                None => {
                    // automatic: the saved letter (default T) or the first free one from the end
                    let livres = mount::letras_livres(None).await;
                    let pref = self.config.lock().unwrap().letter.clone().unwrap_or_else(|| "T".into());
                    if livres.contains(&pref) || livres.is_empty() {
                        pref
                    } else {
                        let l = if livres.contains(&"T".to_string()) { "T".to_string() } else { livres.last().unwrap().clone() };
                        self.config.lock().unwrap().letter = Some(l.clone());
                        l
                    }
                }
            }
        } else {
            let p = alvo.filter(|a| !a.trim().is_empty()).or_else(|| self.config.lock().unwrap().pasta_montagem.clone()).unwrap_or_else(mount::pasta_padrao);
            self.config.lock().unwrap().pasta_montagem = Some(p.clone());
            p
        };
        self.save_config();
        let (cache_gb, com_cache, volume) = {
            let c = self.config.lock().unwrap();
            (c.cache_size_gb.unwrap_or(10), c.modo_envio.as_deref() == Some("cache"), c.volume.clone().unwrap_or_else(|| "TeleDisk".into()))
        };
        let port = *s.port.lock().unwrap();
        let token = s_token(&s);
        let modo = self.mounter.montar(OpcoesMontagem { alvo, port, token, cache_gb, com_cache, volume }).await?;
        self.set_status("montado");
        let caminho = self.mounter.caminho().unwrap_or_default();
        self.log(format!("Drive {caminho} mounted ({}).", if modo == mount::Modo::Rclone { "full mode" } else { "native mode" }));
        Ok(self.state())
    }

    pub async fn desmontar(&self) {
        self.mounter.desmontar().await;
        if self.status() == "montado" {
            self.set_status("conectado");
        }
        self.log("Drive unmounted.".into());
    }

    /// Settings screen. Returns whether the drive must be remounted for them to apply.
    pub fn salvar_opcoes(&self, o: &Value) -> bool {
        let mut remontar = false;
        {
            let mut c = self.config.lock().unwrap();
            if let Some(v) = o.get("autoMount").and_then(|v| v.as_bool()) {
                c.auto_mount = Some(v);
            }
            if let Some(v) = o.get("autoStart").and_then(|v| v.as_bool()) {
                c.auto_start = Some(v);
            }
            if let Some(v) = o.get("cacheSizeGB").and_then(|v| v.as_u64()) {
                c.cache_size_gb = Some(v.clamp(1, 500) as u32);
            }
            if let Some(m) = o.get("modoEnvio").and_then(|v| v.as_str()) {
                let m = if m == "cache" { "cache" } else { "direto" };
                if c.modo_envio.as_deref().unwrap_or("direto") != m {
                    remontar = true;
                }
                c.modo_envio = Some(m.into());
            }
        }
        self.save_config();
        self.emit();
        remontar && self.mounter.alvo().is_some()
    }

    pub fn enviando(&self) -> bool {
        self.server.lock().unwrap().as_ref().is_some_and(|s| s.enviando())
    }

    pub async fn sair(&self) -> Result<()> {
        self.shutdown().await;
        if let Ok(tg) = self.tg() {
            tg.sair().await;
            tg.desconectar();
        }
        self.tg.lock().unwrap().take();
        Sessao::abrir(self.sessao_arquivo(), self.cofre.clone()).apagar();
        {
            let mut c = self.config.lock().unwrap();
            c.channel = None;
            c.last_backup_msg_id = None;
            c.chave_cifra = None;
            c.cifrar = false;
        }
        self.save_config();
        let _ = std::fs::remove_file(self.data_dir.join("index.json"));
        let _ = std::fs::remove_file(self.arq_base());
        self.index.lock().unwrap().reset();
        self.st.lock().unwrap().user = None;
        self.set_status("desconectado");
        Ok(())
    }

    /// Unmounts, uploads a pending index backup and saves everything (app quitting or signing out).
    pub async fn shutdown(&self) {
        self.parar_timers();
        self.mounter.desmontar().await;
        let pendente = self.backup_agendado.lock().unwrap().take();
        if let Some(h) = pendente {
            h.abort();
            if let Err(e) = self.backup().await {
                self.log(format!("Index backup failed: {}", traduz(&e)));
            }
        }
        let _ = self.index.lock().unwrap().save_now();
        let s = self.server.lock().unwrap().take();
        if let Some(s) = s {
            s.aguardar_orfas().await;
        }
        if self.status() == "montado" {
            self.set_status("conectado");
        }
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }
}

/// A drive name Windows and macOS accept: no \\ / : * ? " < > |, at most 32 characters; empty = "TeleDisk".
pub fn nome_volume(n: &str) -> String {
    let limpo: String = n.chars().filter(|c| !c.is_control() && !"\\/:*?\"<>|".contains(*c)).take(32).collect();
    let limpo = limpo.trim().to_string();
    if limpo.is_empty() {
        "TeleDisk".into()
    } else {
        limpo
    }
}

/// Name of this data folder's key in the OS keychain.
pub fn conta_chaveiro(data_dir: &Path) -> String {
    use sha2::Digest;
    let h = sha2::Sha256::digest(data_dir.to_string_lossy().as_bytes());
    format!("local-key-{:x}", u64::from_be_bytes(h[..8].try_into().unwrap()))
}

fn s_token(s: &DriveServer) -> String {
    s.token().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telefone() {
        assert_eq!(normaliza_telefone("+1 555 000 0000").unwrap(), "+15550000000");
        assert_eq!(normaliza_telefone("00965 1234 5678").unwrap(), "+96512345678");
        assert!(normaliza_telefone("5550000").is_err());
    }

    #[test]
    fn traduz_flood() {
        let e = anyhow!("request error: rpc error 420: FLOOD_WAIT (value: 1500)");
        assert!(traduz(&e).contains("about 25 minute(s)"));
        assert_eq!(traduz(&anyhow!("rpc error 400: PASSWORD_HASH_INVALID")), "Wrong two-step verification password.");
    }
}

#[cfg(test)]
mod vivo {
    use super::*;
    use crate::index::ChatRef;

    /// Live test on a real account: TELEDISK_DADOS = a data folder with a saved login.
    /// Reads the chat list (read-only), then forwards a file between two temporary channels (deleted
    /// at the end) through the folder code, and checks the index points to a readable copy.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn encaminhar_entre_pastas() {
        let Ok(dir) = std::env::var("TELEDISK_DADOS") else { return };
        let e = Engine::new(PathBuf::from(dir), PathBuf::from("rclone"), "teste").unwrap();
        e.config.lock().unwrap().auto_mount = Some(false);
        assert!(e.resume().await, "no saved login");
        e.parar_timers();
        let tg = e.tg().unwrap();

        let conv = tg.listar_conversas().await.unwrap();
        let n = |k: &str| conv.iter().filter(|c| c.kind == k).count();
        println!("chats: {} (groups {}, channels {})", conv.len(), n("grupo"), n("canal"));
        println!("your private channels (become folders): {}", tg.meus_canais().await.unwrap().len());
        let eu = ChatRef { kind: "self".into(), id: None, hash: None, extra: Default::default() };
        let salvas = tg.varrer_midia(&eu, 0, &|| false).await.unwrap();
        println!("Saved Messages: {} files", salvas.iter().filter(|m| m.info.is_some()).count());

        let a = tg.criar_canal("TeleDisk test A (temporary)").await.unwrap();
        let b = tg.criar_canal("TeleDisk test B (temporary)").await.unwrap();
        let r: Result<()> = async {
            let dados: Vec<u8> = (0..300_000u32).map(|i| (i.wrapping_mul(7) >> 3) as u8).collect();
            let len = dados.len() as u64;
            let mut env = tg.novo_envio("teste.bin", Some(len), Some(a.clone()), None);
            env.escrever(bytes::Bytes::from(dados.clone())).await?;
            let enviado = env.concluir("📁 /A/teste.bin").await?;
            // a throwaway index: /B is the folder of channel B, its file still lives in channel A
            let tmp = tempfile::tempdir()?;
            let ix = Arc::new(Mutex::new(IndexStore::new(tmp.path().join("index.json"))));
            {
                let mut i = ix.lock().unwrap();
                i.mkdirp("/B").unwrap();
                let parte = Part { msg_id: enviado.msg_id, size: len as i64, chat: Some(a.clone()), dono: Some(true), thumb: None, cx: None, extra: Default::default() };
                i.put_file("/B/teste.bin", len, vec![parte], None).unwrap();
                i.meta.insert("pastas".into(), json!({ "/b": { "path": "/B", "title": "B", "ref": b, "lastId": 0, "at": now_ms() } }));
            }
            let orfas = Mutex::new(Vec::<Part>::new());
            let log = |l: String| println!("{l}");
            let guardar = |v: Vec<Part>| orfas.lock().unwrap().extend(v);
            let c = Ctx { tg: &tg, index: &ix, log: &log, orfas: &guardar };
            let pa = Pastas::default();
            pa.adicionar("/B/teste.bin");
            let t0 = std::time::Instant::now();
            pa.processar_pendentes(&c).await?;
            println!("forwarded in {:?}", t0.elapsed());
            let p = ix.lock().unwrap().get("/B/teste.bin").unwrap().parts()[0].clone();
            assert_eq!(p.chat.as_ref().and_then(|x| x.id.clone()), b.id, "the file now lives in channel B");
            assert_eq!(p.dono, Some(true));
            let velhas = orfas.lock().unwrap().clone();
            assert!(velhas.iter().any(|x| x.msg_id == enviado.msg_id && x.chat.as_ref().and_then(|c| c.id.clone()) == a.id), "the old message is queued for deletion");
            assert_eq!(tg.mensagens_existem(&b, &[p.msg_id]).await?, vec![true]);
            let (tx, mut rx) = tokio::sync::mpsc::channel(16);
            let tg2 = Arc::clone(&tg);
            let p2 = p.clone();
            tokio::spawn(async move { tg2.ler_intervalo(&p2, 0, len - 1, tx).await });
            let mut lido = Vec::new();
            while let Some(x) = rx.recv().await {
                lido.extend_from_slice(&x?);
            }
            assert!(lido == dados, "the forwarded copy has the same bytes");
            println!("ok: {} bytes read back from channel B", lido.len());
            Ok(())
        }
        .await;
        for ch in [&a, &b] {
            if let Err(x) = tg.apagar_canal(ch).await {
                println!("could not delete a test channel: {x}");
            }
        }
        r.unwrap();
    }
}
