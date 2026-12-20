//! Telegram connection (MTProto via grammers). Same channel layout and message format as the JS version:
//! a private channel titled "TeleDisk" marked "#teledisk-v1", files as documents, the index backup as
//! "teledisk-index.json.gz" pinned in the channel.

use crate::cifra::{self, Cifrador, Key};
use crate::index::{ChatRef, IndexJson, Part};
use crate::sessao::Sessao;
use anyhow::{anyhow, bail, Result};
use bytes::Bytes;
use grammers_client::media::Downloadable;
use grammers_client::client::{LoginToken, PasswordToken};
use grammers_client::{Client, InvocationError, SenderPool, SignInError};
use grammers_mtsender::ConnectionParams;
use grammers_session::updates::UpdatesLike;
use grammers_tl_types as tl;
use rand::Rng;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, Semaphore};
use tokio::task::JoinSet;

pub const CHANNEL_TITLE: &str = "TeleDisk";
pub const CHANNEL_MARK: &str = "#teledisk-v1";
pub const INDEX_FILE_NAME: &str = "teledisk-index.json.gz";
const LEGACY_INDEX_NAMES: [&str; 1] = ["teledisk-index.json"];
/// Download request size (grammers allows up to 512 KiB per request).
pub const CHUNK: u64 = 512 * 1024;
const PARALLEL: usize = 4;
const UP_PARTE: usize = 512 * 1024; // Telegram's maximum upload piece
const UP_GRANDE: u64 = 10 * 1024 * 1024; // above this, the "big file" upload is required
const UP_PARALELO: usize = 6;
const MSG_TTL: Duration = Duration::from_secs(30 * 60);
const CHUNK_CACHE: usize = 64; // ~32 MB of recently read chunks (Explorer re-reads file headers a lot)

/// Where TeleDisk's own channel is.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Canal {
    pub id: String,
    pub hash: String,
    #[serde(default)]
    pub title: String,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Usuario {
    pub id: String,
    pub name: String,
    pub username: String,
    pub phone: String,
}

/// Result of a login step.
#[derive(Debug, PartialEq)]
pub enum Passo {
    Pronto,
    PrecisaSenha { dica: String },
}

/// Location of a file on Telegram (taken from its message).
#[derive(Clone)]
struct Midia {
    loc: tl::enums::InputFileLocation,
    dc: i32,
    size: Option<usize>,
}

struct Baixavel(Midia);
impl Downloadable for Baixavel {
    fn to_raw_input_location(&self) -> Option<tl::enums::InputFileLocation> {
        Some(self.0.loc.clone())
    }
    fn size(&self) -> Option<usize> {
        self.0.size
    }
    fn dc_id(&self) -> Option<i32> {
        Some(self.0.dc)
    }
}

/// Small LRU of recently read chunks, keyed by "message key@offset".
struct ChunkCache {
    map: HashMap<String, Bytes>,
    ordem: VecDeque<String>,
}
impl ChunkCache {
    fn get(&mut self, k: &str) -> Option<Bytes> {
        let b = self.map.get(k).cloned()?;
        self.ordem.retain(|x| x != k);
        self.ordem.push_back(k.to_string());
        Some(b)
    }
    fn put(&mut self, k: String, b: Bytes) {
        if self.map.insert(k.clone(), b).is_none() {
            self.ordem.push_back(k);
        }
        while self.ordem.len() > CHUNK_CACHE {
            if let Some(v) = self.ordem.pop_front() {
                self.map.remove(&v);
            }
        }
    }
}

pub struct Tg {
    pub client: Client,
    pub sessao: Arc<Sessao>,
    api_id: i32,
    api_hash: String,
    login_scan: Arc<Notify>,
    login: Mutex<Option<LoginToken>>,
    senha: Mutex<Option<PasswordToken>>,
    canal: Mutex<Option<Canal>>,
    msgs: Mutex<HashMap<String, (Midia, Instant)>>,
    chunks: Mutex<ChunkCache>,
    /// Master key for file encryption, when turned on / unlocked on this PC.
    pub chave: Mutex<Option<Key>>,
}

fn rpc_name(e: &InvocationError) -> Option<&str> {
    match e {
        InvocationError::Rpc(r) => Some(r.name.as_str()),
        _ => None,
    }
}

fn input_channel(id: &str, hash: &str) -> Result<tl::enums::InputChannel> {
    Ok(tl::types::InputChannel { channel_id: id.parse()?, access_hash: hash.parse().unwrap_or(0) }.into())
}

impl Tg {
    pub fn conectar(api_id: i32, api_hash: &str, sessao: Arc<Sessao>) -> Arc<Tg> {
        let params = ConnectionParams {
            device_model: "TeleDisk".into(),
            system_version: std::env::consts::OS.into(),
            app_version: env!("CARGO_PKG_VERSION").into(),
            ..Default::default()
        };
        let SenderPool { runner, handle, mut updates } = SenderPool::with_configuration(Arc::clone(&sessao), api_id, params);
        let client = Client::new(handle);
        tokio::spawn(runner.run());
        // Updates must be drained (bounded channel). The only one TeleDisk needs: a QR code was scanned.
        let login_scan = Arc::new(Notify::new());
        let ls = Arc::clone(&login_scan);
        tokio::spawn(async move {
            while let Some(u) = updates.recv().await {
                if let UpdatesLike::Updates(tl::enums::Updates::UpdateShort(s)) = &u {
                    if matches!(s.update, tl::enums::Update::LoginToken) {
                        ls.notify_one();
                    }
                }
            }
        });
        Arc::new(Tg {
            client,
            sessao,
            api_id,
            api_hash: api_hash.to_string(),
            login_scan,
            login: Mutex::new(None),
            senha: Mutex::new(None),
            canal: Mutex::new(None),
            msgs: Mutex::new(HashMap::new()),
            chunks: Mutex::new(ChunkCache { map: HashMap::new(), ordem: VecDeque::new() }),
            chave: Mutex::new(None),
        })
    }

    pub fn desconectar(&self) {
        self.client.disconnect();
    }

    pub fn canal(&self) -> Option<Canal> {
        self.canal.lock().unwrap().clone()
    }

    fn peer_canal(&self) -> Result<tl::enums::InputPeer> {
        let c = self.canal().ok_or_else(|| anyhow!("channel not ready"))?;
        Ok(tl::types::InputPeerChannel { channel_id: c.id.parse()?, access_hash: c.hash.parse()? }.into())
    }
    fn input_canal(&self) -> Result<tl::enums::InputChannel> {
        let c = self.canal().ok_or_else(|| anyhow!("channel not ready"))?;
        input_channel(&c.id, &c.hash)
    }

    fn peer_de(&self, r: Option<&ChatRef>) -> Result<tl::enums::InputPeer> {
        let Some(r) = r else { return self.peer_canal() };
        let id = || -> Result<i64> { Ok(r.id.as_deref().unwrap_or("0").parse()?) };
        let hash = || r.hash.as_deref().unwrap_or("0").parse::<i64>().unwrap_or(0);
        Ok(match r.kind.as_str() {
            "self" => tl::enums::InputPeer::PeerSelf,
            "channel" => tl::types::InputPeerChannel { channel_id: id()?, access_hash: hash() }.into(),
            "chat" => tl::types::InputPeerChat { chat_id: id()? }.into(),
            "user" => tl::types::InputPeerUser { user_id: id()?, access_hash: hash() }.into(),
            _ => bail!("Unknown chat"),
        })
    }

