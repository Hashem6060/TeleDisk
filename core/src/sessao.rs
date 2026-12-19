//! Telegram login session kept on disk, sealed with the local key (see `cofre_local`).
//! Only the home datacenter and the datacenter options with their auth keys are persisted;
//! peers and update state are rebuilt in memory (TeleDisk stores the channel's access hash itself).

use crate::cofre_local::CofreLocal;
use grammers_session::types::{ChannelState, DcOption, PeerId, PeerInfo, UpdateState, UpdatesState};
use grammers_session::{Session, SessionData};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;

type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

#[derive(Serialize, Deserialize)]
struct Persistido {
    home_dc: i32,
    dc_options: Vec<DcOption>,
}

#[derive(Debug)]
pub struct SessaoErro;
impl std::fmt::Display for SessaoErro {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("session lock poisoned")
    }
}
impl std::error::Error for SessaoErro {}

pub struct Sessao {
    data: Mutex<SessionData>,
    arquivo: Option<(PathBuf, CofreLocal)>,
    /// Port used for every datacenter instead of the stored one (networks that only let port 443
    /// through as HTTPS; Telegram also answers on 80 and 5222).
    porta: Option<u16>,
}

impl Sessao {
    /// A session saved in `arquivo` (or a fresh one if the file is missing or cannot be opened).
    pub fn abrir(arquivo: PathBuf, cofre: CofreLocal) -> Self {
        let mut data = SessionData::default();
        if let Some(p) = std::fs::read_to_string(&arquivo)
            .ok()
            .and_then(|s| cofre.abrir_selado(s.trim()).ok())
            .and_then(|b| serde_json::from_slice::<Persistido>(&b).ok())
        {
            data.home_dc = p.home_dc;
            for o in p.dc_options {
                data.dc_options.insert(o.id, o);
            }
        }
        Sessao { data: Mutex::new(data), arquivo: Some((arquivo, cofre)), porta: None }
    }

    /// A throw-away session (nothing written to disk).
    pub fn memoria() -> Self {
        Sessao { data: Mutex::new(SessionData::default()), arquivo: None, porta: None }
    }

    /// Connects to every datacenter on `porta` (None: the port Telegram gave).
    pub fn com_porta(mut self, porta: Option<u16>) -> Self {
        self.porta = porta;
        self
    }

    /// True if some datacenter has an auth key (a login may exist).
    pub fn tem_chave(&self) -> bool {
        self.data.lock().map(|d| d.dc_options.values().any(|o| o.auth_key.is_some())).unwrap_or(false)
    }

    fn salvar(&self) {
        let Some((arq, cofre)) = &self.arquivo else { return };
        let p = {
            let Ok(d) = self.data.lock() else { return };
            Persistido { home_dc: d.home_dc, dc_options: d.dc_options.values().cloned().collect() }
        };
        if let Ok(json) = serde_json::to_vec(&p) {
            let _ = crate::index::write_atomic(arq, cofre.selar(&json).as_bytes());
        }
    }

    /// Forgets the login (sign out).
    pub fn apagar(&self) {
        if let Ok(mut d) = self.data.lock() {
            *d = SessionData::default();
        }
        if let Some((arq, _)) = &self.arquivo {
            let _ = std::fs::remove_file(arq);
        }
    }

    pub fn set_home(&self, dc: i32) {
        if let Ok(mut d) = self.data.lock() {
            d.home_dc = dc;
        }
        self.salvar();
    }
}

impl Session for Sessao {
    type Error = SessaoErro;

    fn home_dc_id(&self) -> Result<i32, SessaoErro> {
        Ok(self.data.lock().map_err(|_| SessaoErro)?.home_dc)
    }

    fn set_home_dc_id(&self, dc_id: i32) -> BoxFuture<'_, Result<(), SessaoErro>> {
        Box::pin(async move {
            self.data.lock().map_err(|_| SessaoErro)?.home_dc = dc_id;
            self.salvar();
            Ok(())
        })
    }

    fn dc_option(&self, dc_id: i32) -> Result<Option<DcOption>, SessaoErro> {
        let mut o = self.data.lock().map_err(|_| SessaoErro)?.dc_options.get(&dc_id).cloned();
        if let (Some(o), Some(p)) = (o.as_mut(), self.porta) {
            o.ipv4.set_port(p);
            o.ipv6.set_port(p);
        }
        Ok(o)
    }

    fn set_dc_option(&self, dc_option: &DcOption) -> BoxFuture<'_, Result<(), SessaoErro>> {
        let o = dc_option.clone();
        Box::pin(async move {
            self.data.lock().map_err(|_| SessaoErro)?.dc_options.insert(o.id, o);
            self.salvar();
            Ok(())
        })
    }

    fn peer(&self, peer: PeerId) -> BoxFuture<'_, Result<Option<PeerInfo>, SessaoErro>> {
        Box::pin(async move { Ok(self.data.lock().map_err(|_| SessaoErro)?.peer_infos.get(&peer).cloned()) })
    }

    fn cache_peer(&self, peer: PeerInfo) -> BoxFuture<'_, Result<(), SessaoErro>> {
        Box::pin(async move {
            self.data
                .lock()
                .map_err(|_| SessaoErro)?
                .peer_infos
                .entry(peer.id())
                .or_insert_with(|| peer.clone())
                .extend_info(&peer);
            Ok(())
        })
    }

    fn updates_state(&self) -> BoxFuture<'_, Result<UpdatesState, SessaoErro>> {
        Box::pin(async move { Ok(self.data.lock().map_err(|_| SessaoErro)?.updates_state.clone()) })
    }

    fn set_update_state(&self, update: UpdateState) -> BoxFuture<'_, Result<(), SessaoErro>> {
        Box::pin(async move {
            let mut d = self.data.lock().map_err(|_| SessaoErro)?;
            match update {
                UpdateState::All(s) => d.updates_state = s,
                UpdateState::Primary { pts, date, seq } => {
                    d.updates_state.pts = pts;
                    d.updates_state.date = date;
                    d.updates_state.seq = seq;
                }
                UpdateState::Secondary { qts } => d.updates_state.qts = qts,
                UpdateState::Channel { id, pts } => {
                    d.updates_state.channels.retain(|c| c.id != id);
                    d.updates_state.channels.push(ChannelState { id, pts });
                }
            }
            Ok(())
        })
    }
}
