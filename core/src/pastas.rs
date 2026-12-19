//! Folders = private channels (port of the JS edition's `src/pastas.js`; same `meta.pastas` format).
//!
//! - Every folder in the drive root (except \Telegram) gets a private channel with the same name, and
//!   the files of that folder (and its subfolders) are kept in that channel.
//! - Each of your private channels (including ones made on the phone) becomes a folder in the drive;
//!   what is posted in the channel shows up in the folder, and what is deleted there leaves it.
//! - Renaming the folder renames the channel (and the other way round).
//! - Moving or copying a file into another folder **forwards** its messages to that folder's channel:
//!   nothing is downloaded or uploaded again, so it takes a moment even for big files.
//! - Deleting a whole folder only takes it out of the drive: the channel and its files stay on Telegram.

use crate::index::{base_of, dentro_de, key_of, norm, now_ms, parent_of, ChatRef, IndexStore, Part};
use crate::sync::{caminho_livre, nome_seguro, topo};
use crate::tg::Tg;
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// Files uploaded by the drive on another computer: wait this long for that computer's index first.
const ESPERA_LEGENDA_S: i64 = 10 * 60;

/// What the folder code needs from the engine.
pub struct Ctx<'a> {
    pub tg: &'a Arc<Tg>,
    pub index: &'a Arc<Mutex<IndexStore>>,
    pub log: &'a (dyn Fn(String) + Sync),
    /// Messages no file uses anymore (deleted only if they are TeleDisk's own and unused).
    pub orfas: &'a (dyn Fn(Vec<Part>) + Sync),
}

pub fn mapa(ix: &IndexStore) -> Map<String, Value> {
    ix.meta.get("pastas").and_then(|v| v.as_object()).cloned().unwrap_or_default()
}

fn mapa_mut(ix: &mut IndexStore) -> &mut Map<String, Value> {
    let v = ix.meta.entry("pastas").or_insert_with(|| json!({}));
    if !v.is_object() {
        *v = json!({});
    }
    v.as_object_mut().unwrap()
}

fn off(e: &Value) -> bool {
    e.get("off").and_then(|v| v.as_bool()) == Some(true)
}

fn ref_de(e: &Value) -> Option<ChatRef> {
    serde_json::from_value(e.get("ref")?.clone()).ok()
}

fn id_de(e: &Value) -> String {
    match e.get("ref").and_then(|r| r.get("id")) {
        Some(Value::String(s)) => s.clone(),
        Some(v) => v.to_string(),
        None => String::new(),
    }
}

fn por_canal(ix: &IndexStore, id: &str) -> Option<(String, Value)> {
    mapa(ix).into_iter().find(|(_, e)| id_de(e) == id)
}

/// Is this part already in that channel?
fn no_canal(p: &Part, r: &ChatRef) -> bool {
    p.chat.as_ref().is_some_and(|c| c.kind == "channel" && c.id == r.id)
}

/// A part of a file to forward: (file path, part index, part).
type Item = (String, usize, Part);

#[derive(Default)]
pub struct Pastas {
    /// root folders waiting for their channel / for files to be moved into it
    pub pendentes: Mutex<HashSet<String>>,
    criando: tokio::sync::Mutex<()>,
}

impl Pastas {
    pub fn adicionar(&self, p: &str) -> bool {
        match topo(p) {
            Some(t) => {
                self.pendentes.lock().unwrap().insert(t);
                true
            }
            None => false,
        }
    }