    /// true = logged in; false = Telegram ended the session; Err = network problem.
    pub async fn sessao_valida(&self) -> Result<bool> {
        match self.client.invoke(&tl::functions::updates::GetState {}).await {
            Ok(_) => Ok(true),
            Err(e) => {
                let n = rpc_name(&e).unwrap_or("");
                if matches!(&e, InvocationError::Rpc(r) if r.code == 401)
                    || ["AUTH_KEY_UNREGISTERED", "AUTH_KEY_INVALID", "SESSION_REVOKED", "SESSION_EXPIRED", "USER_DEACTIVATED", "AUTH_KEY_DUPLICATED"].contains(&n)
                {
                    Ok(false)
                } else {
                    Err(e.into())
                }
            }
        }
    }

    pub async fn me(&self) -> Result<Usuario> {
        let r = self.client.invoke(&tl::functions::users::GetUsers { id: vec![tl::enums::InputUser::UserSelf] }).await?;
        match r.into_iter().next() {
            Some(tl::enums::User::User(u)) => Ok(Usuario {
                id: u.id.to_string(),
                name: [u.first_name.clone(), u.last_name.clone()].into_iter().flatten().collect::<Vec<_>>().join(" "),
                username: u.username.clone().unwrap_or_default(),
                phone: u.phone.clone().unwrap_or_default(),
            }),
            _ => bail!("Could not read the account"),
        }
    }

    // ---------- Login ----------
    pub async fn enviar_codigo(&self, phone: &str) -> Result<()> {
        let t = self.client.request_login_code(phone, &self.api_hash).await?;
        *self.login.lock().unwrap() = Some(t);
        Ok(())
    }

    pub async fn entrar(&self, code: &str) -> Result<Passo> {
        let t = self.login.lock().unwrap().take().ok_or_else(|| anyhow!("Request the code first"))?;
        match self.client.sign_in(&t, code.trim()).await {
            Ok(_) => Ok(Passo::Pronto),
            Err(SignInError::PasswordRequired(pt)) => Ok(self.pedir_senha(pt)),
            Err(SignInError::InvalidCode) => {
                *self.login.lock().unwrap() = Some(t);
                bail!("PHONE_CODE_INVALID")
            }
            Err(SignInError::SignUpRequired) => bail!("This number has no Telegram account. Create the account in the Telegram app first."),
            Err(e) => Err(anyhow!(e.to_string())),
        }
    }

    fn pedir_senha(&self, pt: PasswordToken) -> Passo {
        let dica = pt.hint().unwrap_or("").chars().take(200).collect();
        *self.senha.lock().unwrap() = Some(pt);
        Passo::PrecisaSenha { dica }
    }

    async fn senha_necessaria(&self) -> Result<Passo> {
        let tl::enums::account::Password::Password(p) = self.client.invoke(&tl::functions::account::GetPassword {}).await?;
        Ok(self.pedir_senha(PasswordToken::new(p)))
    }

    pub async fn checar_senha(&self, senha: &str) -> Result<()> {
        let pt = match self.senha.lock().unwrap().take() {
            Some(p) => p,
            None => bail!("Sign in first"),
        };
        match self.client.check_password(pt, senha).await {
            Ok(_) => Ok(()),
            Err(SignInError::InvalidPassword(pt)) => {
                *self.senha.lock().unwrap() = Some(pt);
                bail!("PASSWORD_HASH_INVALID")
            }
            Err(SignInError::Other(e)) => {
                // the SRP parameters are single-use: get fresh ones for the next try
                if let Ok(tl::enums::account::Password::Password(p)) = self.client.invoke(&tl::functions::account::GetPassword {}).await {
                    *self.senha.lock().unwrap() = Some(PasswordToken::new(p));
                }
                Err(e.into())
            }
            Err(e) => Err(anyhow!(e.to_string())),
        }
    }

