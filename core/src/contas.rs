//! Several Telegram accounts on one computer, each with its own drive.
//! The first account keeps the data folder it always had ("main"); every other one lives in
//! `<data>/accounts/<id>/` with its own config, session, index, cache and log. The folders are the
//! list: nothing else needs to be kept in step.

use crate::engine::Engine;
use anyhow::{bail, Result};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const PRINCIPAL: &str = "main";
const PASTA: &str = "accounts";
const ATIVA: &str = "active-account";

/// Where an account's data lives.
pub fn pasta(base: &Path, id: &str) -> PathBuf {
    if id == PRINCIPAL {
        base.to_path_buf()
    } else {
        base.join(PASTA).join(id)
    }
}

/// Account ids, the main one first, the others in the order they were added.
pub fn lista(base: &Path) -> Vec<String> {
    let mut outras: Vec<(u32, String)> = std::fs::read_dir(base.join(PASTA))
        .map(|d| {
            d.flatten()
                .filter(|e| e.path().is_dir())
                .filter_map(|e| e.file_name().to_str().map(String::from))
                .filter(|n| id_valido(n))
                .map(|n| (numero(&n), n))
                .collect()
        })
        .unwrap_or_default();
    outras.sort();
    std::iter::once(PRINCIPAL.to_string()).chain(outras.into_iter().map(|(_, n)| n)).collect()
}

fn numero(id: &str) -> u32 {
    id.rsplit('-').next().and_then(|n| n.parse().ok()).unwrap_or(u32::MAX)
}

/// Ids are folder names typed by people on servers: letters, digits, '-' and '_' only.
pub fn id_valido(id: &str) -> bool {
    !id.is_empty() && id.len() <= 40 && id != PRINCIPAL && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// A free id for a new account: account-2, account-3, ...
pub fn novo_id(base: &Path) -> String {
    let usados = lista(base);
    (2..).map(|n| format!("account-{n}")).find(|id| !usados.contains(id) && !pasta(base, id).exists()).unwrap()
}

/// The account the window showed last.
pub fn ativa(base: &Path) -> String {
    let id = std::fs::read_to_string(base.join(ATIVA)).unwrap_or_default().trim().to_string();
    if lista(base).contains(&id) {
        id
    } else {
        PRINCIPAL.into()
    }
}

pub fn gravar_ativa(base: &Path, id: &str) {
    let _ = std::fs::write(base.join(ATIVA), id);
}

/// Gives a new account defaults that do not collide with the others: its own drive letter
/// (Windows), mount folder (Linux/macOS) and volume name, and the API key of `modelo` if it has one
/// (one api_id works for any number of Telegram accounts).
pub async fn preparar(nova: &Engine, id: &str, outras: &[Arc<Engine>], modelo: Option<&Engine>) -> Result<()> {
    let n = numero(id);
    let usadas: Vec<String> = outras.iter().filter_map(|e| e.config.lock().unwrap().letter.clone().or_else(|| Some("T".into()))).collect();
    let livres = crate::mount::letras_livres(None).await;
    let letra = livres.iter().rev().find(|l| !usadas.contains(l)).cloned();
    {
        let mut c = nova.config.lock().unwrap();
        if cfg!(windows) {
            c.letter = letra;
        } else {
            let p = dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")).join(if n == u32::MAX { format!("TeleDisk-{id}") } else { format!("TeleDisk-{n}") });
            c.pasta_montagem = Some(p.to_string_lossy().into_owned());
        }
        // a network that needs another port for Telegram needs it for every account
        c.tg_porta = modelo.and_then(|m| m.config.lock().unwrap().tg_porta);
        c.volume = Some(if n == u32::MAX { format!("TeleDisk {id}") } else { format!("TeleDisk {n}") });
    }
    nova.save_config();
    if let Some((id, hash)) = modelo.and_then(|m| m.chave_api()) {
        nova.salvar_chave_api(&id.to_string(), &hash)?;
    }
    Ok(())
}

/// Deletes an account's folder (after it was signed out and shut down).
pub fn apagar(base: &Path, id: &str) -> Result<()> {
    if !id_valido(id) {
        bail!("The main account cannot be removed. Sign out instead.");
    }
    if ativa(base) == id {
        gravar_ativa(base, PRINCIPAL);
    }
    let p = pasta(base, id);
    if p.exists() {
        std::fs::remove_dir_all(&p)?;
    }
    if std::env::var_os("TELEDISK_SEM_CHAVEIRO").is_none() {
        crate::cofre_local::CofreLocal::esquecer(&crate::engine::conta_chaveiro(&p));
    }
    Ok(())
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn lista_e_ids() {
        let d = std::env::temp_dir().join(format!("teledisk-contas-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        assert_eq!(lista(&d), vec!["main"]);
        assert_eq!(novo_id(&d), "account-2");
        for id in ["account-10", "account-2", "work"] {
            std::fs::create_dir_all(pasta(&d, id)).unwrap();
        }
        assert_eq!(lista(&d), vec!["main", "account-2", "account-10", "work"]);
        assert_eq!(novo_id(&d), "account-3");
        assert!(!id_valido("main") && !id_valido("../x") && !id_valido("") && id_valido("work_2"));
        gravar_ativa(&d, "work");
        assert_eq!(ativa(&d), "work");
        apagar(&d, "work").unwrap();
        assert_eq!(std::fs::read_to_string(d.join(ATIVA)).unwrap(), "main");
        assert!(apagar(&d, "main").is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
