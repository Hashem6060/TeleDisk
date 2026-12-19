//! Sync: brings files that are already on Telegram (Saved Messages, groups, channels) into the drive,
//! organized as \Telegram\<chat>\<Photos|Videos|...>. Nothing is re-uploaded: the drive points to the
//! original message, and deleting in the drive never deletes the original. Port of the JS edition's
//! `src/sync.js`; the index format (`meta.sync.chats`) is the same.

use crate::index::{key_of, now_ms, IndexStore, Part};
use crate::tg::Tg;
use anyhow::Result;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};

pub const PASTA_RAIZ: &str = "/Telegram";

const CATEGORIAS: [(&str, &[&str]); 6] = [
    ("Photos", &["jpg", "jpeg", "png", "gif", "webp", "bmp", "heic", "heif", "tif", "tiff", "svg", "ico", "raw", "cr2", "nef", "dng", "psd"]),
    ("Videos", &["mp4", "mkv", "avi", "mov", "wmv", "flv", "webm", "m4v", "3gp", "ts", "mts", "m2ts", "mpg", "mpeg", "vob"]),
    ("Music", &["mp3", "wav", "flac", "aac", "ogg", "oga", "opus", "m4a", "wma", "aif", "aiff", "mid", "midi"]),
    ("Documents", &["pdf", "doc", "docx", "xls", "xlsx", "xlsm", "ppt", "pptx", "txt", "rtf", "odt", "ods", "odp", "csv", "epub", "mobi", "azw", "azw3", "md", "json", "xml", "htm", "html", "srt", "ass"]),
    ("Programs", &["exe", "msi", "msix", "appx", "apk", "apks", "xapk", "apkm", "aab", "dmg", "pkg", "deb", "rpm", "appimage", "bat", "cmd", "ps1", "jar", "sh", "reg"]),
    ("Archives", &["zip", "rar", "7z", "tar", "gz", "tgz", "bz2", "xz", "zst", "iso", "img", "cab"]),
];

pub fn categoria(nome: &str, mime: &str) -> &'static str {
    let ext = nome.rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default();
    for (cat, exts) in CATEGORIAS {
        if exts.contains(&ext.as_str()) {
            return cat;
        }
    }
    let m = mime;
    if m.starts_with("image/") {
        "Photos"
    } else if m.starts_with("video/") {
        "Videos"
    } else if m.starts_with("audio/") {
        "Music"
    } else if ["pdf", "msword", "officedocument", "text/"].iter().any(|x| m.contains(x)) {
        "Documents"
    } else if ["android.package", "msdownload", "x-msi"].iter().any(|x| m.contains(x)) {
        "Programs"
    } else if ["zip", "rar", "7z", "compressed", "tar"].iter().any(|x| m.contains(x)) {
        "Archives"
    } else {
        "Other"
    }
}

/// A file name that is valid on Windows (and so everywhere).
pub fn nome_seguro(s: &str, padrao: &str) -> String {
    let mut n: String = s.chars().map(|c| if "<>:\"/\\|?*".contains(c) || (c as u32) < 0x20 { '_' } else { c }).collect();
    n = n.split_whitespace().collect::<Vec<_>>().join(" ");
    let n2 = n.trim_end_matches(['.', ' ']).to_string();
    n = n2;
    let base = n.split('.').next().unwrap_or("").to_lowercase();
    let reservado = ["con", "prn", "aux", "nul"].contains(&base.as_str()) || ((base.starts_with("com") || base.starts_with("lpt")) && base.len() == 4 && base.as_bytes()[3].is_ascii_digit());
    if reservado {
        n = format!("_{n}");
    }
    if n.is_empty() {
        n = if padrao.is_empty() { "untitled".into() } else { padrao.into() };
    }
    if n.chars().count() > 150 {
        let ext: String = n.rsplit_once('.').map(|(_, e)| format!(".{e}")).filter(|e| e.chars().count() <= 12).unwrap_or_default();
        let corpo: String = n.chars().take(150 - ext.chars().count()).collect();
        n = corpo + &ext;
    }
    n
}

/// A free path: "photo.jpg", "photo (2).jpg", ...
pub fn caminho_livre(ix: &IndexStore, p: &str) -> String {
    if ix.get(p).is_none() {
        return p.to_string();
    }
    let nome = crate::index::base_of(p);
    let (corpo, ext) = match nome.rfind('.') {
        Some(i) if i > 0 => (&p[..p.len() - (nome.len() - i)], &nome[i..]),
        _ => (p, ""),
    };
    (2..).map(|i| format!("{corpo} ({i}){ext}")).find(|c| ix.get(c).is_none()).unwrap()
}

