//! The WebDAV server on a real socket, for everything that does not need Telegram
//! (auth, folders, listing, move/copy guards, LOCK placeholder, PROPPATCH).
use std::sync::{Arc, Mutex};
use teledisk_core::index::IndexStore;
use teledisk_core::sessao::Sessao;
use teledisk_core::tg::Tg;
use teledisk_core::webdav::{DriveServer, Ganchos};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct G(Mutex<u32>);
impl Ganchos for G {
    fn mudou(&self) {
        *self.0.lock().unwrap() += 1;
    }
    fn log(&self, _: String) {}
    fn atividade(&self) {}
    fn chave_cifra(&self) -> Option<teledisk_core::cifra::Key> {
        None
    }
}

async fn req(port: u16, metodo: &str, path: &str, headers: &[(&str, &str)], body: &str) -> (u16, String) {
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut r = format!("{metodo} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
    for (k, v) in headers {
        r += &format!("{k}: {v}\r\n");
    }
    r += "\r\n";
    r += body;
    s.write_all(r.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let txt = String::from_utf8_lossy(&out).into_owned();
    let code = txt.split(' ').nth(1).unwrap_or("0").parse().unwrap_or(0);
    (code, txt)
}

#[tokio::test(flavor = "multi_thread")]
async fn webdav_tree_operations() {
    let dir = tempfile::tempdir().unwrap();
    let index = Arc::new(Mutex::new(IndexStore::new(dir.path().join("index.json"))));
    let tg = Tg::conectar(1, "00000000000000000000000000000000", Arc::new(Sessao::memoria()));
    let g = Arc::new(G(Mutex::new(0)));
    let srv = DriveServer::new(Arc::clone(&index), tg, "tok".into(), g.clone());
    let port = srv.listen().await.unwrap();
    let auth = [("Authorization", "Bearer tok")];

    // no token / wrong token
    assert_eq!(req(port, "PROPFIND", "/", &[], "").await.0, 401);
    assert_eq!(req(port, "PROPFIND", "/", &[("Authorization", "Bearer tox")], "").await.0, 401);

    assert_eq!(req(port, "MKCOL", "/Docs", &auth, "").await.0, 201);
    assert_eq!(req(port, "MKCOL", "/Docs", &auth, "").await.0, 405);
    assert_eq!(req(port, "MKCOL", "/Nope/Sub", &auth, "").await.0, 409);
    assert_eq!(req(port, "MKCOL", "/Docs/Caf%C3%A9%20%26%20co", &auth, "").await.0, 201);

    let (code, body) = req(port, "PROPFIND", "/Docs", &[auth[0], ("Depth", "1")], "").await;
    assert_eq!(code, 207);
    assert!(body.contains("<D:href>/Docs/Caf%C3%A9%20%26%20co/</D:href>"), "{body}");
    assert!(body.contains("<D:displayname>Café &amp; co</D:displayname>"));

    // Windows creates an empty file with LOCK before the PUT
    let (code, body) = req(port, "LOCK", "/Docs/novo.txt", &auth, "<lockinfo/>").await;
    assert_eq!(code, 200);
    assert!(body.contains("opaquelocktoken:"));
    assert!(index.lock().unwrap().get("/docs/NOVO.TXT").is_some());

    // move into itself is refused; a normal rename works
    let dest = |p: &str| format!("http://127.0.0.1:{port}{p}");
    assert_eq!(req(port, "MOVE", "/Docs", &[auth[0], ("Destination", &dest("/Docs/inside"))], "").await.0, 400);
    assert_eq!(req(port, "COPY", "/Docs", &[auth[0], ("Destination", &dest("/Copia"))], "").await.0, 201);
    assert_eq!(req(port, "MOVE", "/Copia", &[auth[0], ("Destination", &dest("/Docs")), ("Overwrite", "F")], "").await.0, 412);
    assert_eq!(req(port, "MOVE", "/Copia", &[auth[0], ("Destination", &dest("/Renamed"))], "").await.0, 201);
    assert!(index.lock().unwrap().get("/Renamed/novo.txt").is_some());

    let (code, body) = req(port, "PROPPATCH", "/Renamed/novo.txt", &auth, r#"<?xml version="1.0"?><D:propertyupdate xmlns:D="DAV:" xmlns:Z="urn:schemas-microsoft-com:"><D:set><D:prop><Z:Win32LastModifiedTime>x</Z:Win32LastModifiedTime></D:prop></D:set></D:propertyupdate>"#).await;
    assert_eq!(code, 207);
    assert!(body.contains("Win32LastModifiedTime"), "{body}");

    // range on an empty file / GET of a folder / missing
    assert_eq!(req(port, "GET", "/Renamed/novo.txt", &auth, "").await.0, 200);
    assert_eq!(req(port, "GET", "/missing", &auth, "").await.0, 404);
    assert_eq!(req(port, "DELETE", "/Renamed", &auth, "").await.0, 204);
    assert!(index.lock().unwrap().get("/Renamed").is_none());
    assert_eq!(req(port, "DELETE", "/", &auth, "").await.0, 403);
    assert!(*g.0.lock().unwrap() >= 6, "index changes were reported");
}