    /// Channel of a root folder, creating it if needed (an old, switched-off one is reused).
    async fn canal_de(&self, c: &Ctx<'_>, top: &str) -> Result<ChatRef> {
        let _g = self.criando.lock().await;
        let k = key_of(top);
        let antiga = mapa(&c.index.lock().unwrap()).get(&k).cloned();
        if let Some(e) = &antiga {
            if let Some(r) = ref_de(e) {
                if !off(e) {
                    return Ok(r);
                }
                if e.get("apagado").and_then(|v| v.as_bool()) != Some(true) {
                    // the folder is back: reuse its old channel
                    let mut e2 = e.clone();
                    e2["off"] = json!(false);
                    e2["at"] = json!(now_ms());
                    e2["lastId"] = json!(0);
                    let titulo = e2["title"].as_str().unwrap_or_default().to_string();
                    let mut ix = c.index.lock().unwrap();
                    mapa_mut(&mut ix).insert(k, e2);
                    ix.changed();
                    drop(ix);
                    (c.log)(format!("Folder \"{}\" linked again to channel \"{titulo}\".", base_of(top)));
                    return Ok(r);
                }
            }
        }
        let titulo = base_of(top);
        let r = c.tg.criar_canal(&titulo).await?;
        {
            let mut ix = c.index.lock().unwrap();
            let caminho = ix.get(top).map(|n| n.path.clone()).unwrap_or_else(|| norm(top));
            mapa_mut(&mut ix).insert(k, json!({ "path": caminho, "title": titulo, "ref": r, "lastId": 0, "at": now_ms() }));
            ix.changed();
        }
        (c.log)(format!("Private channel \"{titulo}\" created for folder {top}."));
        Ok(r)
    }

    /// Creates channels for new folders and forwards files that changed folder to the right channel.
    pub async fn processar_pendentes(&self, c: &Ctx<'_>) -> Result<()> {
        let lista: Vec<String> = self.pendentes.lock().unwrap().drain().collect();
        for top in lista {
            let e_dir = c.index.lock().unwrap().get(&top).is_some_and(|n| n.is_dir());
            if !e_dir {
                continue;
            }
            match self.canal_de(c, &top).await {
                Ok(r) => self.realocar(c, &top, &r).await,
                Err(e) => (c.log)(format!("Folders: could not create the channel for {top} ({e})")),
            }
        }
        Ok(())
    }

    /// Files under the folder that live in another chat are forwarded to the folder's channel (no
    /// download, no re-upload). The old messages are deleted only if they were TeleDisk's own.
    async fn realocar(&self, c: &Ctx<'_>, top: &str, r: &ChatRef) {
        // source chat -> [(path, part index, part)]
        let mut grupos: HashMap<String, (Option<ChatRef>, Vec<Item>)> = HashMap::new();
        {
            let ix = c.index.lock().unwrap();
            for n in ix.files().filter(|n| dentro_de(&n.path, top)) {
                for (i, p) in n.parts().iter().enumerate() {
                    if no_canal(p, r) {
                        continue;
                    }
                    let k = p.chat.as_ref().map(|x| serde_json::to_string(x).unwrap_or_default()).unwrap_or_default();
                    grupos.entry(k).or_insert_with(|| (p.chat.clone(), Vec::new())).1.push((n.path.clone(), i, p.clone()));
                }
            }
        }
        let mut movidos = 0;
        for (_, (de, itens)) in grupos {
            for lote in itens.chunks(100) {
                let ids: Vec<i64> = lote.iter().map(|x| x.2.msg_id).collect();
                let novos = match c.tg.encaminhar(de.as_ref(), &ids, r).await {
                    Ok(n) => n,
                    Err(e) => {
                        (c.log)(format!("Could not move files to the folder channel: {e}"));
                        continue;
                    }
                };
                let mut antigas = Vec::new();
                let mut sobras = Vec::new(); // forwarded, but the file changed meanwhile
                {
                    let mut ix = c.index.lock().unwrap();
                    for ((caminho, i, velha), novo) in lote.iter().zip(novos) {
                        let Some(novo) = novo else { continue };
                        let nova = Part { msg_id: novo, chat: Some(r.clone()), dono: Some(true), ..velha.clone() };
                        let igual = ix.get(caminho).and_then(|n| n.parts().get(*i)).is_some_and(|p| p.tag() == velha.tag());
                        if igual && ix.trocar_parte(caminho, *i, nova.clone()).is_some() {
                            antigas.push(velha.clone());
                            movidos += 1;
                        } else {
                            sobras.push(nova);
                        }
                    }
                }
                antigas.extend(sobras);
                (c.orfas)(antigas);
            }
        }
        if movidos > 0 {
            (c.log)(format!("{movidos} file(s) forwarded to the channel of folder {top}."));
        }
    }

