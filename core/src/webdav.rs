//! Local WebDAV server (127.0.0.1) that exposes the index + Telegram as a file system.
//! rclone mounts it as a drive letter (Windows, WinFsp) or a folder (Linux/macOS, FUSE).

use crate::index::{base_of, key_of, norm, parent_of, FsError, IndexStore, Kind, Node, Part};
use crate::tg::Tg;
use anyhow::anyhow;
use bytes::Bytes;
use http_body_util::{combinators::BoxBody, BodyExt, Full, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;

/// Below Telegram's 2 GB per-file limit: bigger files become several messages.
pub const PART_SIZE: u64 = 1900 * 1024 * 1024;
const FAKE_TOTAL: u64 = 1u64 << 50; // 1 PB: the drive shows as "infinite"
const MAX_CORPO: usize = 1024 * 1024;
const CARENCIA_APAGAR: Duration = Duration::from_secs(120);

type Body = BoxBody<Bytes, std::io::Error>;

/// What the server needs from the rest of the app.
pub trait Ganchos: Send + Sync {
    /// The index changed (save + schedule a backup).
    fn mudou(&self);
    fn log(&self, linha: String);
    /// A transfer started, advanced or ended (refresh the window).
    fn atividade(&self);
    /// Key for new uploads when encryption is on.
    fn chave_cifra(&self) -> Option<crate::cifra::Key>;
    /// Something new is in this root folder (created, moved or copied in, or uploaded before it had a
    /// channel): its channel is created and files are forwarded into it shortly after.
    fn pasta_pendente(&self, _p: &str) {}
}

#[derive(Clone, Debug, Serialize)]
pub struct Atividade {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: &'static str, // "enviando" (uploading) | "baixando" (downloading)
    pub name: String,
    pub done: u64,
    pub total: u64,
    pub started: i64,
}

struct Rastreio {
    a: Atividade,
    done: Arc<AtomicU64>,
}

pub struct DriveServer {
    pub index: Arc<Mutex<IndexStore>>,
    pub tg: Arc<Tg>,
    token: String,
    ganchos: Arc<dyn Ganchos>,
    ativos: Mutex<HashMap<String, Rastreio>>,
    orfas: Mutex<Vec<Part>>,
    orfas_agendado: Mutex<Option<tokio::task::JoinHandle<()>>>,
    pub port: Mutex<u16>,
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('\'', "&apos;").replace('"', "&quot;")
}

const SEGMENTO: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');

fn href_of(p: &str, is_dir: bool) -> String {
    let enc = p.split('/').map(|s| percent_encoding::utf8_percent_encode(s, SEGMENTO).to_string()).collect::<Vec<_>>().join("/");
    if is_dir && !enc.ends_with('/') { enc + "/" } else { enc }
}

fn mime(p: &str) -> &'static str {
    let ext = p.rsplit('.').next().unwrap_or("").to_lowercase();
    match ext.as_str() {
        "txt" => "text/plain",
        "html" => "text/html",
        "json" => "application/json",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "mp4" => "video/mp4",
        "mkv" => "video/x-matroska",
        "mp3" => "audio/mpeg",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

fn etag(n: &Node) -> String {
    let t: Vec<String> = n
        .parts()
        .iter()
        .map(|x| match &x.chat {
            Some(c) => format!("{}{}.{}", &c.kind[..1], c.id.as_deref().unwrap_or(""), x.msg_id),
            None => x.msg_id.to_string(),
        })
        .collect();
    format!("\"{}-{}\"", t.join("-"), n.size())
}

fn http_date(ms: i64) -> String {
    let t = std::time::UNIX_EPOCH + Duration::from_millis(ms.max(0) as u64);
    httpdate::fmt_http_date(t)
}

fn iso_date(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).unwrap_or_default().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn vazio(code: StatusCode) -> Response<Body> {
    let mut r = Response::new(Full::new(Bytes::new()).map_err(|e| match e {}).boxed());
    *r.status_mut() = code;
    r
}

fn texto(code: StatusCode, s: impl Into<String>) -> Response<Body> {
    let mut r = Response::new(Full::new(Bytes::from(s.into())).map_err(|e| match e {}).boxed());
    *r.status_mut() = code;
    r.headers_mut().insert("Content-Type", "text/plain; charset=utf-8".parse().unwrap());
    r
}

fn xml(code: StatusCode, s: String) -> Response<Body> {
    let mut r = texto(code, s);
    r.headers_mut().insert("Content-Type", "application/xml; charset=utf-8".parse().unwrap());
    r
}

fn status_de(k: Kind) -> StatusCode {
    match k {
        Kind::NotFound => StatusCode::NOT_FOUND,
        Kind::Exists => StatusCode::PRECONDITION_FAILED,
        Kind::IsDir => StatusCode::METHOD_NOT_ALLOWED,
        Kind::NotDir => StatusCode::CONFLICT,
        Kind::Perm => StatusCode::FORBIDDEN,
        Kind::Inval => StatusCode::BAD_REQUEST,
    }
}

fn falha(e: FsError) -> Response<Body> {
    texto(status_de(e.kind), e.msg)
}

fn path_de_uri(path: &str) -> String {
    norm(&percent_encoding::percent_decode_str(path).decode_utf8_lossy())
}

/// Top-level folder of a path ("/Docs/a/b" -> "/Docs").
fn topo(p: &str) -> Option<String> {
    let n = norm(p);
    let seg = n.split('/').nth(1).filter(|s| !s.is_empty())?;
    Some(format!("/{seg}"))
}

impl DriveServer {
    pub fn new(index: Arc<Mutex<IndexStore>>, tg: Arc<Tg>, token: String, ganchos: Arc<dyn Ganchos>) -> Arc<Self> {
        Arc::new(DriveServer {
            index,
            tg,
            token,
            ganchos,
            ativos: Mutex::new(HashMap::new()),
            orfas: Mutex::new(Vec::new()),
            orfas_agendado: Mutex::new(None),
            port: Mutex::new(0),
        })
    }

    /// Starts listening on 127.0.0.1 (random port). Returns the port.
    pub async fn listen(self: &Arc<Self>) -> anyhow::Result<u16> {
        let l = TcpListener::bind("127.0.0.1:0").await?;
        let port = l.local_addr()?.port();
        *self.port.lock().unwrap() = port;
        let me = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = l.accept().await else { continue };
                let _ = stream.set_nodelay(true);
                let me = Arc::clone(&me);
                tokio::spawn(async move {
                    let svc = service_fn(move |req| {
                        let me = Arc::clone(&me);
                        async move { Ok::<_, Infallible>(me.handle(req).await) }
                    });
                    let _ = http1::Builder::new().keep_alive(true).serve_connection(TokioIo::new(stream), svc).await;
                });
            }
        });
        Ok(port)
    }

    /// Bearer token rclone must send.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Transfers in progress (for the window).
    pub fn atividades(&self) -> Vec<Atividade> {
        self.ativos
            .lock()
            .unwrap()
            .values()
            .map(|r| {
                let mut a = r.a.clone();
                a.done = r.done.load(Ordering::Relaxed);
                a
            })
            .collect()
    }

    pub fn enviando(&self) -> bool {
        self.ativos.lock().unwrap().values().any(|r| r.a.kind == "enviando")
    }

    fn rastrear(&self, kind: &'static str, name: String, total: u64) -> (String, Arc<AtomicU64>) {
        let id = hex::encode(rand::random::<[u8; 4]>());
        let done = Arc::new(AtomicU64::new(0));
        let a = Atividade { id: id.clone(), kind, name, done: 0, total, started: crate::index::now_ms() };
        self.ativos.lock().unwrap().insert(id.clone(), Rastreio { a, done: Arc::clone(&done) });
        self.ganchos.atividade();
        (id, done)
    }
    fn parar(&self, id: &str) {
        self.ativos.lock().unwrap().remove(id);
        self.ganchos.atividade();
    }

    async fn handle(self: Arc<Self>, req: Request<Incoming>) -> Response<Body> {
        let auth = req.headers().get("authorization").map(|v| v.as_bytes().to_vec()).unwrap_or_default();
        let esperado = format!("Bearer {}", self.token);
        if auth.len() != esperado.len() || !bool::from(auth.ct_eq(esperado.as_bytes())) {
            let mut r = vazio(StatusCode::UNAUTHORIZED);
            r.headers_mut().insert("WWW-Authenticate", "Bearer".parse().unwrap());
            return r;
        }
        let p = path_de_uri(req.uri().path());
        let mut r = match req.method().as_str() {
            "OPTIONS" => {
                let mut r = vazio(StatusCode::OK);
                r.headers_mut().insert("Allow", "OPTIONS, GET, HEAD, PUT, DELETE, PROPFIND, PROPPATCH, MKCOL, MOVE, COPY, LOCK, UNLOCK".parse().unwrap());
                r
            }
            "PROPFIND" => self.propfind(req, &p).await,
            "PROPPATCH" => self.proppatch(req, &p).await,
            "GET" | "HEAD" => self.get(req, &p).await,
            "PUT" => self.put(req, &p).await,
            "DELETE" => self.delete(&p),
            "MKCOL" => self.mkcol(req, &p).await,
            "MOVE" | "COPY" => self.move_copy(req, &p),
            "LOCK" => self.lock(req, &p).await,
            "UNLOCK" => vazio(StatusCode::NO_CONTENT),
            _ => vazio(StatusCode::METHOD_NOT_ALLOWED),
        };
        r.headers_mut().insert("DAV", "1,2".parse().unwrap());
        r.headers_mut().insert("MS-Author-Via", "DAV".parse().unwrap());
        r
    }

    /// Small XML bodies (PROPFIND, LOCK...). Anything past 1 MB is drained and ignored.
    async fn ler_corpo(req: Request<Incoming>) -> String {
        let mut body = req.into_body();
        let mut out = Vec::new();
        let mut grande = false;
        while let Some(f) = body.frame().await {
            let Ok(f) = f else { return String::new() };
            if let Ok(d) = f.into_data() {
                if out.len() + d.len() > MAX_CORPO {
                    grande = true;
                } else if !grande {
                    out.extend_from_slice(&d);
                }
            }
        }
        if grande { String::new() } else { String::from_utf8_lossy(&out).into_owned() }
    }

    fn prop_xml(&self, n: &Node, usado: u64) -> String {
        let is_dir = n.is_dir();
        let name = if n.path == "/" { "TeleDisk".to_string() } else { base_of(&n.path) };
        let mut props = format!(
            "<D:displayname>{}</D:displayname><D:getlastmodified>{}</D:getlastmodified><D:creationdate>{}</D:creationdate>",
            esc(&name),
            http_date(n.mtime),
            iso_date(n.ctime.unwrap_or(n.mtime))
        );
        if is_dir {
            props += "<D:resourcetype><D:collection/></D:resourcetype>";
            if n.path == "/" {
                props += &format!("<D:quota-used-bytes>{usado}</D:quota-used-bytes><D:quota-available-bytes>{}</D:quota-available-bytes>", FAKE_TOTAL - usado.min(FAKE_TOTAL));
            }
        } else {
            props += &format!(
                "<D:resourcetype/><D:getcontentlength>{}</D:getcontentlength><D:getcontenttype>{}</D:getcontenttype><D:getetag>{}</D:getetag>",
                n.size(),
                mime(&n.path),
                esc(&etag(n))
            );
        }
        props += "<D:supportedlock><D:lockentry><D:lockscope><D:exclusive/></D:lockscope><D:locktype><D:write/></D:locktype></D:lockentry></D:supportedlock>";
        format!("<D:response><D:href>{}</D:href><D:propstat><D:prop>{props}</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>", esc(&href_of(&n.path, is_dir)))
    }

    async fn propfind(&self, req: Request<Incoming>, p: &str) -> Response<Body> {
        let depth0 = req.headers().get("depth").is_some_and(|d| d == "0");
        Self::ler_corpo(req).await;
        let mut ix = self.index.lock().unwrap();
        let usado = ix.stats().bytes;
        let Some(node) = ix.get(p) else { return vazio(StatusCode::NOT_FOUND) };
        let mut x = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?><D:multistatus xmlns:D=\"DAV:\">");
        x += &self.prop_xml(node, usado);
        if !depth0 && node.is_dir() {
            for c in ix.list(p) {
                x += &self.prop_xml(c, usado);
            }
        }
        x += "</D:multistatus>";
        xml(StatusCode::MULTI_STATUS, x)
    }

    async fn proppatch(&self, req: Request<Incoming>, p: &str) -> Response<Body> {
        let body = Self::ler_corpo(req).await;
        let Some(node) = self.index.lock().unwrap().get(p).cloned() else { return vazio(StatusCode::NOT_FOUND) };
        // Accepts (and ignores) Windows properties, answering OK for each one
        let mut nomes: Vec<String> = Vec::new();
        for tag in body.split('<').skip(1) {
            let nome = tag.split(|c: char| c.is_whitespace() || c == '>' || c == '/').next().unwrap_or("");
            let nome = nome.rsplit(':').next().unwrap_or("");
            if nome.is_empty() || nome.starts_with('?') || ["propertyupdate", "set", "prop", "remove"].contains(&nome) || !nome.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_') {
                continue;
            }
            if !nomes.iter().any(|n| n == nome) {
                nomes.push(nome.to_string());
            }
        }
        let props: String = nomes.iter().map(|n| format!("<Z:{n} xmlns:Z=\"urn:schemas-microsoft-com:\"/>")).collect();
        xml(
            StatusCode::MULTI_STATUS,
            format!(
                "<?xml version=\"1.0\" encoding=\"utf-8\"?><D:multistatus xmlns:D=\"DAV:\"><D:response><D:href>{}</D:href><D:propstat><D:prop>{props}</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response></D:multistatus>",
                esc(&href_of(&node.path, node.is_dir()))
            ),
        )
    }

    async fn get(self: &Arc<Self>, req: Request<Incoming>, p: &str) -> Response<Body> {
        let head = req.method() == Method::HEAD;
        let Some(node) = self.index.lock().unwrap().get(p).cloned() else { return vazio(StatusCode::NOT_FOUND) };
        if node.is_dir() {
            let itens: String = self
                .index
                .lock()
                .unwrap()
                .list(p)
                .iter()
                .map(|c| format!("<li><a href=\"{}\">{}{}</a></li>", esc(&href_of(&c.path, c.is_dir())), esc(&base_of(&c.path)), if c.is_dir() { "/" } else { "" }))
                .collect();
            let mut r = texto(StatusCode::OK, if head { String::new() } else { format!("<!doctype html><meta charset=\"utf-8\"><h3>{}</h3><ul>{itens}</ul>", esc(&node.path)) });
            r.headers_mut().insert("Content-Type", "text/html; charset=utf-8".parse().unwrap());
            return r;
        }
        let size = node.size();
        let (mut start, mut end, mut status) = (0u64, size.saturating_sub(1), StatusCode::OK);
        if let Some(range) = req.headers().get("range").and_then(|v| v.to_str().ok()) {
            if size > 0 {
                if let Some(spec) = range.strip_prefix("bytes=") {
                    let (a, b) = spec.split_once('-').unwrap_or((spec, ""));
                    let a = a.trim();
                    let b = b.split(',').next().unwrap_or("").trim();
                    if a.is_empty() {
                        start = size.saturating_sub(b.parse().unwrap_or(0));
                    } else {
                        start = a.parse().unwrap_or(0);
                        if !b.is_empty() {
                            end = b.parse::<u64>().unwrap_or(end).min(size - 1);
                        }
                    }
                    if start >= size || start > end {
                        let mut r = vazio(StatusCode::RANGE_NOT_SATISFIABLE);
                        r.headers_mut().insert("Content-Range", format!("bytes */{size}").parse().unwrap());
                        return r;
                    }
                    status = StatusCode::PARTIAL_CONTENT;
                }
            }
        }
        if node.parts().iter().any(|x| x.cx.is_some()) && self.tg.chave.lock().unwrap().is_none() {
            self.ganchos.log(format!("Encrypted file without the password on this PC: {} (enter the password in Settings > Encryption)", node.path));
            return texto(StatusCode::FORBIDDEN, "Encrypted file: the encryption password is missing on this PC");
        }
        let len = if size == 0 { 0 } else { end - start + 1 };
        let corpo: Body = if head || size == 0 {
            Full::new(Bytes::new()).map_err(|e| match e {}).boxed()
        } else {
            let (tx, rx) = tokio::sync::mpsc::channel::<anyhow::Result<Bytes>>(8);
            let me = Arc::clone(self);
            let nome = base_of(&node.path);
            let partes = node.parts().to_vec();
            tokio::spawn(async move {
                let (id, done) = me.rastrear("baixando", nome.clone(), len);
                let mut part_start = 0u64;
                for part in &partes {
                    let ps = part.size.max(0) as u64;
                    let part_end = part_start + ps.saturating_sub(1);
                    if ps > 0 && part_end >= start && part_start <= end {
                        let s = start.max(part_start) - part_start;
                        let e = end.min(part_end) - part_start;
                        let (ptx, mut prx) = tokio::sync::mpsc::channel(4);
                        let (tg, pp) = (Arc::clone(&me.tg), part.clone());
                        let leitor = tokio::spawn(async move { tg.ler_intervalo(&pp, s, e, ptx).await });
                        let mut parou = false;
                        while let Some(r) = prx.recv().await {
                            if let Ok(b) = &r {
                                done.fetch_add(b.len() as u64, Ordering::Relaxed);
                            } else if let Err(e) = &r {
                                me.ganchos.log(format!("Failed to read {}: {e}", nome));
                            }
                            let erro = r.is_err();
                            if tx.send(r).await.is_err() || erro {
                                parou = true;
                                break;
                            }
                        }
                        leitor.abort();
                        if parou {
                            break;
                        }
                    }
                    part_start += ps;
                }
                me.parar(&id);
            });
            let stream = futures_util::stream::unfold(rx, |mut rx| async move {
                rx.recv().await.map(|r| (r.map(Frame::data).map_err(|e| std::io::Error::other(e.to_string())), rx))
            });
            BodyExt::boxed(StreamBody::new(stream))
        };
        let mut r = Response::new(corpo);
        *r.status_mut() = status;
        let h = r.headers_mut();
        h.insert("Content-Type", mime(&node.path).parse().unwrap());
        h.insert("Content-Length", len.to_string().parse().unwrap());
        h.insert("Accept-Ranges", "bytes".parse().unwrap());
        h.insert("Last-Modified", http_date(node.mtime).parse().unwrap());
        if let Ok(v) = etag(&node).parse() {
            h.insert("ETag", v);
        }
        if status == StatusCode::PARTIAL_CONTENT {
            h.insert("Content-Range", format!("bytes {start}-{end}/{size}").parse().unwrap());
        }
        r
    }

    /// Channel of a "folder = channel" (JS version's Sync feature) for uploads under that folder, if active.
    fn canal_para(&self, p: &str) -> Option<crate::index::ChatRef> {
        let top = topo(p)?;
        if key_of(&top) == key_of(p) {
            return None;
        }
        let ix = self.index.lock().unwrap();
        let e = ix.meta.get("pastas")?.get(key_of(&top))?;
        if e.get("off").and_then(|v| v.as_bool()) == Some(true) {
            return None;
        }
        serde_json::from_value(e.get("ref")?.clone()).ok()
    }

    async fn put(self: &Arc<Self>, req: Request<Incoming>, p: &str) -> Response<Body> {
        if p == "/" {
            return vazio(StatusCode::METHOD_NOT_ALLOWED);
        }
        let existia = {
            let ix = self.index.lock().unwrap();
            match ix.get(&parent_of(p)) {
                Some(par) if par.is_dir() => {}
                _ => return texto(StatusCode::CONFLICT, "Parent folder does not exist"),
            }
            match ix.get(p) {
                Some(n) if n.is_dir() => return vazio(StatusCode::METHOD_NOT_ALLOWED),
                Some(_) => true,
                None => false,
            }
        };
        let nome = base_of(p);
        let total: Option<u64> = req.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|s| s.parse().ok());
        let n_partes = total.map(|t| t.div_ceil(PART_SIZE).max(1));
        let chave = self.ganchos.chave_cifra();
        let chat = self.canal_para(p);
        let (id, done) = self.rastrear("enviando", nome.clone(), total.unwrap_or(0));
        let inicio = Instant::now();
        let mut partes: Vec<Part> = Vec::new();
        let r: anyhow::Result<()> = async {
            let mut body = req.into_body();
            let mut envio: Option<crate::tg::Envio> = None;
            let mut no_envio = 0u64;
            let mut antes = 0u64;
            let abrir = |i: usize| -> crate::tg::Envio {
                let tam = total.map(|t| PART_SIZE.min(t - i as u64 * PART_SIZE));
                let multi = n_partes.map(|n| n > 1);
                let nome_tg = if chave.is_some() {
                    format!("{}.tdc", hex::encode(rand::random::<[u8; 8]>()))
                } else if multi == Some(true) || (multi.is_none() && i > 0) {
                    format!("{nome}.part{:03}", i + 1)
                } else {
                    nome.clone()
                };
                self.tg.novo_envio(&nome_tg, tam, chat.clone(), chave)
            };
            let fechar = |envio: crate::tg::Envio, i: usize| async move {
                let caption = if chave.is_some() {
                    "🔒 TeleDisk (encrypted file)".to_string()
                } else if n_partes.unwrap_or(1) > 1 || (n_partes.is_none() && i > 0) {
                    format!("📁 {p} (part {}{})", i + 1, n_partes.map(|n| format!("/{n}")).unwrap_or_default())
                } else {
                    format!("📁 {p}")
                };
                envio.concluir(&caption).await
            };
            while let Some(f) = body.frame().await {
                let f = f.map_err(|e| anyhow!("Upload cancelled ({e})"))?;
                let Ok(mut chunk) = f.into_data() else { continue };
                while !chunk.is_empty() {
                    if envio.is_none() {
                        envio = Some(abrir(partes.len()));
                        no_envio = 0;
                    }
                    let e = envio.as_mut().unwrap();
                    let take = chunk.len().min((PART_SIZE - no_envio) as usize);
                    e.escrever(chunk.split_to(take)).await?;
                    no_envio += take as u64;
                    done.store(antes + e.progresso.load(Ordering::Relaxed), Ordering::Relaxed);
                    if no_envio >= PART_SIZE {
                        let r = fechar(envio.take().unwrap(), partes.len()).await?;
                        antes += r.size;
                        partes.push(self.parte(r, chat.clone()));
                    }
                }
            }
            if let Some(e) = envio.take() {
                if no_envio > 0 {
                    let r = fechar(e, partes.len()).await?;
                    partes.push(self.parte(r, chat.clone()));
                }
            }
            let recebido: u64 = partes.iter().map(|x| x.size as u64).sum();
            if let Some(t) = total {
                if recebido != t {
                    anyhow::bail!("Incomplete upload ({recebido} of {t} bytes)");
                }
            }
            Ok(())
        }
        .await;
        self.parar(&id);
        if let Err(e) = r {
            // undo what was already uploaded
            if !partes.is_empty() {
                let (tg, ids, c) = (Arc::clone(&self.tg), partes.iter().map(|x| x.msg_id).collect::<Vec<_>>(), chat.clone());
                tokio::spawn(async move { tg.apagar_mensagens(&ids, c.as_ref()).await });
            }
            self.ganchos.log(format!("Upload failed: {p} ({e})"));
            return texto(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
        }
        let size: u64 = partes.iter().map(|x| x.size as u64).sum();
        let old = match self.index.lock().unwrap().put_file(p, size, partes, None) {
            Ok(o) => o,
            Err(e) => return falha(e),
        };
        self.ganchos.mudou();
        if chat.is_none() {
            self.ganchos.pasta_pendente(p);
        }
        let seg = inicio.elapsed().as_secs_f64().max(0.1);
        self.ganchos.log(format!(
            "Uploaded to Telegram: {p} ({:.1} MB in {} s{})",
            size as f64 / 1048576.0,
            seg.round(),
            if chave.is_some() { ", encrypted" } else { "" }
        ));
        self.apagar_orfas_depois(old, Some(CARENCIA_APAGAR));
        vazio(if existia { StatusCode::NO_CONTENT } else { StatusCode::CREATED })
    }

    fn parte(&self, r: crate::tg::Enviado, chat: Option<crate::index::ChatRef>) -> Part {
        let dono = chat.as_ref().map(|_| true);
        Part { msg_id: r.msg_id, size: r.size as i64, chat, dono, thumb: None, cx: r.cx, extra: Default::default() }
    }

    /// Deletes from Telegram the messages no file uses anymore. With a grace period it waits first:
    /// if someone is still reading the old version, nothing breaks. Deletes are batched (~300 ms).
    pub fn apagar_orfas_depois(self: &Arc<Self>, parts: Vec<Part>, carencia: Option<Duration>) {
        if parts.is_empty() {
            return;
        }
        if let Some(c) = carencia {
            let me = Arc::clone(self);
            tokio::spawn(async move {
                tokio::time::sleep(c).await;
                me.apagar_orfas_depois(parts, None);
            });
            return;
        }
        self.orfas.lock().unwrap().extend(parts);
        let mut ag = self.orfas_agendado.lock().unwrap();
        if ag.as_ref().is_some_and(|h| !h.is_finished()) {
            return;
        }
        let me = Arc::clone(self);
        *ag = Some(tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let lote = std::mem::take(&mut *me.orfas.lock().unwrap());
            me.apagar_orfas(lote).await;
        }));
    }

    /// Waits for the deletes queued so far (shutdown).
    pub async fn aguardar_orfas(&self) {
        let h = self.orfas_agendado.lock().unwrap().take();
        if let Some(h) = h {
            let _ = h.await;
        }
        let resto = std::mem::take(&mut *self.orfas.lock().unwrap());
        self.apagar_orfas(resto).await;
    }

    async fn apagar_orfas(&self, parts: Vec<Part>) {
        let mut grupos: HashMap<String, (Option<crate::index::ChatRef>, Vec<i64>)> = HashMap::new();
        {
            let mut ix = self.index.lock().unwrap();
            let usados = ix.used_tags();
            // only TeleDisk's channels (main and folders); messages of imported chats are never deleted
            for x in parts {
                if x.chat.is_some() && x.dono != Some(true) {
                    continue;
                }
                if usados.contains(&x.tag()) {
                    continue;
                }
                let k = x.chat.as_ref().map(|c| serde_json::to_string(c).unwrap_or_default()).unwrap_or_default();
                grupos.entry(k).or_insert_with(|| (x.chat.clone(), Vec::new())).1.push(x.msg_id);
            }
        }
        for (_, (chat, ids)) in grupos {
            if let Err(e) = self.tg.apagar_mensagens(&ids, chat.as_ref()).await {
                self.ganchos.log(format!("Could not delete old messages: {e}"));
            }
        }
    }

    /// Folder = channel (JS version): deleting the folder keeps the channel and its files on Telegram.
    fn antes_de_apagar(&self, p: &str) -> bool {
        let Some(top) = topo(p) else { return false };
        if key_of(&top) != key_of(p) {
            return false;
        }
        let mut ix = self.index.lock().unwrap();
        let Some(e) = ix.meta.get_mut("pastas").and_then(|m| m.get_mut(key_of(&top))).and_then(|e| e.as_object_mut()) else { return false };
        if e.get("off").and_then(|v| v.as_bool()) == Some(true) {
            return false;
        }
        e.insert("off".into(), Value::Bool(true));
        e.insert("at".into(), json!(crate::index::now_ms()));
        let titulo = e.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string();
        drop(ix);
        self.ganchos.log(format!("Folder \"{}\" removed from the drive. The channel \"{titulo}\" and its files stay on Telegram.", base_of(&top)));
        true
    }

    fn delete(self: &Arc<Self>, p: &str) -> Response<Body> {
        let manter = self.antes_de_apagar(p);
        let r = self.index.lock().unwrap().remove(p);
        match r {
            Ok(removed) => {
                self.ganchos.mudou();
                if !manter {
                    self.apagar_orfas_depois(removed, None);
                }
                vazio(StatusCode::NO_CONTENT)
            }
            Err(e) => falha(e),
        }
    }

    async fn mkcol(&self, req: Request<Incoming>, p: &str) -> Response<Body> {
        Self::ler_corpo(req).await;
        let r = {
            let mut ix = self.index.lock().unwrap();
            if ix.get(p).is_some() {
                return vazio(StatusCode::METHOD_NOT_ALLOWED);
            }
            if ix.get(&parent_of(p)).is_none() {
                return vazio(StatusCode::CONFLICT);
            }
            ix.mkdir(p)
        };
        match r {
            Ok(()) => {
                self.ganchos.mudou();
                self.ganchos.pasta_pendente(p);
                vazio(StatusCode::CREATED)
            }
            Err(e) => falha(e),
        }
    }

    /// Folder = channel bookkeeping when a top-level folder is renamed or moved (keeps the JS version's meta in step).
    fn ao_mover(self: &Arc<Self>, from: &str, to: &str) {
        let (Some(de), para) = (topo(from), topo(to)) else { return };
        if key_of(&de) != key_of(from) {
            return;
        }
        let renomear = {
            let mut ix = self.index.lock().unwrap();
            let Some(m) = ix.meta.get_mut("pastas").and_then(|m| m.as_object_mut()) else { return };
            let Some(mut e) = m.remove(&key_of(&de)) else { return };
            let agora = crate::index::now_ms();
            match para.filter(|t| key_of(t) == key_of(to)) {
                Some(novo) => {
                    let titulo = base_of(&novo);
                    e["path"] = json!(novo);
                    e["title"] = json!(titulo);
                    e["at"] = json!(agora);
                    let r = if e.get("off").and_then(|v| v.as_bool()) == Some(true) { None } else { e.get("ref").cloned().map(|r| (r, titulo)) };
                    m.insert(key_of(&novo), e);
                    r
                }
                None => {
                    // the folder is no longer at the root: the channel is kept (switched off)
                    e["off"] = json!(true);
                    e["at"] = json!(agora);
                    m.insert(key_of(&de), e);
                    None
                }
            }
        };
        if let Some((r, titulo)) = renomear {
            let me = Arc::clone(self);
            tokio::spawn(async move {
                let id = r.get("id").and_then(|v| v.as_str()).unwrap_or("0").to_string();
                let hash = r.get("hash").and_then(|v| v.as_str()).unwrap_or("0").to_string();
                if let Err(e) = me.tg.renomear_canal(&id, &hash, &titulo).await {
                    me.ganchos.log(format!("Could not rename the channel: {e}"));
                }
            });
        }
    }

    fn move_copy(self: &Arc<Self>, req: Request<Incoming>, p: &str) -> Response<Body> {
        let Some(dest) = req.headers().get("destination").and_then(|v| v.to_str().ok()) else { return texto(StatusCode::BAD_REQUEST, "Missing Destination") };
        let dest_path = match dest.find("://") {
            Some(i) => {
                let resto = &dest[i + 3..];
                resto.find('/').map(|j| &resto[j..]).unwrap_or("/")
            }
            None => dest,
        };
        let dest_path = path_de_uri(dest_path.split(['?', '#']).next().unwrap_or("/"));
        let overwrite = req.headers().get("overwrite").map(|v| !v.as_bytes().eq_ignore_ascii_case(b"F")).unwrap_or(true);
        let mover = req.method().as_str() == "MOVE";
        let (r, existia) = {
            let mut ix = self.index.lock().unwrap();
            let existia = ix.get(&dest_path).is_some();
            (if mover { ix.move_(p, &dest_path, overwrite) } else { ix.copy(p, &dest_path, overwrite) }, existia)
        };
        match r {
            Ok(removed) => {
                if mover {
                    self.ao_mover(p, &dest_path);
                }
                self.ganchos.mudou();
                self.ganchos.pasta_pendente(&dest_path);
                self.apagar_orfas_depois(removed, None);
                vazio(if existia { StatusCode::NO_CONTENT } else { StatusCode::CREATED })
            }
            Err(e) => falha(e),
        }
    }

    async fn lock(&self, req: Request<Incoming>, p: &str) -> Response<Body> {
        Self::ler_corpo(req).await;
        let token = format!("opaquelocktoken:{}", hex::encode(rand::random::<[u8; 16]>()));
        let criou = {
            let mut ix = self.index.lock().unwrap();
            // Windows creates an empty file with LOCK before the PUT
            ix.get(p).is_none() && ix.get(&parent_of(p)).is_some_and(|n| n.is_dir()) && ix.put_file(p, 0, vec![], None).is_ok()
        };
        if criou {
            self.ganchos.mudou();
        }
        let mut r = xml(
            StatusCode::OK,
            format!("<?xml version=\"1.0\" encoding=\"utf-8\"?><D:prop xmlns:D=\"DAV:\"><D:lockdiscovery><D:activelock><D:locktype><D:write/></D:locktype><D:lockscope><D:exclusive/></D:lockscope><D:depth>0</D:depth><D:timeout>Second-3600</D:timeout><D:locktoken><D:href>{token}</D:href></D:locktoken></D:activelock></D:lockdiscovery></D:prop>"),
        );
        r.headers_mut().insert("Lock-Token", format!("<{token}>").parse().unwrap());
        r
    }
}
