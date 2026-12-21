//! FTP server on 127.0.0.1 so Samsung's My Files can open the drive (Network storage → FTP).
//! My Files does not list other apps' document providers, but it does connect to FTP servers.
//!
//! Listings come straight from the index; reading, writing, deleting, folders and renames go
//! through the engine's local WebDAV server, so encryption, folder channels and big files behave
//! exactly as in the Files app and on the desktop.

use async_trait::async_trait;
use futures_util::StreamExt;
use unftp_core::auth::{AuthenticationError, Authenticator, Credentials, DefaultUser, Principal};
use unftp_core::storage::{Error, ErrorKind, Fileinfo, Metadata, StorageBackend, FEATURE_RESTART};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use teledisk_core::engine::Engine;
use teledisk_core::index::{norm, Node};
use tokio::io::AsyncWriteExt;

/// The port My Files is set up with. Fixed, so the saved network storage keeps working.
pub const PORTA: u16 = 2121;
pub const USUARIO: &str = "teledisk";

/// The FTP password: made once, kept in the app's private storage.
pub fn senha(dados: &Path) -> String {
    let f = dados.join("ftp-password.txt");
    if let Ok(s) = std::fs::read_to_string(&f) {
        let s = s.trim().to_string();
        if s.len() >= 8 {
            return s;
        }
    }
    const ALFA: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let s: String = (0..10).map(|_| ALFA[rand::random::<usize>() % ALFA.len()] as char).collect();
    let _ = std::fs::write(&f, &s);
    s
}

/// Starts the server once per process. Errors (the port is taken) end up in the app's log.
pub fn iniciar(e: Arc<Engine>, senha: String) {
    tokio::spawn(async move {
        let e2 = Arc::clone(&e);
        let gerar = Box::new(move || Td { e: Arc::clone(&e2), http: reqwest::Client::builder().no_proxy().build().unwrap_or_default() });
        let auth = Arc::new(Senha(senha));
        let r = libunftp::ServerBuilder::with_authenticator(gerar, auth)
            .greeting("TeleDisk")
            .passive_ports(50000..=50999)
            .idle_session_timeout(3600)
            .build();
        match r {
            Ok(s) => {
                if let Err(x) = s.listen(format!("127.0.0.1:{PORTA}")).await {
                    e.log(format!("My Files (FTP) server stopped: {x}"));
                }
            }
            Err(x) => e.log(format!("My Files (FTP) server did not start: {x}")),
        }
    });
}

#[derive(Debug)]
struct Senha(String);

#[async_trait]
impl Authenticator for Senha {
    async fn authenticate(&self, usuario: &str, c: &Credentials) -> Result<Principal, AuthenticationError> {
        let ok = usuario == USUARIO && c.password.as_deref().is_some_and(|p| p.len() == self.0.len() && p.as_bytes().iter().zip(self.0.as_bytes()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0);
        if ok {
            Ok(Principal { username: usuario.into() })
        } else {
            Err(AuthenticationError::BadPassword)
        }
    }
}

struct Td {
    e: Arc<Engine>,
    http: reqwest::Client,
}

impl fmt::Debug for Td {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TeleDisk")
    }
}

#[derive(Debug, Clone)]
pub struct Meta {
    dir: bool,
    tam: u64,
    mtime: i64,
}

impl Metadata for Meta {
    fn len(&self) -> u64 {
        self.tam
    }
    fn is_dir(&self) -> bool {
        self.dir
    }
    fn is_file(&self) -> bool {
        !self.dir
    }
    fn is_symlink(&self) -> bool {
        false
    }
    fn modified(&self) -> Result<SystemTime, Error> {
        Ok(SystemTime::UNIX_EPOCH + Duration::from_millis(self.mtime.max(0) as u64))
    }
    fn gid(&self) -> u32 {
        0
    }
    fn uid(&self) -> u32 {
        0
    }
}

