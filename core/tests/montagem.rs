//! A real mount on this computer: rclone mounts the WebDAV server, then the OS itself creates,
//! lists, renames and deletes folders on the drive (no Telegram needed for folders).
//! Run with: TELEDISK_RCLONE=/path/to/rclone cargo test --test montagem -- --ignored
use std::sync::{Arc, Mutex};
use teledisk_core::index::IndexStore;
use teledisk_core::mount::{self, Mounter, Opcoes};
use teledisk_core::sessao::Sessao;
use teledisk_core::tg::Tg;
use teledisk_core::webdav::{DriveServer, Ganchos};

struct G;
impl Ganchos for G {
    fn mudou(&self) {}
    fn log(&self, l: String) {
        println!("{l}");
    }
    fn atividade(&self) {}
    fn chave_cifra(&self) -> Option<teledisk_core::cifra::Key> {
        None
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs rclone + WinFsp/FUSE"]
async fn mount_and_use_folders() {
    let rclone = std::env::var("TELEDISK_RCLONE").expect("set TELEDISK_RCLONE");
    let dir = tempfile::tempdir().unwrap();
    let index = Arc::new(Mutex::new(IndexStore::new(dir.path().join("index.json"))));
    let tg = Tg::conectar(1, "00000000000000000000000000000000", Arc::new(Sessao::memoria()));
    let srv = DriveServer::new(Arc::clone(&index), tg, "tok123".into(), Arc::new(G));
    let port = srv.listen().await.unwrap();
    let m = Mounter::new(rclone.into(), dir.path().join("cache"), Arc::new(|l| println!("{l}")));
    let alvo = if cfg!(windows) { mount::letras_livres(None).await.pop().expect("a free letter") } else { dir.path().join("mnt").to_string_lossy().into_owned() };
    m.montar(Opcoes { alvo, port, token: "tok123".into(), cache_gb: 1, com_cache: false, volume: "TeleDisk".into() }).await.expect("mounted");
    let raiz = std::path::PathBuf::from(m.caminho().unwrap());
    println!("mounted at {}", raiz.display());
    // file system calls on the drive run on blocking threads (the server answers on the runtime)
    let r = raiz.clone();
    let lista = tokio::task::spawn_blocking(move || {
        std::fs::create_dir(r.join("Pasta A")).unwrap();
        std::fs::create_dir_all(r.join("Pasta A").join("Sub ç")).unwrap();
        std::fs::rename(r.join("Pasta A"), r.join("Pasta B")).unwrap();
        let mut v: Vec<String> = std::fs::read_dir(r.join("Pasta B")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        std::fs::remove_dir(r.join("Pasta B").join("Sub ç")).unwrap();
        v
    })
    .await
    .unwrap();
    assert_eq!(lista, vec!["Sub ç"]);
    {
        let ix = index.lock().unwrap();
        assert!(ix.get("/Pasta B").is_some() && ix.get("/Pasta A").is_none());
        assert!(ix.get("/Pasta B/Sub ç").is_none());
    }
    m.desmontar().await;
    assert!(!mount::existe(&raiz.to_string_lossy()).await || !cfg!(windows), "drive gone after unmount");
}