    /// QR code login (like Telegram Desktop). Calls `on_qr(url, expires_ms)` for every new token.
    pub async fn qr_login(&self, on_qr: impl Fn(String, i64), cancel: Arc<Notify>) -> Result<Passo> {
        let pedido = tl::functions::auth::ExportLoginToken { api_id: self.api_id, api_hash: self.api_hash.clone(), except_ids: vec![] };
        loop {
            let r = match self.client.invoke(&pedido).await {
                Ok(r) => r,
                Err(e) if rpc_name(&e) == Some("SESSION_PASSWORD_NEEDED") => return self.senha_necessaria().await,
                Err(e) => return Err(e.into()),
            };
            let tok = match self.tratar_token(r).await {
                Ok(None) => return Ok(Passo::Pronto),
                Ok(Some(t)) => t,
                Err(e) if e.to_string().contains("SESSION_PASSWORD_NEEDED") => return self.senha_necessaria().await,
                Err(e) => return Err(e),
            };
            let url = format!("tg://login?token={}", base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, &tok.token));
            on_qr(url, tok.expires as i64 * 1000);
            let agora = chrono::Utc::now().timestamp();
            let espera = ((tok.expires as i64 - agora - 2).clamp(5, 30)) as u64;
            tokio::select! {
                _ = cancel.notified() => bail!("QR login cancelled"),
                _ = self.login_scan.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(espera)) => {}
            }
        }
    }

    /// None = logged in; Some(token) = still waiting for a scan.
    async fn tratar_token(&self, r: tl::enums::auth::LoginToken) -> Result<Option<tl::types::auth::LoginToken>> {
        use tl::enums::auth::LoginToken as L;
        let r = match r {
            L::MigrateTo(m) => {
                self.sessao.set_home(m.dc_id);
                self.client.invoke_in_dc(m.dc_id, &tl::functions::auth::ImportLoginToken { token: m.token }).await.map_err(|e| anyhow!(e.to_string()))?
            }
            x => x,
        };
        match r {
            L::Success(_) => Ok(None),
            L::Token(t) => Ok(Some(t)),
            L::MigrateTo(_) => bail!("unexpected login migration"),
        }
    }

    pub async fn sair(&self) {
        let _ = self.client.invoke(&tl::functions::auth::LogOut {}).await;
    }

    // ---------- Private channel ----------
    /// Uses the saved channel, looks for an existing (marked) one, or creates a new one. Returns (channel, created).
    pub async fn garantir_canal(&self, salvo: Option<&Canal>) -> Result<(Canal, bool)> {
        if let Some(s) = salvo {
            // a deleted or left channel still answers, as "forbidden": only a real, joined channel is reused
            let r = self.client.invoke(&tl::functions::channels::GetChannels { id: vec![input_channel(&s.id, &s.hash)?] }).await;
            let valido = match &r {
                Ok(tl::enums::messages::Chats::Chats(c)) => matches!(c.chats.first(), Some(tl::enums::Chat::Channel(ch)) if !ch.left),
                Ok(tl::enums::messages::Chats::Slice(c)) => matches!(c.chats.first(), Some(tl::enums::Chat::Channel(ch)) if !ch.left),
                Err(_) => false,
            };
            if valido {
                *self.canal.lock().unwrap() = Some(s.clone());
                return Ok((s.clone(), false));
            }
        }
        // look among the chats for a channel created by the app
        let mut dialogs = self.client.iter_dialogs();
        let mut vistos = 0;
        while let Some(d) = dialogs.next().await? {
            vistos += 1;
            if vistos > 500 {
                break;
            }
            if let grammers_client::peer::Peer::Channel(ch) = d.peer() {
                let raw = &ch.raw;
                if !raw.creator || raw.title != CHANNEL_TITLE {
                    continue;
                }
                let Some(hash) = raw.access_hash else { continue };
                let canal = Canal { id: raw.id.to_string(), hash: hash.to_string(), title: raw.title.clone() };
                if let Ok(tl::enums::messages::ChatFull::Full(f)) = self.client.invoke(&tl::functions::channels::GetFullChannel { channel: input_channel(&canal.id, &canal.hash)? }).await {
                    if let tl::enums::ChatFull::ChannelFull(cf) = f.full_chat {
                        if cf.about.contains(CHANNEL_MARK) {
                            *self.canal.lock().unwrap() = Some(canal.clone());
                            return Ok((canal, false));
                        }
                    }
                }
            }
        }
        let r = self
            .client
            .invoke(&tl::functions::channels::CreateChannel {
                broadcast: true,
                megagroup: false,
                for_import: false,
                forum: false,
                title: CHANNEL_TITLE.into(),
                about: format!("Storage for the TeleDisk drive. Do not delete the messages here. {CHANNEL_MARK}"),
                geo_point: None,
                address: None,
                ttl_period: None,
            })
            .await?;
        for c in updates_chats(&r) {
            if let tl::enums::Chat::Channel(ch) = c {
                let canal = Canal { id: ch.id.to_string(), hash: ch.access_hash.unwrap_or(0).to_string(), title: ch.title.clone() };
                *self.canal.lock().unwrap() = Some(canal.clone());
                return Ok((canal, true));
            }
        }
        bail!("Telegram did not return the new channel")
    }

    // ---------- Upload ----------
    pub fn novo_envio(self: &Arc<Self>, nome: &str, tamanho: Option<u64>, chat: Option<ChatRef>, cifrar: Option<Key>) -> Envio {
        let grande = tamanho.map(|t| t > UP_GRANDE);
        Envio {
            tg: Arc::clone(self),
            nome: nome.to_string(),
            tamanho,
            chat,
            cif: cifrar.map(|k| Cifrador::novo(&k)),
            file_id: rand::thread_rng().gen_range(1..i64::MAX),
            grande,
            total: tamanho.map(|t| ((t as usize).div_ceil(UP_PARTE)).max(1) as i32),
            pend: Vec::with_capacity(UP_PARTE),
            idx: 0,
            recebido: 0,
            voando: JoinSet::new(),
            limite: Arc::new(Semaphore::new(UP_PARALELO)),
            progresso: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }
    }

    async fn enviar_parte(&self, file_id: i64, i: i32, total: i32, grande: bool, bytes: Vec<u8>) -> Result<()> {
        let mut tentativa = 0;
        loop {
            let r = if grande {
                self.client.invoke(&tl::functions::upload::SaveBigFilePart { file_id, file_part: i, file_total_parts: total, bytes: bytes.clone() }).await
            } else {
                self.client.invoke(&tl::functions::upload::SaveFilePart { file_id, file_part: i, bytes: bytes.clone() }).await
            };
            match r {
                Ok(_) => return Ok(()),
                Err(e) if tentativa < 8 => {
                    tentativa += 1;
                    tokio::time::sleep(espera_erro(&e, tentativa)).await;
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    pub async fn apagar_mensagens(&self, ids: &[i64], chat: Option<&ChatRef>) -> Result<()> {
        let canal = match chat {
            None => self.input_canal()?,
            Some(r) if r.kind == "channel" => input_channel(r.id.as_deref().unwrap_or("0"), r.hash.as_deref().unwrap_or("0"))?,
            _ => return Ok(()), // only deletes in TeleDisk's channels
        };
        let mut lista: Vec<i32> = ids.iter().map(|&x| x as i32).collect();
        lista.sort_unstable();
        lista.dedup();
        for lote in lista.chunks(100) {
            self.client.invoke(&tl::functions::channels::DeleteMessages { channel: canal.clone(), id: lote.to_vec() }).await?;
        }
        let pre = chat_prefixo(chat);
        let mut m = self.msgs.lock().unwrap();
        for id in &lista {
            m.remove(&format!("{pre}:{id}"));
        }
        Ok(())
    }

    /// Renames a folder channel (JS version's "folder = channel").
    pub async fn renomear_canal(&self, id: &str, hash: &str, titulo: &str) -> Result<()> {
        let title: String = titulo.chars().take(128).collect();
        self.client.invoke(&tl::functions::channels::EditTitle { channel: input_channel(id, hash)?, title }).await?;
        Ok(())
    }

    // ---------- Reading ----------
    async fn buscar_mensagens(&self, chat: Option<&ChatRef>, ids: &[i64]) -> Result<Vec<tl::enums::Message>> {
        let id: Vec<tl::enums::InputMessage> = ids.iter().map(|&i| tl::types::InputMessageId { id: i as i32 }.into()).collect();
        let r = match chat {
            None => self.client.invoke(&tl::functions::channels::GetMessages { channel: self.input_canal()?, id }).await?,
            Some(c) if c.kind == "channel" => {
                self.client
                    .invoke(&tl::functions::channels::GetMessages { channel: input_channel(c.id.as_deref().unwrap_or("0"), c.hash.as_deref().unwrap_or("0"))?, id })
                    .await?
            }
            Some(_) => self.client.invoke(&tl::functions::messages::GetMessages { id }).await?,
        };
        Ok(mensagens_de(r))
    }

    async fn midia(&self, part: &Part, fresca: bool) -> Result<Midia> {
        let k = format!("{}:{}", chat_prefixo(part.chat.as_ref()), part.msg_id);
        if !fresca {
            if let Some((m, at)) = self.msgs.lock().unwrap().get(&k) {
                if at.elapsed() < MSG_TTL {
                    return Ok(m.clone());
                }
            }
        }
        let msgs = self.buscar_mensagens(part.chat.as_ref(), &[part.msg_id]).await?;
        let m = msgs
            .into_iter()
            .find_map(|m| midia_da_mensagem(&m, part.thumb.as_deref()))
            .ok_or_else(|| anyhow!("Message {} not found (was it deleted on Telegram?)", part.msg_id))?;
        self.msgs.lock().unwrap().insert(k, (m.clone(), Instant::now()));
        Ok(m)
    }

    /// One CHUNK-aligned piece of a message's file, still encrypted if it was uploaded encrypted.
    async fn trecho(&self, part: &Part, offset: u64) -> Result<Bytes> {
        let ck = format!("{}:{}@{}", chat_prefixo(part.chat.as_ref()), part.msg_id, offset);
        if let Some(b) = self.chunks.lock().unwrap().get(&ck) {
            return Ok(b);
        }
        let mut fresca = false;
        for tentativa in 0..5u32 {
            let m = self.midia(part, fresca).await?;
            let mut it = self.client.iter_download(&Baixavel(m)).skip_chunks((offset / CHUNK) as i32);
            match it.next().await {
                Ok(b) => {
                    let b = Bytes::from(b.unwrap_or_default());
                    if offset == 0 || b.len() as u64 == CHUNK {
                        self.chunks.lock().unwrap().put(ck, b.clone());
                    }
                    return Ok(b);
                }
                Err(e) if rpc_name(&e).is_some_and(|n| n.starts_with("FILE_REFERENCE")) => fresca = true,
                Err(e) if tentativa < 4 => tokio::time::sleep(espera_erro(&e, tentativa + 1)).await,
                Err(e) => return Err(e.into()),
            }
        }
        bail!("Failed to download chunk")
    }

    fn abrir(&self, part: &Part, offset: u64, buf: &mut [u8]) -> Result<()> {
        let Some(cx) = &part.cx else { return Ok(()) };
        let k = self.chave.lock().unwrap().ok_or_else(|| anyhow!("This file is encrypted. Enter the encryption password in Settings to open it."))?;
        cifra::aplicar_ctr(&k, cx, offset, buf)
    }

    /// Reads bytes [start, end] (inclusive) of a part, sending decrypted pieces to `tx` in order.
    /// One chunk at a time until it is clear the read is continuous (a copy or a video), then 4 in parallel.
    pub async fn ler_intervalo(self: &Arc<Self>, part: &Part, start: u64, end: u64, tx: tokio::sync::mpsc::Sender<Result<Bytes>>) {
        if end < start {
            return;
        }
        if part.cx.is_some() && self.chave.lock().unwrap().is_none() {
            let _ = tx.send(Err(anyhow!("This file is encrypted. Enter the encryption password in Settings to open it."))).await;
            return;
        }
        let first = start / CHUNK * CHUNK;
        let offsets: Vec<u64> = (first..=end).step_by(CHUNK as usize).collect();
        let mut pend: VecDeque<(u64, tokio::task::JoinHandle<Result<Bytes>>)> = VecDeque::new();
        let mut next = 0;
        let mut paralelo = 1;
        let mut lidos = 0;
        let lancar = |pend: &mut VecDeque<_>, next: &mut usize, paralelo: usize| {
            while pend.len() < paralelo && *next < offsets.len() {
                let o = offsets[*next];
                *next += 1;
                let (tg, p) = (Arc::clone(self), part.clone());
                pend.push_back((o, tokio::spawn(async move { tg.trecho(&p, o).await })));
            }
        };
        lancar(&mut pend, &mut next, paralelo);
        while let Some((o, h)) = pend.pop_front() {
            let r = match h.await {
                Ok(r) => r,
                Err(e) => Err(anyhow!(e.to_string())),
            };
            let buf = match r {
                Ok(b) => b,
                Err(e) => {
                    let _ = tx.send(Err(e)).await;
                    break;
                }
            };
            lidos += 1;
            if lidos >= 2 {
                paralelo = PARALLEL;
            }
            lancar(&mut pend, &mut next, paralelo);
            let fim_arquivo = (buf.len() as u64) < CHUNK;
            let s = start.saturating_sub(o) as usize;
            let e = ((end - o + 1) as usize).min(buf.len());
            if s < e {
                let mut pedaco = buf.slice(s..e).to_vec();
                if let Err(err) = self.abrir(part, o + s as u64, &mut pedaco) {
                    let _ = tx.send(Err(err)).await;
                    break;
                }
                if tx.send(Ok(Bytes::from(pedaco))).await.is_err() {
                    break; // the reader went away
                }
            }
            if fim_arquivo {
                break;
            }
        }
        for (_, h) in pend {
            h.abort();
        }
    }

    // ---------- Index backup inside the channel ----------
    pub async fn backup_index(self: &Arc<Self>, json: &IndexJson) -> Result<i64> {
        let buf = crate::index::gzip_json(json)?;
        let mut envio = self.novo_envio(INDEX_FILE_NAME, Some(buf.len() as u64), None, None);
        for pedaco in buf.chunks(UP_PARTE) {
            envio.escrever(Bytes::copy_from_slice(pedaco)).await?;
        }
        let r = envio.concluir(&format!("{CHANNEL_MARK} index rev {}", json.rev)).await?;
        if let Ok(u) = self
            .client
            .invoke(&tl::functions::messages::UpdatePinnedMessage { silent: true, unpin: false, pm_oneside: false, peer: self.peer_canal()?, id: r.msg_id as i32 })
            .await
        {
            // the pin stays; only its "pinned a message" notice goes (one per save would pile up)
            let avisos: Vec<i64> = updates_list(&u)
                .iter()
                .filter_map(|x| match x {
                    tl::enums::Update::NewChannelMessage(n) => Some(&n.message),
                    _ => None,
                })
                .filter(|m| aviso_de_fixar(m))
                .map(|m| m.id() as i64)
                .collect();
            let _ = self.apagar_mensagens(&avisos, None).await;
        }
        Ok(r.msg_id)
    }

    /// Ids of index backups older than `antes` (left behind when two computers saved at the same
    /// moment). `tudo` also reads the whole channel for old "pinned a message" notices (once).
    /// Never a file: only backups (by their file name) and pin notices.
    pub async fn lixo_do_canal(&self, antes: i64, tudo: bool) -> Result<Vec<i64>> {
        let peer = self.peer_canal()?;
        let backup = |m: &tl::enums::Message| m.id() < antes as i32 && nome_arquivo(m).is_some_and(|n| n == INDEX_FILE_NAME || LEGACY_INDEX_NAMES.contains(&n.as_str()));
        let mut ids = vec![];
        let mut offset = 0i32;
        loop {
            let r = if tudo {
                self.pedir(&tl::functions::messages::GetHistory { peer: peer.clone(), offset_id: offset, offset_date: 0, add_offset: 0, limit: 100, max_id: 0, min_id: 0, hash: 0 }).await?
            } else {
                self.pedir(&tl::functions::messages::Search {
                    peer: peer.clone(),
                    q: INDEX_FILE_NAME.into(),
                    from_id: None,
                    saved_peer_id: None,
                    saved_reaction: None,
                    top_msg_id: None,
                    filter: tl::enums::MessagesFilter::InputMessagesFilterDocument,
                    min_date: 0,
                    max_date: 0,
                    offset_id: offset,
                    add_offset: 0,
                    limit: 100,
                    max_id: 0,
                    min_id: 0,
                    hash: 0,
                })
                .await?
            };
            let msgs = mensagens_de(r);
            let Some(menor) = msgs.iter().map(|m| m.id()).min() else { break };
            ids.extend(msgs.iter().filter(|m| backup(m) || (tudo && aviso_de_fixar(m))).map(|m| m.id() as i64));
            if offset != 0 && menor >= offset {
                break;
            }
            offset = menor;
        }
        ids.sort_unstable();
        ids.dedup();
        Ok(ids)
    }

    /// Finds the most recent index backup. If it is `conhecido` (known), nothing is downloaded.
    /// `rapido` (quick): first asks which message is pinned (every backup pins itself).
    pub async fn ultimo_index(&self, conhecido: Option<i64>, rapido: bool) -> Result<Option<(i64, Option<IndexJson>)>> {
        if let (true, Some(k)) = (rapido, conhecido) {
            if let Ok(tl::enums::messages::ChatFull::Full(f)) = self.client.invoke(&tl::functions::channels::GetFullChannel { channel: self.input_canal()? }).await {
                if let tl::enums::ChatFull::ChannelFull(cf) = f.full_chat {
                    if cf.pinned_msg_id.map(|x| x as i64) == Some(k) {
                        return Ok(Some((k, None)));
                    }
                }
            }
        }
        let mut melhor: Option<(i64, Midia)> = None;
        for nome in std::iter::once(INDEX_FILE_NAME).chain(LEGACY_INDEX_NAMES) {
            let r = self
                .client
                .invoke(&tl::functions::messages::Search {
                    peer: self.peer_canal()?,
                    q: nome.into(),
                    from_id: None,
                    saved_peer_id: None,
                    saved_reaction: None,
                    top_msg_id: None,
                    filter: tl::enums::MessagesFilter::InputMessagesFilterDocument,
                    min_date: 0,
                    max_date: 0,
                    offset_id: 0,
                    add_offset: 0,
                    limit: 30,
                    max_id: 0,
                    min_id: 0,
                    hash: 0,
                })
                .await?;
            for m in mensagens_de(r) {
                let tl::enums::Message::Message(msg) = &m else { continue };
                if nome_arquivo(&m).as_deref() != Some(nome) {
                    continue;
                }
                if melhor.as_ref().is_none_or(|(id, _)| (msg.id as i64) > *id) {
                    if let Some(md) = midia_da_mensagem(&m, None) {
                        melhor = Some((msg.id as i64, md));
                    }
                }
            }
            if melhor.is_some() {
                break; // the names of old versions are only looked up when there is no current backup
            }
        }
        // Telegram's search can lag minutes behind new messages, and a computer that misses the latest
        // backup would merge an incomplete index. Every backup pins itself: the pinned one counts too.
        if let Ok(r) = self.client.invoke(&tl::functions::channels::GetMessages { channel: self.input_canal()?, id: vec![tl::enums::InputMessage::Pinned] }).await {
            for m in mensagens_de(r) {
                let tl::enums::Message::Message(msg) = &m else { continue };
                let nome = nome_arquivo(&m);
                if !nome.as_deref().is_some_and(|n| n == INDEX_FILE_NAME || LEGACY_INDEX_NAMES.contains(&n)) {
                    continue;
                }
                if melhor.as_ref().is_none_or(|(id, _)| (msg.id as i64) > *id) {
                    if let Some(md) = midia_da_mensagem(&m, None) {
                        melhor = Some((msg.id as i64, md));
                    }
                }
            }
        }
        let Some((id, md)) = melhor else { return Ok(None) };
        // Message ids only grow: a backup older than the one already merged or saved here (search or the
        // pin lagging behind) must not be merged, or its missing files would read as deletions.
        if let Some(k) = conhecido.filter(|&k| id <= k) {
            return Ok(Some((k, None)));
        }
        let mut it = self.client.iter_download(&Baixavel(md));
        let mut buf = Vec::new();
        while let Some(b) = it.next().await? {
            buf.extend(b);
            if buf.len() as u64 > crate::index::INDEX_MAX {
                bail!("index backup too large");
            }
        }
        let j = tokio::task::spawn_blocking(move || crate::index::parse_backup(&buf)).await??;
        Ok(Some((id, Some(j))))
    }
}

/// Wait before retrying after an error: Telegram's flood wait when given, otherwise a short backoff.
fn espera_erro(e: &InvocationError, tentativa: u32) -> Duration {
    if let InvocationError::Rpc(r) = e {
        if r.name.starts_with("FLOOD") {
            return Duration::from_secs(r.value.unwrap_or(5).min(60) as u64);
        }
    }
    Duration::from_millis(500 * tentativa as u64)
}

fn chat_prefixo(c: Option<&ChatRef>) -> String {
    match c {
        None => "tdc".into(),
        Some(c) => format!("{}{}", c.kind, c.id.as_deref().unwrap_or("")),
    }
}

fn mensagens_de(r: tl::enums::messages::Messages) -> Vec<tl::enums::Message> {
    use tl::enums::messages::Messages as M;
    match r {
        M::Messages(m) => m.messages,
        M::Slice(m) => m.messages,
        M::ChannelMessages(m) => m.messages,
        M::NotModified(_) => vec![],
    }
}

fn updates_chats(u: &tl::enums::Updates) -> Vec<tl::enums::Chat> {
    match u {
        tl::enums::Updates::Updates(x) => x.chats.clone(),
        tl::enums::Updates::Combined(x) => x.chats.clone(),
        _ => vec![],
    }
}

fn updates_list(u: &tl::enums::Updates) -> Vec<tl::enums::Update> {
    match u {
        tl::enums::Updates::Updates(x) => x.updates.clone(),
        tl::enums::Updates::Combined(x) => x.updates.clone(),
        tl::enums::Updates::UpdateShort(x) => vec![x.update.clone()],
        _ => vec![],
    }
}

fn documento(m: &tl::enums::Message) -> Option<&tl::types::Document> {
    let tl::enums::Message::Message(msg) = m else { return None };
    match msg.media.as_ref()? {
        tl::enums::MessageMedia::Document(d) => match d.document.as_ref()? {
            tl::enums::Document::Document(doc) => Some(doc),
            _ => None,
        },
        _ => None,
    }
}

/// A "pinned a message" notice.
fn aviso_de_fixar(m: &tl::enums::Message) -> bool {
    matches!(m, tl::enums::Message::Service(x) if matches!(x.action, tl::enums::MessageAction::PinMessage))
}

fn nome_arquivo(m: &tl::enums::Message) -> Option<String> {
    documento(m)?.attributes.iter().find_map(|a| match a {
        tl::enums::DocumentAttribute::Filename(f) => Some(f.file_name.clone()),
        _ => None,
    })
}

fn midia_da_mensagem(m: &tl::enums::Message, thumb: Option<&str>) -> Option<Midia> {
    if let Some(doc) = documento(m) {
        return Some(Midia {
            loc: tl::types::InputDocumentFileLocation { id: doc.id, access_hash: doc.access_hash, file_reference: doc.file_reference.clone(), thumb_size: String::new() }.into(),
            dc: doc.dc_id,
            size: Some(doc.size as usize),
        });
    }
    // photos imported from chats (the JS version's sync): largest size or the one saved in the index
    let tl::enums::Message::Message(msg) = m else { return None };
    let tl::enums::MessageMedia::Photo(p) = msg.media.as_ref()? else { return None };
    let tl::enums::Photo::Photo(ph) = p.photo.as_ref()? else { return None };
    let mut melhor: Option<(String, usize)> = None;
    for s in &ph.sizes {
        let (t, tam) = match s {
            tl::enums::PhotoSize::Size(x) => (x.r#type.clone(), x.size as usize),
            tl::enums::PhotoSize::Progressive(x) => (x.r#type.clone(), x.sizes.iter().copied().max().unwrap_or(0) as usize),
            _ => continue,
        };
        if melhor.as_ref().is_none_or(|(_, m)| tam >= *m) {
            melhor = Some((t, tam));
        }
    }
    let (tipo, tam) = match thumb {
        Some(t) => (t.to_string(), None),
        None => {
            let (t, s) = melhor?;
            (t, Some(s))
        }
    };
    Some(Midia {
        loc: tl::types::InputPhotoFileLocation { id: ph.id, access_hash: ph.access_hash, file_reference: ph.file_reference.clone(), thumb_size: tipo }.into(),
        dc: ph.dc_id,
        size: tam,
    })
}

/// Result of a finished upload.
#[derive(Debug, Clone)]
pub struct Enviado {
    pub msg_id: i64,
    pub size: u64,
    pub cx: Option<String>,
}

/// A direct upload: bytes go to Telegram as they arrive, in 512 KB pieces, several in flight.
pub struct Envio {
    tg: Arc<Tg>,
    nome: String,
    tamanho: Option<u64>,
    chat: Option<ChatRef>,
    cif: Option<Cifrador>,
    file_id: i64,
    grande: Option<bool>,
    total: Option<i32>,
    pend: Vec<u8>,
    idx: i32,
    pub recebido: u64,
    voando: JoinSet<Result<usize>>,
    limite: Arc<Semaphore>,
    /// Bytes confirmed by Telegram (for the progress bar).
    pub progresso: Arc<std::sync::atomic::AtomicU64>,
}

impl Envio {
    fn erro_voando(&mut self) -> Result<()> {
        while let Some(r) = self.voando.try_join_next() {
            r.map_err(|e| anyhow!(e.to_string()))??;
        }
        Ok(())
    }

    async fn mandar(&mut self, bytes: Vec<u8>, total: i32) -> Result<()> {
        let permit = Arc::clone(&self.limite).acquire_owned().await?;
        self.erro_voando()?;
        let (tg, fid, i, grande, prog) = (Arc::clone(&self.tg), self.file_id, self.idx, self.grande.unwrap_or(false), Arc::clone(&self.progresso));
        self.idx += 1;
        self.voando.spawn(async move {
            let _p = permit;
            let n = bytes.len();
            tg.enviar_parte(fid, i, total, grande, bytes).await?;
            prog.fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
            Ok(n)
        });
        Ok(())
    }

    /// Sends the complete pieces; with no known size the last one is held back (it carries the total).
    async fn despejar(&mut self, fim: bool) -> Result<()> {
        loop {
            let pronto = match (self.grande, self.tamanho) {
                (None, _) => false,
                (_, _) if self.pend.is_empty() => false,
                (_, Some(_)) => self.pend.len() >= UP_PARTE || fim,
                (_, None) => self.pend.len() > UP_PARTE,
            };
            if !pronto {
                return Ok(());
            }
            let n = self.pend.len().min(UP_PARTE);
            let resto = self.pend.split_off(n);
            let pedaco = std::mem::replace(&mut self.pend, resto);
            let total = self.total.unwrap_or(-1);
            self.mandar(pedaco, total).await?;
        }
    }

    pub async fn escrever(&mut self, buf: Bytes) -> Result<()> {
        if buf.is_empty() {
            return Ok(());
        }
        let ini = self.pend.len();
        self.pend.extend_from_slice(&buf);
        if let Some(c) = &mut self.cif {
            c.cifrar(&mut self.pend[ini..]);
        }
        self.recebido += buf.len() as u64;
        if self.grande.is_none() && self.recebido > UP_GRANDE {
            self.grande = Some(true);
        }
        self.despejar(false).await
    }

    pub async fn concluir(mut self, caption: &str) -> Result<Enviado> {
        if self.grande.is_none() {
            self.grande = Some(false);
        }
        self.despejar(true).await?;
        if self.tamanho.is_none() && !self.pend.is_empty() {
            // last piece: the total is known now
            while let Some(r) = self.voando.join_next().await {
                r.map_err(|e| anyhow!(e.to_string()))??;
            }
            let total = self.idx + 1;
            let resto = std::mem::take(&mut self.pend);
            self.mandar(resto, if self.grande == Some(true) { total } else { -1 }).await?;
        }
        while let Some(r) = self.voando.join_next().await {
            r.map_err(|e| anyhow!(e.to_string()))??;
        }
        if let Some(t) = self.tamanho {
            if self.recebido != t {
                bail!("Incomplete upload ({} of {} bytes)", self.recebido, t);
            }
        }
        if self.recebido == 0 {
            bail!("Empty files are not sent to Telegram");
        }
        let partes = self.idx.max(1);
        let arq: tl::enums::InputFile = if self.grande == Some(true) {
            tl::types::InputFileBig { id: self.file_id, parts: partes, name: self.nome.clone() }.into()
        } else {
            tl::types::InputFile { id: self.file_id, parts: partes, name: self.nome.clone(), md5_checksum: String::new() }.into()
        };
        let peer = self.tg.peer_de(self.chat.as_ref())?;
        let caption: String = caption.chars().take(1000).collect();
        // The pieces are already on Telegram: if this last call fails (network, flood wait), retry it
        // instead of throwing away a multi-GB upload.
        let mut tentativa = 0;
        let upd = loop {
            let random_id: i64 = rand::thread_rng().gen();
            let r = self
                .tg
                .client
                .invoke(&tl::functions::messages::SendMedia {
                    silent: false,
                    background: false,
                    clear_draft: false,
                    noforwards: false,
                    update_stickersets_order: false,
                    invert_media: false,
                    allow_paid_floodskip: false,
                    peer: peer.clone(),
                    reply_to: None,
                    media: tl::types::InputMediaUploadedDocument {
                        nosound_video: false,
                        force_file: true,
                        spoiler: false,
                        file: arq.clone(),
                        thumb: None,
                        mime_type: "application/octet-stream".into(),
                        attributes: vec![tl::types::DocumentAttributeFilename { file_name: self.nome.clone() }.into()],
                        stickers: None,
                        video_cover: None,
                        video_timestamp: None,
                        ttl_seconds: None,
                    }
                    .into(),
                    message: caption.clone(),
                    random_id,
                    reply_markup: None,
                    entities: None,
                    schedule_date: None,
                    schedule_repeat_period: None,
                    send_as: None,
                    quick_reply_shortcut: None,
                    effect: None,
                    allow_paid_stars: None,
                    suggested_post: None,
                })
                .await;
            match r {
                Ok(u) => break u,
                Err(e) if tentativa < 5 => {
                    tentativa += 1;
                    tokio::time::sleep(espera_erro(&e, tentativa)).await;
                }
                Err(e) => return Err(e.into()),
            }
        };
        let mut msg_id = None;
        for u in updates_list(&upd) {
            let m = match u {
                tl::enums::Update::NewChannelMessage(x) => x.message,
                tl::enums::Update::NewMessage(x) => x.message,
                tl::enums::Update::MessageId(x) => {
                    msg_id = msg_id.or(Some(x.id as i64));
                    continue;
                }
                _ => continue,
            };
            if let tl::enums::Message::Message(mm) = &m {
                msg_id = Some(mm.id as i64);
                if let Some(md) = midia_da_mensagem(&m, None) {
                    let k = format!("{}:{}", chat_prefixo(self.chat.as_ref()), mm.id);
                    self.tg.msgs.lock().unwrap().insert(k, (md, Instant::now()));
                }
            }
        }
        let msg_id = msg_id.ok_or_else(|| anyhow!("Telegram did not return the uploaded message"))?;
        Ok(Enviado { msg_id, size: self.recebido, cx: self.cif.map(|c| c.iv) })
    }
}

// ---------- Chats (Sync) and folders = private channels ----------

/// A chat that can be synced into the drive (Sync tab).
#[derive(Clone, Debug, serde::Serialize)]
pub struct Conversa {
    pub key: String,
    pub title: String,
    /// salvas (Saved Messages) | grupo (group) | canal (channel)
    pub kind: &'static str,
    #[serde(rename = "ref")]
    pub r: ChatRef,
    pub criador: bool,
    pub admin: bool,
    pub privado: bool,
}

/// Name, size and type of a message's file.
#[derive(Clone, Debug)]
pub struct InfoMidia {
    pub name: String,
    pub size: i64,
    pub mime: String,
    /// photo size type (photos only): which size the drive reads
    pub thumb: Option<String>,
}

/// A message with a file (or not: `info` is None for stickers, voice notes, round videos...).
#[derive(Clone, Debug)]
pub struct MsgMidia {
    pub id: i64,
    pub date: i64,
    pub caption: String,
    pub info: Option<InfoMidia>,
}

pub fn chat_ref(kind: &str, id: i64, hash: Option<i64>) -> ChatRef {
    ChatRef { kind: kind.into(), id: Some(id.to_string()), hash: hash.map(|h| h.to_string()), extra: Default::default() }
}

fn data_nome(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d_%H%M%S").to_string())
        .unwrap_or_else(|| "0000-00-00_000000".into())
}

fn ext_mime(m: &str) -> &'static str {
    match m {
        "video/mp4" => ".mp4",
        "video/quicktime" => ".mov",
        "video/x-matroska" => ".mkv",
        "video/webm" => ".webm",
        "audio/mpeg" => ".mp3",
        "audio/ogg" => ".ogg",
        "audio/mp4" => ".m4a",
        "audio/x-flac" | "audio/flac" => ".flac",
        "image/jpeg" => ".jpg",
        "image/png" => ".png",
        "image/webp" => ".webp",
        "application/pdf" => ".pdf",
        "application/zip" => ".zip",
        "application/vnd.android.package-archive" => ".apk",
        _ => "",
    }
}

/// Same rules as the JS edition's `infoMidia`: photos and documents count; stickers, GIFs, voice notes
/// and round videos do not.
pub fn info_midia(m: &tl::types::Message) -> Option<InfoMidia> {
    let (id, date) = (m.id, m.date as i64);
    match m.media.as_ref()? {
        tl::enums::MessageMedia::Photo(p) => {
            let tl::enums::Photo::Photo(ph) = p.photo.as_ref()? else { return None };
            let mut melhor: Option<(String, i64)> = None;
            for s in &ph.sizes {
                let (t, tam) = match s {
                    tl::enums::PhotoSize::Size(x) => (x.r#type.clone(), x.size as i64),
                    tl::enums::PhotoSize::Progressive(x) => (x.r#type.clone(), x.sizes.iter().copied().max().unwrap_or(0) as i64),
                    _ => continue,
                };
                if melhor.as_ref().is_none_or(|(_, m)| tam >= *m) {
                    melhor = Some((t, tam));
                }
            }
            let (t, tam) = melhor.filter(|(_, s)| *s > 0)?;
            Some(InfoMidia { name: format!("photo_{}_{id}.jpg", data_nome(date)), size: tam, mime: "image/jpeg".into(), thumb: Some(t) })
        }
        tl::enums::MessageMedia::Document(d) => {
            let tl::enums::Document::Document(doc) = d.document.as_ref()? else { return None };
            let (mut nome, mut audio, mut video, mut animado) = (None, None, None, false);
            for a in &doc.attributes {
                match a {
                    tl::enums::DocumentAttribute::Sticker(_) => return None,
                    tl::enums::DocumentAttribute::Animated => animado = true,
                    tl::enums::DocumentAttribute::Audio(x) => audio = Some(x),
                    tl::enums::DocumentAttribute::Video(x) => video = Some(x),
                    tl::enums::DocumentAttribute::Filename(f) => nome = Some(f.file_name.clone()),
                    _ => {}
                }
            }
            if audio.is_some_and(|a| a.voice) || video.is_some_and(|v| v.round_message) {
                return None;
            }
            // Telegram marks any silent video "animated" (like a GIF): skip only real GIFs, which
            // come without a file name (or as "*.gif.mp4"); a named video is a file
            if animado && nome.as_deref().is_none_or(|n| n.to_lowercase().ends_with(".gif.mp4")) {
                return None;
            }
            let mime = doc.mime_type.clone();
            if nome.is_none() {
                if let Some(a) = audio.filter(|a| a.performer.is_some() || a.title.is_some()) {
                    let n: Vec<&str> = [a.performer.as_deref(), a.title.as_deref()].into_iter().flatten().filter(|s| !s.is_empty()).collect();
                    let e = ext_mime(&mime);
                    nome = Some(format!("{}{}", n.join(" - "), if e.is_empty() { ".mp3" } else { e }));
                }
            }
            let nome = nome.unwrap_or_else(|| {
                let tipo = if video.is_some() { "video" } else if audio.is_some() { "audio" } else { "file" };
                format!("{tipo}_{}_{id}{}", data_nome(date), ext_mime(&mime))
            });
            Some(InfoMidia { name: nome, size: doc.size, mime, thumb: None })
        }
        _ => None,
    }
}

fn msg_midia(m: &tl::enums::Message) -> Option<MsgMidia> {
    let tl::enums::Message::Message(mm) = m else { return None };
    mm.media.as_ref()?;
    Some(MsgMidia { id: mm.id as i64, date: mm.date as i64, caption: mm.message.clone(), info: info_midia(mm) })
}

impl Tg {
    /// Calls Telegram, waiting out flood limits and short network errors.
    async fn pedir<R: tl::RemoteCall>(&self, r: &R) -> Result<R::Return> {
        let mut tentativa = 0;
        loop {
            match self.client.invoke(r).await {
                Ok(v) => return Ok(v),
                Err(e) if tentativa < 5 && (rpc_name(&e).is_some_and(|n| n.starts_with("FLOOD")) || !matches!(e, InvocationError::Rpc(_))) => {
                    tentativa += 1;
                    tokio::time::sleep(espera_erro(&e, tentativa)).await;
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Every group and channel in the account's chat list (up to 3000 chats).
    async fn todos_chats(&self) -> Result<Vec<tl::enums::Chat>> {
        let mut out = Vec::new();
        let mut d = self.client.iter_dialogs();
        let mut n = 0;
        while let Some(x) = d.next().await? {
            n += 1;
            if n > 3000 {
                break;
            }
            match x.peer() {
                grammers_client::peer::Peer::Channel(c) => out.push(tl::enums::Chat::Channel(c.raw.clone())),
                grammers_client::peer::Peer::Group(g) => out.push(g.raw.clone()),
                _ => {}
            }
        }
        Ok(out)
    }

    /// Saved Messages + the account's groups and channels (except TeleDisk's own channel).
    pub async fn listar_conversas(&self) -> Result<Vec<Conversa>> {
        let meu = self.canal().map(|c| c.id);
        let mut lista = vec![Conversa { key: "self".into(), title: "Saved Messages".into(), kind: "salvas", r: ChatRef { kind: "self".into(), id: None, hash: None, extra: Default::default() }, criador: true, admin: false, privado: true }];
        let mut vistos = std::collections::HashSet::new();
        for c in self.todos_chats().await? {
            match c {
                tl::enums::Chat::Channel(e) => {
                    if e.left || e.min || Some(e.id.to_string()) == meu || !vistos.insert(format!("c{}", e.id)) {
                        continue;
                    }
                    let Some(h) = e.access_hash else { continue };
                    lista.push(Conversa {
                        key: format!("c{}", e.id),
                        title: if e.title.is_empty() { "Untitled".into() } else { e.title.clone() },
                        kind: if e.megagroup { "grupo" } else { "canal" },
                        r: chat_ref("channel", e.id, Some(h)),
                        criador: e.creator,
                        admin: e.admin_rights.is_some(),
                        privado: e.username.is_none(),
                    });
                }
                tl::enums::Chat::Chat(e) => {
                    if e.deactivated || e.left || e.migrated_to.is_some() || !vistos.insert(format!("g{}", e.id)) {
                        continue;
                    }
                    lista.push(Conversa {
                        key: format!("g{}", e.id),
                        title: if e.title.is_empty() { "Untitled".into() } else { e.title.clone() },
                        kind: "grupo",
                        r: chat_ref("chat", e.id, None),
                        criador: e.creator,
                        admin: e.admin_rights.is_some(),
                        privado: true,
                    });
                }
                _ => {}
            }
        }
        Ok(lista)
    }

    /// Private channels (not groups) created by you, except TeleDisk's main channel: (ref, title).
    pub async fn meus_canais(&self) -> Result<Vec<(ChatRef, String)>> {
        let meu = self.canal().map(|c| c.id);
        let mut out = Vec::new();
        for c in self.todos_chats().await? {
            let tl::enums::Chat::Channel(e) = c else { continue };
            if !e.broadcast || !e.creator || e.username.is_some() || e.left || Some(e.id.to_string()) == meu {
                continue;
            }
            let Some(h) = e.access_hash else { continue };
            out.push((chat_ref("channel", e.id, Some(h)), if e.title.is_empty() { "Channel".into() } else { e.title.clone() }));
        }
        Ok(out)
    }

    /// Creates the private channel of a drive folder.
    pub async fn criar_canal(&self, titulo: &str) -> Result<ChatRef> {
        let r = self
            .pedir(&tl::functions::channels::CreateChannel {
                broadcast: true,
                megagroup: false,
                for_import: false,
                forum: false,
                title: titulo.chars().take(128).collect(),
                about: "Folder of the TeleDisk drive. What you upload here shows up in the folder on your computer. #teledisk-folder".into(),
                geo_point: None,
                address: None,
                ttl_period: None,
            })
            .await?;
        for c in updates_chats(&r) {
            if let tl::enums::Chat::Channel(ch) = c {
                return Ok(chat_ref("channel", ch.id, Some(ch.access_hash.unwrap_or(0))));
            }
        }
        bail!("Telegram did not return the new channel")
    }

    /// Forwards messages without re-uploading the files (no "forwarded from" header).
    /// Returns the new message ids in the same order (None where Telegram did not forward one).
    pub async fn encaminhar(&self, de: Option<&ChatRef>, ids: &[i64], para: &ChatRef) -> Result<Vec<Option<i64>>> {
        let mut out = Vec::with_capacity(ids.len());
        for lote in ids.chunks(100) {
            let random: Vec<i64> = lote.iter().map(|_| rand::thread_rng().gen()).collect();
            let u = self
                .pedir(&tl::functions::messages::ForwardMessages {
                    silent: true,
                    background: false,
                    with_my_score: false,
                    drop_author: true,
                    drop_media_captions: false,
                    noforwards: false,
                    allow_paid_floodskip: false,
                    from_ephemeral: false,
                    from_peer: self.peer_de(de)?,
                    id: lote.iter().map(|&x| x as i32).collect(),
                    random_id: random.clone(),
                    to_peer: self.peer_de(Some(para))?,
                    top_msg_id: None,
                    reply_to: None,
                    schedule_date: None,
                    schedule_repeat_period: None,
                    send_as: None,
                    quick_reply_shortcut: None,
                    effect: None,
                    video_timestamp: None,
                    allow_paid_stars: None,
                    suggested_post: None,
                })
                .await?;
            // random_id -> new id (UpdateMessageID), in the order they were sent
            let mut mapa = HashMap::new();
            let mut novos = Vec::new();
            for x in updates_list(&u) {
                match x {
                    tl::enums::Update::MessageId(m) => {
                        mapa.insert(m.random_id, m.id as i64);
                    }
                    tl::enums::Update::NewChannelMessage(m) => novos.push(m.message),
                    tl::enums::Update::NewMessage(m) => novos.push(m.message),
                    _ => {}
                }
            }
            if mapa.is_empty() {
                // no ids by random_id: take the new messages in order
                let mut ns: Vec<i64> = novos.iter().filter_map(|m| if let tl::enums::Message::Message(mm) = m { Some(mm.id as i64) } else { None }).collect();
                ns.sort_unstable();
                out.extend((0..lote.len()).map(|i| ns.get(i).copied()));
            } else {
                out.extend(random.iter().map(|r| mapa.get(r).copied()));
            }
        }
        Ok(out)
    }

    /// For each id: does the message still exist with a file?
    pub async fn mensagens_existem(&self, r: &ChatRef, ids: &[i64]) -> Result<Vec<bool>> {
        let mut out = Vec::with_capacity(ids.len());
        for lote in ids.chunks(100) {
            let msgs = self.buscar_mensagens(Some(r), lote).await?;
            let tem: std::collections::HashSet<i64> = msgs.iter().filter_map(|m| if let tl::enums::Message::Message(mm) = m { mm.media.as_ref().map(|_| mm.id as i64) } else { None }).collect();
            out.extend(lote.iter().map(|i| tem.contains(i)));
        }
        Ok(out)
    }

    /// Is the channel still there (and joined)? On a network error: true (when in doubt, leave it alone).
    pub async fn canal_existe(&self, r: &ChatRef) -> bool {
        let Ok(ic) = input_channel(r.id.as_deref().unwrap_or("0"), r.hash.as_deref().unwrap_or("0")) else { return false };
        match self.client.invoke(&tl::functions::channels::GetChannels { id: vec![ic] }).await {
            Ok(tl::enums::messages::Chats::Chats(c)) => matches!(c.chats.first(), Some(tl::enums::Chat::Channel(ch)) if !ch.left),
            Ok(tl::enums::messages::Chats::Slice(c)) => matches!(c.chats.first(), Some(tl::enums::Chat::Channel(ch)) if !ch.left),
            Err(e) => !rpc_name(&e).is_some_and(|n| n.starts_with("CHANNEL_INVALID") || n.starts_with("CHANNEL_PRIVATE") || n.starts_with("CHANNEL_PUBLIC_GROUP_NA")),
        }
    }

    /// Messages with a file in a chat, id > min_id, newest first. `filtros`: None = every message
    /// (a folder channel); Some = Telegram's media filters (Sync).
    async fn varrer(&self, r: &ChatRef, min_id: i64, filtros: Option<&[tl::enums::MessagesFilter]>, cancelado: &(dyn Fn() -> bool + Sync)) -> Result<Vec<MsgMidia>> {
        let peer = self.peer_de(Some(r))?;
        let mut out = Vec::new();
        let mut vistos = std::collections::HashSet::new();
        let lista: Vec<Option<tl::enums::MessagesFilter>> = match filtros {
            None => vec![None],
            Some(f) => f.iter().cloned().map(Some).collect(),
        };
        for filtro in lista {
            let mut offset = 0i32;
            loop {
                if cancelado() {
                    return Ok(out);
                }
                let res = match &filtro {
                    None => self.pedir(&tl::functions::messages::GetHistory { peer: peer.clone(), offset_id: offset, offset_date: 0, add_offset: 0, limit: 100, max_id: 0, min_id: min_id as i32, hash: 0 }).await?,
                    Some(f) => {
                        self.pedir(&tl::functions::messages::Search {
                            peer: peer.clone(),
                            q: String::new(),
                            from_id: None,
                            saved_peer_id: None,
                            saved_reaction: None,
                            top_msg_id: None,
                            filter: f.clone(),
                            min_date: 0,
                            max_date: 0,
                            offset_id: offset,
                            add_offset: 0,
                            limit: 100,
                            max_id: 0,
                            min_id: min_id as i32,
                            hash: 0,
                        })
                        .await?
                    }
                };
                let msgs = mensagens_de(res);
                let menor = msgs
                    .iter()
                    .map(|m| match m {
                        tl::enums::Message::Message(x) => x.id,
                        tl::enums::Message::Service(x) => x.id,
                        tl::enums::Message::Empty(x) => x.id,
                    })
                    .min();
                for m in &msgs {
                    if let Some(x) = msg_midia(m) {
                        if x.id > min_id && vistos.insert(x.id) {
                            out.push(x);
                        }
                    }
                }
                match menor {
                    Some(m) if (m as i64) > min_id + 1 && msgs.len() >= 100 => offset = m,
                    _ => break,
                }
            }
        }
        Ok(out)
    }

    /// Photos, videos, files and music of a chat (Sync).
    pub async fn varrer_midia(&self, r: &ChatRef, min_id: i64, cancelado: &(dyn Fn() -> bool + Sync)) -> Result<Vec<MsgMidia>> {
        use tl::enums::MessagesFilter as F;
        self.varrer(r, min_id, Some(&[F::InputMessagesFilterPhotoVideo, F::InputMessagesFilterDocument, F::InputMessagesFilterMusic]), cancelado).await
    }

    /// Deletes a channel (used by the live test to clean up its temporary channels).
    pub async fn apagar_canal(&self, r: &ChatRef) -> Result<()> {
        let ic = input_channel(r.id.as_deref().unwrap_or("0"), r.hash.as_deref().unwrap_or("0"))?;
        self.pedir(&tl::functions::channels::DeleteChannel { channel: ic }).await?;
        Ok(())
    }

    /// Every message with a file in a folder channel.
    pub async fn varrer_canal(&self, r: &ChatRef, min_id: i64) -> Result<Vec<MsgMidia>> {
        self.varrer(r, min_id, None, &|| false).await
    }
}