fn meta(n: &Node) -> Meta {
    Meta { dir: n.is_dir(), tam: if n.is_dir() { 0 } else { n.size() }, mtime: n.mtime }
}

/// FTP path (relative to "/", either slash) → drive path.
fn caminho<P: AsRef<Path>>(p: P) -> String {
    let s = p.as_ref().to_string_lossy().replace('\\', "/");
    norm(&format!("/{s}"))
}

const SEGMENTO: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');

fn erro(k: ErrorKind, m: impl Into<String>) -> Error {
    Error::new(k, std::io::Error::other(m.into()))
}

impl Td {
    /// URL of a drive path on the local WebDAV server, and its token.
    fn url(&self, p: &str) -> Result<(String, String), Error> {
        let (porta, token) = self.e.webdav_local().ok_or_else(|| erro(ErrorKind::TransientFileNotAvailable, "TeleDisk is not signed in"))?;
        let enc: Vec<String> = p.split('/').map(|s| percent_encoding::utf8_percent_encode(s, SEGMENTO).to_string()).collect();
        Ok((format!("http://127.0.0.1:{porta}{}", enc.join("/")), token))
    }

    async fn pedir(&self, metodo: &str, p: &str, extra: &[(&str, String)]) -> Result<reqwest::Response, Error> {
        let (url, token) = self.url(p)?;
        let m = reqwest::Method::from_bytes(metodo.as_bytes()).map_err(|x| erro(ErrorKind::LocalError, x.to_string()))?;
        let mut r = self.http.request(m, url).bearer_auth(token);
        for (k, v) in extra {
            r = r.header(*k, v);
        }
        let resp = r.send().await.map_err(|x| erro(ErrorKind::TransientFileNotAvailable, x.to_string()))?;
        verificar(resp)
    }

    fn no(&self, p: &str) -> Option<Node> {
        self.e.index.lock().unwrap().get(p).cloned()
    }
}

fn verificar(r: reqwest::Response) -> Result<reqwest::Response, Error> {
    let s = r.status();
    if s.is_success() {
        return Ok(r);
    }
    let k = match s.as_u16() {
        404 | 409 | 412 => ErrorKind::PermanentFileNotAvailable,
        401 | 403 | 423 => ErrorKind::PermissionDenied,
        405 => ErrorKind::PermanentFileNotAvailable,
        507 => ErrorKind::InsufficientStorageSpaceError,
        _ => ErrorKind::LocalError,
    };
    Err(erro(k, format!("HTTP {s}")))
}

#[async_trait]
impl StorageBackend<DefaultUser> for Td {
    type Metadata = Meta;

    fn supported_features(&self) -> u32 {
        FEATURE_RESTART
    }

    async fn metadata<P: AsRef<Path> + Send + fmt::Debug>(&self, _: &DefaultUser, path: P) -> Result<Meta, Error> {
        let p = caminho(path);
        self.no(&p).map(|n| meta(&n)).ok_or_else(|| Error::from(ErrorKind::PermanentFileNotAvailable))
    }

    async fn list<P: AsRef<Path> + Send + fmt::Debug>(&self, _: &DefaultUser, path: P) -> Result<Vec<Fileinfo<PathBuf, Meta>>, Error> {
        let p = caminho(path);
        let ix = self.e.index.lock().unwrap();
        match ix.get(&p) {
            Some(n) if n.is_dir() => {}
            Some(_) => return Err(ErrorKind::PermanentDirectoryNotAvailable.into()),
            None => return Err(ErrorKind::PermanentFileNotAvailable.into()),
        }
        let mut v: Vec<Fileinfo<PathBuf, Meta>> = ix.list(&p).into_iter().map(|n| Fileinfo { path: PathBuf::from(&n.path), metadata: meta(n) }).collect();
        v.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(v)
    }

