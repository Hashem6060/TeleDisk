//! Automatic updates from the GitHub Releases page.
//!
//! - Windows, installed: downloads `TeleDisk-Installer.exe` in the background, then installs it silently
//!   when TeleDisk quits (or right away with "Restart and update").
//! - Windows, portable: downloads `TeleDisk-Windows-Portable.zip`, takes the new `TeleDisk.exe` out of it,
//!   and swaps it in when TeleDisk quits.
//! - Linux and macOS: shows that a new version exists, with a link to download it.
//!
//! The download is checked against the SHA-256 that GitHub lists for the release file, and its size.
//! The swap runs in a small hidden PowerShell script that waits for this process to exit first.

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const API: &str = "https://api.github.com/repos/Hashem6060/TeleDisk/releases/latest";
const PAGINA: &str = "https://github.com/Hashem6060/TeleDisk/releases/latest";
const PRIMEIRA: Duration = Duration::from_secs(30); // first check, after startup has settled
const INTERVALO: Duration = Duration::from_secs(6 * 60 * 60); // then every 6 hours

/// Compares "1.2.3" versions (a leading "v" is ignored): Greater if `a` is newer.
pub fn comparar(a: &str, b: &str) -> std::cmp::Ordering {
    let p = |s: &str| -> Vec<u64> {
        s.trim_start_matches(['v', 'V']).split(['.', '-', '+']).take(3).map(|n| n.parse().unwrap_or(0)).collect()
    };
    let (mut x, mut y) = (p(a), p(b));
    x.resize(3, 0);
    y.resize(3, 0);
    x.cmp(&y)
}

#[derive(Clone)]
struct Info {
    /// parado | verificando | atual | baixando | pronto | disponivel | erro
    /// (idle | checking | up to date | downloading | ready to install | available to download | error)
    estado: &'static str,
    nova: Option<String>,
    progresso: u8,
    erro: Option<String>,
    url: String,
}

enum Pronto {
    Instalador(PathBuf),
    Portatil(PathBuf),
}

pub struct Atualizador {
    versao: String,
    portatil: bool,
    exe: PathBuf,
    pasta: PathBuf,
    info: Mutex<Info>,
    pronto: Mutex<Option<(String, Pronto)>>,
    http: reqwest::Client,
    log: Box<dyn Fn(String) + Send + Sync>,
    mudou: Box<dyn Fn() + Send + Sync>,
}

impl Atualizador {
    pub fn new(versao: &str, portatil: bool, data_dir: &Path, log: impl Fn(String) + Send + Sync + 'static, mudou: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        let exe = std::env::current_exe().unwrap_or_default();
        // a portable copy replaced by an update leaves the old program behind; remove it
        let _ = std::fs::remove_file(exe.with_extension("exe.old"));
        let http = reqwest::Client::builder()
            .user_agent(concat!("TeleDisk-updater/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(20))
            .build()
            .expect("http client");
        Arc::new(Self {
            versao: versao.to_string(),
            portatil,
            exe,
            pasta: data_dir.join("update"),
            info: Mutex::new(Info { estado: "parado", nova: None, progresso: 0, erro: None, url: PAGINA.into() }),
            pronto: Mutex::new(None),
            http,
            log: Box::new(log),
            mudou: Box::new(mudou),
        })
    }

    /// What the window shows (`state.atualizacao`).
    pub fn json(&self) -> Value {
        let i = self.info.lock().unwrap().clone();
        json!({ "estado": i.estado, "nova": i.nova, "progresso": i.progresso, "erro": i.erro, "url": i.url,
                "atual": self.versao, "portatil": self.portatil })
    }

    fn set(&self, f: impl FnOnce(&mut Info)) {
        f(&mut self.info.lock().unwrap());
        (self.mudou)();
    }

    pub fn iniciar(self: &Arc<Self>) {
        let eu = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(PRIMEIRA).await;
            loop {
                eu.verificar().await;
                tokio::time::sleep(INTERVALO).await;
            }
        });
    }