    /// Your private channels: new ones become folders, renamed ones rename the folder, deleted ones leave.
    pub async fn detectar(&self, c: &Ctx<'_>) -> Result<()> {
        let canais = c.tg.meus_canais().await?;
        let mut vistos = HashSet::new();
        for (r, titulo) in canais {
            let id = r.id.clone().unwrap_or_default();
            vistos.insert(id.clone());
            let mut ix = c.index.lock().unwrap();
            if let Some((k, mut e)) = por_canal(&ix, &id) {
                if off(&e) || e["title"].as_str() == Some(titulo.as_str()) {
                    continue;
                }
                // renamed on Telegram
                let velho = e["path"].as_str().unwrap_or_default().to_string();
                let novo = format!("/{}", nome_seguro(&titulo, "Channel"));
                let mut caminho = velho.clone();
                if key_of(&novo) != key_of(&velho) && ix.get(&novo).is_none() && ix.get(&velho).is_some() && ix.move_(&velho, &novo, false).is_ok() {
                    caminho = novo.clone();
                    drop(ix);
                    (c.log)(format!("Channel renamed on Telegram: folder {velho} is now {novo}."));
                    ix = c.index.lock().unwrap();
                }
                e["path"] = json!(caminho);
                e["title"] = json!(titulo);
                e["at"] = json!(now_ms());
                let m = mapa_mut(&mut ix);
                m.remove(&k);
                m.insert(key_of(&caminho), e);
                ix.changed();
                continue;
            }
            // already comes in through Sync (\Telegram)
            let sync = crate::sync::chats(&ix);
            if sync.get(&format!("c{id}")).is_some_and(|x| x["on"].as_bool() == Some(true)) {
                continue;
            }
            let mut p = format!("/{}", nome_seguro(&titulo, "Channel"));
            if ix.get(&p).is_some_and(|n| !n.is_dir()) {
                continue;
            }
            if mapa(&ix).get(&key_of(&p)).is_some_and(|e| !off(e)) {
                p = format!("{p} (channel)");
                if ix.get(&p).is_some() || mapa(&ix).contains_key(&key_of(&p)) {
                    continue;
                }
            }
            if ix.mkdirp(&p).is_err() {
                continue;
            }
            let caminho = ix.get(&p).map(|n| n.path.clone()).unwrap_or(p.clone());
            mapa_mut(&mut ix).insert(key_of(&p), json!({ "path": caminho, "title": titulo, "ref": r, "lastId": 0, "at": now_ms() }));
            ix.changed();
            drop(ix);
            (c.log)(format!("Private channel \"{titulo}\" found: it became folder {p} in the drive."));
        }
        // channels deleted on Telegram
        let lista = mapa(&c.index.lock().unwrap());
        for (k, e) in lista {
            if off(&e) || vistos.contains(&id_de(&e)) {
                continue;
            }
            let Some(r) = ref_de(&e) else { continue };
            if c.tg.canal_existe(&r).await {
                continue;
            }
            let caminho = e["path"].as_str().unwrap_or_default().to_string();
            let mut ix = c.index.lock().unwrap();
            let mut e2 = e.clone();
            e2["off"] = json!(true);
            e2["apagado"] = json!(true);
            e2["at"] = json!(now_ms());
            mapa_mut(&mut ix).insert(k, e2);
            if ix.get(&caminho).is_some() {
                let _ = ix.remove(&caminho);
            }
            ix.changed();
            drop(ix);
            (c.log)(format!("The channel \"{}\" was deleted on Telegram: folder {caminho} left the drive.", e["title"].as_str().unwrap_or("")));
        }
        Ok(())
    }

