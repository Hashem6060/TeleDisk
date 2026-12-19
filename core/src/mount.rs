//! Mounts the local WebDAV server with rclone.
//! - Windows: a drive letter (rclone + WinFsp). Without WinFsp: Windows' own WebDAV client (`net use`, 50 MB per file).
//! - Linux: a folder (rclone + FUSE, `fusermount3`).
//! - macOS: a folder (`rclone nfsmount`: uses the system's NFS client, no macFUSE needed).
//!
//! IMPORTANT: this process serves the drive itself. Never touch the mounted path with blocking calls
//! on the async runtime: always through `tokio::fs` with a timeout.

use anyhow::{anyhow, bail, Result};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub enum Modo {
    #[serde(rename = "rclone")]
    Rclone,
    #[serde(rename = "netuse")]
    NetUse,
}

pub struct Opcoes {
    /// Windows: a letter ("T"). Linux/macOS: a folder path.
    pub alvo: String,
    pub port: u16,
    pub token: String,
    pub cache_gb: u32,
    pub com_cache: bool,
    /// Name shown in Explorer / Finder.
    pub volume: String,
}

pub struct Mounter {
    pub rclone: PathBuf,
    pub cache_dir: PathBuf,
    proc: Mutex<Option<Child>>,
    pub montado: Mutex<Option<(String, Modo)>>,
    log: Arc<dyn Fn(String) + Send + Sync>,
}

#[cfg(windows)]
const NO_WINDOW: u32 = 0x0800_0000;

fn comando(p: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(p);
    #[cfg(windows)]
    c.creation_flags(NO_WINDOW);
    c
}

/// Is WinFsp installed? (Windows only; other systems answer true.)
pub fn winfsp_instalado() -> bool {
    if !cfg!(windows) {
        return true;
    }
    ["C:\\Program Files (x86)\\WinFsp\\bin\\winfsp-x64.dll", "C:\\Program Files\\WinFsp\\bin\\winfsp-x64.dll"].iter().any(|p| Path::new(p).exists())
}

/// Is FUSE available? (Linux; Windows/macOS answer true.)
pub fn fuse_disponivel() -> bool {
    if !cfg!(target_os = "linux") {
        return true;
    }
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join("fusermount3").exists() || d.join("fusermount").exists()))
        .unwrap_or(false)
}

/// Does a path exist? Never blocks the caller for more than 3 s (no answer = treat it as in use).
pub async fn existe(p: &str) -> bool {
    match tokio::time::timeout(Duration::from_secs(3), tokio::fs::metadata(p.to_string())).await {
        Ok(Ok(_)) => true,
        Ok(Err(e)) => e.kind() != std::io::ErrorKind::NotFound,
        Err(_) => true,
    }
}

/// Windows: drive letters not in use, D..Z.
pub async fn letras_livres(pular: Option<&str>) -> Vec<String> {
    if !cfg!(windows) {
        return vec![];
    }
    let mut out = Vec::new();
    let mut checks = Vec::new();
    for c in b'D'..=b'Z' {
        let l = (c as char).to_string();
        if pular == Some(l.as_str()) {
            continue;
        }
        checks.push((l.clone(), tokio::spawn(async move { existe(&format!("{l}:\\")).await })));
    }
    for (l, h) in checks {
        if let Ok(false) = h.await {
            out.push(l);
        }
    }
    out
}

/// Default mount folder on Linux/macOS: ~/TeleDisk.
pub fn pasta_padrao() -> String {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")).join("TeleDisk").to_string_lossy().into_owned()
}

#[cfg(unix)]
async fn ponto_de_montagem(p: &str) -> bool {
    // a mount point lives on a different device than its parent folder
    use std::os::unix::fs::MetadataExt;
    let pai = Path::new(p).parent().map(|x| x.to_path_buf()).unwrap_or_else(|| PathBuf::from("/"));
    let a = tokio::time::timeout(Duration::from_secs(3), tokio::fs::metadata(p.to_string())).await;
    let b = tokio::fs::metadata(pai).await;
    matches!((a, b), (Ok(Ok(a)), Ok(b)) if a.dev() != b.dev())
}

impl Mounter {
    pub fn new(rclone: PathBuf, cache_dir: PathBuf, log: Arc<dyn Fn(String) + Send + Sync>) -> Self {
        Mounter { rclone, cache_dir, proc: Mutex::new(None), montado: Mutex::new(None), log }
    }