/// "c123:45"-style keys of every message the drive already points to.
pub fn conhecidas(ix: &IndexStore) -> HashSet<String> {
    ix.files().flat_map(|n| n.parts().iter().filter(|p| p.chat.is_some()).map(|p| p.tag())).collect()
}

/// Chats saved for Sync (`meta.sync.chats`).
pub fn chats(ix: &IndexStore) -> Map<String, Value> {
    ix.meta.get("sync").and_then(|s| s.get("chats")).and_then(|c| c.as_object()).cloned().unwrap_or_default()
}

pub fn gravar_chat(ix: &mut IndexStore, key: &str, v: Value) {
    let s = ix.meta.entry("sync").or_insert_with(|| json!({}));
    if !s.is_object() {
        *s = json!({});
    }
    let c = s.as_object_mut().unwrap().entry("chats").or_insert_with(|| json!({}));
    if !c.is_object() {
        *c = json!({});
    }
    c.as_object_mut().unwrap().insert(key.into(), v);
}

pub struct Progresso {
    pub conversa: String,
    pub novos: u64,
    pub vistos: u64,
}

/// Imports the new files of the selected chats. Returns how many files came in.
pub async fn importar_conversas(
    tg: &Arc<Tg>,
    index: &Arc<Mutex<IndexStore>>,
    conversas: Vec<Value>,
    log: &(dyn Fn(String) + Sync),
    progresso: &(dyn Fn(Option<Progresso>) + Sync),
    cancelado: &(dyn Fn() -> bool + Sync),
) -> Result<u64> {
    let mut total = 0;
    for c in conversas {
        if cancelado() {
            break;
        }
        let key = c["key"].as_str().unwrap_or_default().to_string();
        let titulo = c["title"].as_str().unwrap_or("Chat").to_string();
        let Ok(r) = serde_json::from_value::<crate::index::ChatRef>(c["ref"].clone()) else { continue };
        let last = c["lastId"].as_i64().unwrap_or(0);
        progresso(Some(Progresso { conversa: titulo.clone(), novos: 0, vistos: 0 }));
        let msgs = match tg.varrer_midia(&r, last, cancelado).await {
            Ok(m) => m,
            Err(e) => {
                log(format!("Sync: {titulo} could not be read ({e})"));
                continue;
            }
        };
        let vistos = msgs.len() as u64;
        let pasta = format!("{PASTA_RAIZ}/{}", nome_seguro(&titulo, "Chat"));
        let mut maior = last;
        let mut novos = 0u64;
        {
            let mut ix = index.lock().unwrap();
            let mut ja = conhecidas(&ix);
            let ck = Part { msg_id: 0, size: 0, chat: Some(r.clone()), dono: None, thumb: None, cx: None, extra: Default::default() }.tag();
            let ck = ck.trim_end_matches(":0").to_string();
            // oldest first, so "name (2)" goes to the newer copy
            let mut msgs = msgs;
            msgs.sort_by_key(|m| m.id);
            for m in &msgs {
                maior = maior.max(m.id);
                let Some(info) = &m.info else { continue };
                let tag = format!("{ck}:{}", m.id);
                if ja.contains(&tag) {
                    continue;
                }
                let dir = format!("{pasta}/{}", categoria(&info.name, &info.mime));
                if ix.mkdirp(&dir).is_err() {
                    continue;
                }
                let p = caminho_livre(&ix, &format!("{dir}/{}", nome_seguro(&info.name, &format!("file_{}", m.id))));
                let parte = Part { msg_id: m.id, size: info.size, chat: Some(r.clone()), dono: None, thumb: info.thumb.clone(), cx: None, extra: Default::default() };
                if ix.put_file(&p, info.size.max(0) as u64, vec![parte], Some(m.date * 1000)).is_ok() {
                    ja.insert(tag);
                    novos += 1;
                }
            }
            let mut c2 = c.clone();
            c2["lastId"] = json!(maior);
            c2["sinc"] = json!(now_ms());
            gravar_chat(&mut ix, &key, c2);
            ix.changed();
        }
        progresso(Some(Progresso { conversa: titulo.clone(), novos, vistos }));
        total += novos;
        log(format!("Sync: {titulo} -> {novos} new file(s)."));
    }
    progresso(None);
    Ok(total)
}

/// Root folder of a path ("/Photos/2024/a.jpg" -> "/Photos"); None for the root and for \Telegram.
pub fn topo(p: &str) -> Option<String> {
    let n = crate::index::norm(p);
    let seg = n.split('/').nth(1).filter(|s| !s.is_empty())?;
    let t = format!("/{seg}");
    if key_of(&t) == key_of(PASTA_RAIZ) {
        return None;
    }
    Some(t)
}