    /// Brings into the folders what was posted directly in the channels (from the phone, for example).
    pub async fn importar(&self, c: &Ctx<'_>) -> Result<u64> {
        let mut total = 0;
        let lista = mapa(&c.index.lock().unwrap());
        for (k, e) in lista {
            if off(&e) {
                continue;
            }
            let Some(r) = ref_de(&e) else { continue };
            let pasta = e["path"].as_str().unwrap_or_default().to_string();
            let titulo = e["title"].as_str().unwrap_or_default().to_string();
            let last = e["lastId"].as_i64().unwrap_or(0);
            let msgs = match c.tg.varrer_canal(&r, last).await {
                Ok(m) => m,
                Err(x) => {
                    (c.log)(format!("Folders: channel \"{titulo}\" could not be read ({x})"));
                    continue;
                }
            };
            let agora = now_ms() / 1000;
            let mut maior = last;
            let mut adiado = i64::MAX;
            let mut novos = 0;
            let mut ix = c.index.lock().unwrap();
            if ix.get(&pasta).is_none() {
                let _ = ix.mkdirp(&pasta);
            }
            let ja = crate::sync::conhecidas(&ix);
            let ck = format!("c{}", r.id.as_deref().unwrap_or(""));
            let mut msgs = msgs;
            msgs.sort_by_key(|m| m.id);
            for m in &msgs {
                maior = maior.max(m.id);
                let Some(info) = &m.info else { continue };
                if ja.contains(&format!("{ck}:{}", m.id)) {
                    continue;
                }
                let legenda = m.caption.as_str();
                if legenda.starts_with("🔒 ") {
                    continue; // encrypted file uploaded by the drive: only the index knows its name
                }
                let mut destino = format!("{pasta}/{}", nome_seguro(&info.name, &format!("file_{}", m.id)));
                if let Some(orig) = legenda.strip_prefix("📁 ") {
                    // uploaded by the drive (maybe on another computer): wait for that computer's index,
                    // then put it back at its original path
                    if parte_de_varias(orig) {
                        continue;
                    }
                    if agora - m.date < ESPERA_LEGENDA_S {
                        adiado = adiado.min(m.id);
                        continue;
                    }
                    let orig = norm(orig.trim());
                    let rel: Vec<&str> = orig.split('/').skip(2).filter(|s| !s.is_empty()).collect();
                    if !rel.is_empty() {
                        destino = format!("{pasta}/{}", rel.iter().map(|s| nome_seguro(s, "_")).collect::<Vec<_>>().join("/"));
                    }
                }
                let dir = parent_of(&destino);
                if ix.get(&dir).is_some_and(|n| !n.is_dir()) || ix.mkdirp(&dir).is_err() {
                    continue;
                }
                let p = caminho_livre(&ix, &destino);
                let parte = Part { msg_id: m.id, size: info.size, chat: Some(r.clone()), dono: Some(true), thumb: info.thumb.clone(), cx: None, extra: Default::default() };
                if ix.put_file(&p, info.size.max(0) as u64, vec![parte], Some(m.date * 1000)).is_ok() {
                    novos += 1;
                }
            }
            if adiado != i64::MAX {
                maior = last.max(maior.min(adiado - 1));
            }
            if maior != last {
                if let Some(x) = mapa_mut(&mut ix).get_mut(&k) {
                    x["lastId"] = json!(maior);
                }
                ix.changed();
            }
            drop(ix);
            if novos > 0 {
                (c.log)(format!("Channel \"{titulo}\": {novos} new file(s) in folder {pasta}."));
            }
            total += novos;
        }
        Ok(total)
    }