    pub fn tem_rclone(&self) -> bool {
        self.rclone.exists()
    }

    pub fn alvo(&self) -> Option<String> {
        self.montado.lock().unwrap().as_ref().map(|(a, _)| a.clone())
    }
    pub fn modo(&self) -> Option<Modo> {
        self.montado.lock().unwrap().as_ref().map(|(_, m)| m.clone())
    }

    /// The path the user opens: "T:\" on Windows, the folder elsewhere.
    pub fn caminho(&self) -> Option<String> {
        self.alvo().map(|a| if cfg!(windows) { format!("{a}:\\") } else { a })
    }

    pub async fn montar(&self, o: Opcoes) -> Result<Modo> {
        if cfg!(windows) {
            let l: String = o.alvo.chars().filter(|c| c.is_ascii_alphabetic()).take(1).collect::<String>().to_uppercase();
            let l = if l.is_empty() { "T".to_string() } else { l };
            if existe(&format!("{l}:\\")).await {
                bail!("Drive letter {l}: is already in use. Choose another one.");
            }
            if self.tem_rclone() && winfsp_instalado() {
                return self.montar_rclone(&format!("{l}:"), &l, &o).await;
            }
            (self.log)("WinFsp not found: using the native Windows mode (50 MB per file limit).".into());
            return self.montar_net_use(&l, o.port).await;
        }
        if !self.tem_rclone() {
            bail!("rclone was not found. Install it (https://rclone.org/install/) or put it next to TeleDisk.");
        }
        if cfg!(target_os = "linux") && !fuse_disponivel() {
            bail!("FUSE is not installed. Install the 'fuse3' package (e.g. sudo apt install fuse3) and try again.");
        }
        let pasta = if o.alvo.trim().is_empty() { pasta_padrao() } else { o.alvo.trim().to_string() };
        tokio::fs::create_dir_all(&pasta).await.map_err(|e| anyhow!("Cannot create the folder {pasta}: {e}"))?;
        let mut d = tokio::fs::read_dir(&pasta).await?;
        if d.next_entry().await?.is_some() {
            bail!("The folder {pasta} is not empty. Choose an empty folder for the drive.");
        }
        self.montar_rclone(&pasta, &pasta, &o).await
    }