    /// Looks for a newer version now (and downloads it where it can be installed).
    pub async fn verificar(&self) {
        if matches!(self.info.lock().unwrap().estado, "verificando" | "baixando" | "pronto") {
            return;
        }
        self.set(|i| {
            i.estado = "verificando";
            i.erro = None;
        });
        if let Err(e) = self.verificar_().await {
            let m = format!("{e:#}");
            (self.log)(format!("[update] could not check for updates: {m}"));
            self.set(|i| {
                i.estado = "erro";
                i.erro = Some(m);
            });
        }
    }

    async fn verificar_(&self) -> Result<()> {
        let r: Value = self.http.get(API).header("Accept", "application/vnd.github+json").send().await?.error_for_status()?.json().await?;
        let tag = r["tag_name"].as_str().context("release has no tag")?.to_string();
        if let Some(u) = r["html_url"].as_str() {
            self.info.lock().unwrap().url = u.to_string();
        }
        if comparar(&tag, &self.versao) != std::cmp::Ordering::Greater {
            self.set(|i| {
                i.estado = "atual";
                i.nova = None;
            });
            return Ok(());
        }
        let nova = tag.trim_start_matches('v').to_string();
        // which file can update this copy (only on Windows, and not in a development build)
        let nome = match (cfg!(windows) && !cfg!(debug_assertions), self.portatil) {
            (true, false) => Some("TeleDisk-Installer.exe"),
            (true, true) => Some("TeleDisk-Windows-Portable.zip"),
            _ => None,
        };
        let asset = nome.and_then(|n| r["assets"].as_array()?.iter().find(|a| a["name"] == n).cloned());
        let Some(asset) = asset else {
            (self.log)(format!("[update] TeleDisk {nova} is available"));
            self.set(|i| {
                i.estado = "disponivel";
                i.nova = Some(nova);
            });
            return Ok(());
        };
        (self.log)(format!("[update] downloading TeleDisk {nova}"));
        self.set(|i| {
            i.estado = "baixando";
            i.nova = Some(nova.clone());
            i.progresso = 0;
        });
        let arq = self.baixar(&asset).await?;
        let pronto = if self.portatil { Pronto::Portatil(self.extrair_exe(&arq)?) } else { Pronto::Instalador(arq) };
        *self.pronto.lock().unwrap() = Some((nova.clone(), pronto));
        (self.log)(format!("[update] TeleDisk {nova} downloaded: it installs when TeleDisk restarts"));
        self.set(|i| {
            i.estado = "pronto";
            i.progresso = 100;
        });
        Ok(())
    }