    async fn get<P: AsRef<Path> + Send + fmt::Debug>(&self, _: &DefaultUser, path: P, inicio: u64) -> Result<Box<dyn tokio::io::AsyncRead + Send + Sync + Unpin>, Error> {
        let p = caminho(path);
        let n = self.no(&p).ok_or_else(|| Error::from(ErrorKind::PermanentFileNotAvailable))?;
        if n.is_dir() {
            return Err(ErrorKind::PermanentFileNotAvailable.into());
        }
        if n.size() == 0 || inicio >= n.size() {
            return Ok(Box::new(tokio::io::empty()));
        }
        let resp = self.pedir("GET", &p, &[("Range", format!("bytes={inicio}-"))]).await?;
        // The HTTP body is not Sync: pump it through a pipe, which is.
        let (mut w, r) = tokio::io::duplex(1 << 20);
        tokio::spawn(async move {
            let mut s = resp.bytes_stream();
            while let Some(Ok(b)) = s.next().await {
                if w.write_all(&b).await.is_err() {
                    break;
                }
            }
            let _ = w.shutdown().await;
        });
        Ok(Box::new(r))
    }

    async fn put<P: AsRef<Path> + Send + fmt::Debug, R: tokio::io::AsyncRead + Send + Sync + Unpin + 'static>(&self, _: &DefaultUser, input: R, path: P, inicio: u64) -> Result<u64, Error> {
        if inicio > 0 {
            return Err(erro(ErrorKind::CommandNotImplemented, "resuming an upload is not supported"));
        }
        let p = caminho(path);
        let (url, token) = self.url(&p)?;
        let n = Arc::new(AtomicU64::new(0));
        let n2 = Arc::clone(&n);
        let corpo = tokio_util::io::ReaderStream::with_capacity(input, 256 * 1024).map(move |r| {
            if let Ok(b) = &r {
                n2.fetch_add(b.len() as u64, Ordering::Relaxed);
            }
            r
        });
        let resp = self.http.put(url).bearer_auth(token).body(reqwest::Body::wrap_stream(corpo)).send().await.map_err(|x| erro(ErrorKind::LocalError, x.to_string()))?;
        verificar(resp)?;
        Ok(n.load(Ordering::Relaxed))
    }

    async fn del<P: AsRef<Path> + Send + fmt::Debug>(&self, _: &DefaultUser, path: P) -> Result<(), Error> {
        let p = caminho(path);
        match self.no(&p) {
            Some(n) if n.is_dir() => return Err(ErrorKind::PermanentFileNotAvailable.into()),
            None => return Err(ErrorKind::PermanentFileNotAvailable.into()),
            _ => {}
        }
        self.pedir("DELETE", &p, &[]).await.map(|_| ())
    }

    async fn mkd<P: AsRef<Path> + Send + fmt::Debug>(&self, _: &DefaultUser, path: P) -> Result<(), Error> {
        let p = caminho(path);
        self.pedir("MKCOL", &p, &[]).await.map(|_| ())
    }

    async fn rename<P: AsRef<Path> + Send + fmt::Debug>(&self, _: &DefaultUser, de: P, para: P) -> Result<(), Error> {
        let (de, para) = (caminho(de), caminho(para));
        let (destino, _) = self.url(&para)?;
        self.pedir("MOVE", &de, &[("Destination", destino), ("Overwrite", "F".into())]).await.map(|_| ())
    }

    async fn rmd<P: AsRef<Path> + Send + fmt::Debug>(&self, _: &DefaultUser, path: P) -> Result<(), Error> {
        let p = caminho(path);
        match self.no(&p) {
            Some(n) if n.is_dir() && p != "/" => {}
            _ => return Err(ErrorKind::PermanentDirectoryNotAvailable.into()),
        }
        self.pedir("DELETE", &p, &[]).await.map(|_| ())
    }

    async fn cwd<P: AsRef<Path> + Send + fmt::Debug>(&self, _: &DefaultUser, path: P) -> Result<(), Error> {
        let p = caminho(path);
        match self.no(&p) {
            Some(n) if n.is_dir() => Ok(()),
            _ => Err(ErrorKind::PermanentDirectoryNotAvailable.into()),
        }
    }
}