    async fn montar_rclone(&self, alvo_rclone: &str, alvo: &str, o: &Opcoes) -> Result<Modo> {
        tokio::fs::create_dir_all(&self.cache_dir).await?;
        let conf = self.cache_dir.join("rclone-vazio.conf");
        if !conf.exists() {
            tokio::fs::write(&conf, "").await?;
        }
        let sub = if cfg!(target_os = "macos") { "nfsmount" } else { "mount" };
        let mut args: Vec<String> = vec![sub.into(), ":webdav:".into(), alvo_rclone.into(), format!("--webdav-url=http://127.0.0.1:{}/", o.port), "--webdav-vendor=other".into()];
        // Default: direct upload (no disk cache): a copy goes straight to Telegram. "With cache" keeps copies
        // on disk and allows editing files in place (also needed by nfsmount on macOS).
        if o.com_cache || cfg!(target_os = "macos") {
            args.extend(["--vfs-cache-mode=full".into(), format!("--vfs-cache-max-size={}G", o.cache_gb.max(1)), "--vfs-cache-max-age=168h".into(), "--vfs-write-back=3s".into()]);
        } else {
            args.push("--vfs-cache-mode=off".into());
        }
        args.extend(
            [
                "--vfs-read-chunk-size=16M",
                "--vfs-read-chunk-size-limit=256M",
                "--buffer-size=1M",
                "--dir-cache-time=10s",
                "--poll-interval=0",
                "--timeout=2h",
                "--contimeout=30s",
                "--low-level-retries=20",
                "--transfers=2",
                "--log-level=NOTICE",
                "--no-checksum",
            ]
            .map(String::from),
        );
        args.push(format!("--cache-dir={}", self.cache_dir.display()));
        args.push(format!("--config={}", conf.display()));
        if cfg!(windows) {
            args.extend([format!("--volname={}", o.volume), "-o".into(), "FileSystemName=TeleDisk".into()]);
        } else if cfg!(target_os = "macos") {
            args.push(format!("--volname={}", o.volume));
        }
        (self.log)(format!("Mounting with rclone at {alvo} {}", if o.com_cache { "(with disk cache)" } else { "(direct upload, no disk cache)" }));
        // the token goes in the environment, not on the command line (which any local process can read)
        let mut child = comando(&self.rclone)
            .args(&args)
            .env("RCLONE_WEBDAV_BEARER_TOKEN", &o.token)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| anyhow!("Cannot start rclone: {e}"))?;
        let ultimo = Arc::new(Mutex::new(String::new()));
        for s in [child.stdout.take().map(|x| Box::new(x) as Box<dyn tokio::io::AsyncRead + Send + Unpin>), child.stderr.take().map(|x| Box::new(x) as _)].into_iter().flatten() {
            let (log, ultimo) = (Arc::clone(&self.log), Arc::clone(&ultimo));
            tokio::spawn(async move {
                // normal warnings in direct mode (Windows tries to reserve the file size before copying)
                const RUIDO: [&str; 4] = ["can't change size without --vfs-cache-mode", "is recommended for this remote", "symlinks not supported", "have no hashes in common"];
                let mut l = BufReader::new(s).lines();
                while let Ok(Some(linha)) = l.next_line().await {
                    let t = linha.trim();
                    if t.is_empty() || RUIDO.iter().any(|r| t.contains(r)) {
                        continue;
                    }
                    *ultimo.lock().unwrap() = t.to_string();
                    log(format!("[rclone] {t}"));
                }
            });
        }
        *self.proc.lock().unwrap() = Some(child);
        for _ in 0..60 {
            let saiu = self.proc.lock().unwrap().as_mut().and_then(|c| c.try_wait().ok().flatten());
            if saiu.is_some() {
                self.proc.lock().unwrap().take();
                bail!("rclone could not mount: {}", ultimo.lock().unwrap());
            }
            #[cfg(unix)]
            let pronto = ponto_de_montagem(alvo).await;
            #[cfg(not(unix))]
            let pronto = existe(&format!("{alvo}:\\")).await;
            if pronto {
                *self.montado.lock().unwrap() = Some((alvo.to_string(), Modo::Rclone));
                return Ok(Modo::Rclone);
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        self.desmontar().await;
        bail!("Timed out waiting for the drive to appear. {}", ultimo.lock().unwrap())
    }

    async fn montar_net_use(&self, l: &str, port: u16) -> Result<Modo> {
        let _ = comando("sc").args(["start", "WebClient"]).output().await;
        let r = comando("net").args(["use", &format!("{l}:"), &format!("http://127.0.0.1:{port}/"), "/persistent:no"]).output().await?;
        if !r.status.success() {
            bail!(
                "Native mode failed (net use): {}{}\nInstall WinFsp (winfsp.dev) for the full mode.",
                String::from_utf8_lossy(&r.stdout).trim(),
                String::from_utf8_lossy(&r.stderr).trim()
            );
        }
        *self.montado.lock().unwrap() = Some((l.to_string(), Modo::NetUse));
        Ok(Modo::NetUse)
    }

    /// Has rclone exited by itself (drive gone)? Clears the state if so.
    pub fn caiu(&self) -> bool {
        let mut p = self.proc.lock().unwrap();
        let saiu = p.as_mut().is_some_and(|c| c.try_wait().ok().flatten().is_some());
        if saiu {
            p.take();
            *self.montado.lock().unwrap() = None;
        }
        saiu
    }

    pub async fn desmontar(&self) {
        let m = self.montado.lock().unwrap().take();
        if let Some((l, Modo::NetUse)) = &m {
            let _ = comando("net").args(["use", &format!("{l}:"), "/delete", "/y"]).output().await;
        }
        let child = self.proc.lock().unwrap().take();
        if let Some(mut c) = child {
            // a gentle stop first lets rclone unmount cleanly; then make sure it is gone
            #[cfg(unix)]
            if let Some(pid) = c.id() {
                let _ = comando("kill").args(["-TERM", &pid.to_string()]).output().await;
                if tokio::time::timeout(Duration::from_secs(5), c.wait()).await.is_ok() {
                    return;
                }
            }
            #[cfg(windows)]
            if let Some(pid) = c.id() {
                let _ = comando("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).output().await;
            }
            let _ = c.kill().await;
            #[cfg(target_os = "linux")]
            if let Some((p, _)) = &m {
                let _ = comando("fusermount3").args(["-u", "-z", p]).output().await;
                let _ = comando("fusermount").args(["-u", "-z", p]).output().await;
            }
            #[cfg(target_os = "macos")]
            if let Some((p, _)) = &m {
                let _ = comando("umount").args(["-f", p]).output().await;
            }
        }
    }
}