    async fn baixar(&self, asset: &Value) -> Result<PathBuf> {
        use futures_util::StreamExt;
        use tokio::io::AsyncWriteExt;
        let nome = asset["name"].as_str().context("file name")?;
        let url = asset["browser_download_url"].as_str().context("download link")?;
        let tamanho = asset["size"].as_u64().unwrap_or(0);
        let digest = asset["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).map(|d| d.to_ascii_lowercase());
        let _ = tokio::fs::remove_dir_all(&self.pasta).await;
        tokio::fs::create_dir_all(&self.pasta).await?;
        let destino = self.pasta.join(nome);
        let parcial = self.pasta.join(format!("{nome}.part"));
        let resp = self.http.get(url).send().await?.error_for_status()?;
        let mut f = tokio::fs::File::create(&parcial).await?;
        let mut h = Sha256::new();
        let mut feito: u64 = 0;
        let mut corpo = resp.bytes_stream();
        while let Some(pedaco) = tokio::time::timeout(Duration::from_secs(60), corpo.next()).await.context("download stalled")? {
            let pedaco = pedaco?;
            h.update(&pedaco);
            f.write_all(&pedaco).await?;
            feito += pedaco.len() as u64;
            if let Some(pct) = (feito * 100).checked_div(tamanho) {
                let pct = pct.min(99) as u8;
                if pct != self.info.lock().unwrap().progresso {
                    self.set(|i| i.progresso = pct);
                }
            }
        }
        f.flush().await?;
        drop(f);
        if tamanho > 0 && feito != tamanho {
            bail!("the download is incomplete ({feito} of {tamanho} bytes)");
        }
        let hex = hex::encode(h.finalize());
        match digest {
            Some(d) if d != hex => bail!("the downloaded file is damaged (checksum mismatch)"),
            None => (self.log)("[update] GitHub listed no checksum for the file; only its size was checked".into()),
            _ => {}
        }
        tokio::fs::rename(&parcial, &destino).await?;
        Ok(destino)
    }

    /// Takes TeleDisk.exe out of the portable zip.
    fn extrair_exe(&self, zip: &Path) -> Result<PathBuf> {
        let mut z = zip::ZipArchive::new(std::fs::File::open(zip)?)?;
        let nome = (0..z.len())
            .filter_map(|i| z.by_index(i).ok().and_then(|f| f.name().ok().map(|n| n.to_string())))
            .find(|n| n.rsplit('/').next().is_some_and(|b| b.eq_ignore_ascii_case("TeleDisk.exe")))
            .context("TeleDisk.exe is not in the portable zip")?;
        let destino = self.pasta.join("TeleDisk.exe.new");
        let mut out = std::fs::File::create(&destino)?;
        std::io::copy(&mut z.by_name(&nome)?, &mut out)?;
        Ok(destino)
    }

    pub fn tem_pronta(&self) -> bool {
        self.pronto.lock().unwrap().is_some()
    }

    /// Starts the install of a downloaded update once this process has exited. Call right before
    /// exiting (after the drive is unmounted). `reiniciar`: open TeleDisk again afterwards.
    pub fn aplicar(&self, reiniciar: bool) -> bool {
        let Some((nova, p)) = self.pronto.lock().unwrap().take() else { return false };
        let q = |p: &Path| format!("'{}'", p.display().to_string().replace('\'', "''"));
        let exe = q(&self.exe);
        let passo = match &p {
            Pronto::Instalador(inst) => format!("Start-Process -Wait -FilePath {} -ArgumentList '/S'", q(inst)),
            Pronto::Portatil(novo) => {
                let velho = q(&self.exe.with_extension("exe.old"));
                format!("Remove-Item -LiteralPath {velho} -Force -ErrorAction SilentlyContinue; Move-Item -LiteralPath {exe} -Destination {velho} -Force; Move-Item -LiteralPath {} -Destination {exe} -Force", q(novo))
            }
        };
        let depois = if reiniciar { format!("; Start-Process -FilePath {exe}") } else { String::new() };
        let script = format!("$ErrorActionPreference='Stop'; Wait-Process -Id {} -Timeout 120 -ErrorAction SilentlyContinue; Start-Sleep -Milliseconds 500; {passo}{depois}", std::process::id());
        (self.log)(format!("[update] installing TeleDisk {nova}"));
        let mut c = std::process::Command::new("powershell.exe");
        c.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden", "-Command", &script]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        match c.spawn() {
            Ok(_) => true,
            Err(e) => {
                (self.log)(format!("[update] could not start the install: {e}"));
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::comparar;
    use std::cmp::Ordering::*;
    #[test]
    fn versoes() {
        assert_eq!(comparar("v0.12.0", "0.11.9"), Greater);
        assert_eq!(comparar("0.12.0", "v0.12.0"), Equal);
        assert_eq!(comparar("v0.12.1", "0.13.0"), Less);
        assert_eq!(comparar("v1.0", "0.99.99"), Greater);
    }

    #[test]
    fn exe_do_zip() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("td-zip-teste-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let arq = dir.join("p.zip");
        let mut w = zip::ZipWriter::new(std::fs::File::create(&arq).unwrap());
        let op = zip::write::SimpleFileOptions::default();
        w.start_file("TeleDisk/LEIA.txt", op).unwrap();
        w.write_all(b"x").unwrap();
        w.start_file("TeleDisk/TeleDisk.exe", op).unwrap();
        w.write_all(b"programa").unwrap();
        w.finish().unwrap();
        let a = super::Atualizador::new("0.1.0", true, &dir, |_| {}, || {});
        std::fs::create_dir_all(&a.pasta).unwrap();
        let exe = a.extrair_exe(&arq).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"programa");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