    /// Files deleted directly in a folder's channel (from the phone) leave the folder.
    pub async fn verificar_apagados(&self, c: &Ctx<'_>) -> Result<()> {
        let lista = mapa(&c.index.lock().unwrap());
        for (_, e) in lista {
            if off(&e) {
                continue;
            }
            let Some(r) = ref_de(&e) else { continue };
            let pasta = e["path"].as_str().unwrap_or_default().to_string();
            let itens: Vec<(String, i64)> = {
                let ix = c.index.lock().unwrap();
                ix.files().filter(|n| dentro_de(&n.path, &pasta)).flat_map(|n| n.parts().iter().filter(|p| no_canal(p, &r)).map(|p| (n.path.clone(), p.msg_id)).collect::<Vec<_>>()).collect()
            };
            let mut sumiram = HashSet::new();
            for lote in itens.chunks(100) {
                let ids: Vec<i64> = lote.iter().map(|x| x.1).collect();
                let existe = c.tg.mensagens_existem(&r, &ids).await?;
                for (x, ok) in lote.iter().zip(existe) {
                    if !ok {
                        sumiram.insert(x.0.clone());
                    }
                }
            }
            let mut restos = Vec::new();
            {
                let mut ix = c.index.lock().unwrap();
                for p in &sumiram {
                    if let Ok(partes) = ix.remove(p) {
                        restos.extend(partes.into_iter().filter(|x| !no_canal(x, &r)));
                    }
                }
            }
            (c.orfas)(restos);
            if !sumiram.is_empty() {
                (c.log)(format!("Channel \"{}\": {} file(s) deleted on Telegram left the folder.", e["title"].as_str().unwrap_or(""), sumiram.len()));
            }
        }
        Ok(())
    }
}

/// "📁 /a/b.bin (part 2/3)": one piece of a big file (the index knows how to join them).
fn parte_de_varias(legenda: &str) -> bool {
    let t = legenda.trim_end();
    let Some(i) = t.rfind("(part ") else { return false };
    t.ends_with(')') && t[i + 6..t.len() - 1].split('/').all(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

/// Brings back a folder that was taken out of the drive.
pub fn reativar(ix: &mut IndexStore, chave: &str) -> Result<Value> {
    let mut e = mapa(ix).get(chave).cloned().ok_or_else(|| anyhow!("Folder not found."))?;
    if e.get("apagado").and_then(|v| v.as_bool()) == Some(true) {
        bail!("That channel was deleted on Telegram.");
    }
    let p = e["path"].as_str().unwrap_or_default().to_string();
    if ix.get(&p).is_some() && key_of(&p) != chave {
        bail!("Another folder {p} already exists. Rename it first.");
    }
    e["off"] = json!(false);
    e["lastId"] = json!(0);
    e["at"] = json!(now_ms());
    ix.mkdirp(&p).map_err(|x| anyhow!(x.msg))?;
    mapa_mut(ix).insert(chave.to_string(), e.clone());
    ix.changed();
    Ok(e)
}

/// The folders for the Sync tab: [{chave, path, title, off, apagado, arquivos}].
pub fn lista(ix: &IndexStore) -> Vec<Value> {
    let mut cont: HashMap<String, u64> = HashMap::new();
    for n in ix.files() {
        let k = key_of(&n.path);
        if let Some(i) = k[1..].find('/') {
            *cont.entry(k[..i + 1].to_string()).or_default() += 1;
        }
    }
    let mut v: Vec<Value> = mapa(ix)
        .into_iter()
        .map(|(k, e)| {
            let o = off(&e);
            json!({ "chave": k, "path": e["path"], "title": e["title"], "off": o, "apagado": e.get("apagado").and_then(|v| v.as_bool()).unwrap_or(false),
                    "arquivos": if o { 0 } else { cont.get(&k).copied().unwrap_or(0) } })
        })
        .collect();
    v.sort_by(|a, b| a["path"].as_str().unwrap_or("").to_lowercase().cmp(&b["path"].as_str().unwrap_or("").to_lowercase()));
    v
}

#[cfg(test)]
mod tests {
    use super::parte_de_varias;
    #[test]
    fn legenda_partes() {
        assert!(parte_de_varias("/a/b.bin (part 2/3)"));
        assert!(parte_de_varias("/a/b.bin (part 4)"));
        assert!(!parte_de_varias("/a/b (part one).bin"));
        assert!(!parte_de_varias("/a/b.bin"));
    }
}
