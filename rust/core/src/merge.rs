//! 3-way merge of indexes between computers (port of `mesclarIndices` in src/sync.js).

use crate::index::{key_of, IndexJson, Node};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

fn assinatura(n: Option<&Node>) -> Option<Value> {
    n.map(|n| if n.is_dir() { Value::from("d") } else { json!([n.size, n.parts, n.mtime]) })
}

fn mapa(j: Option<&IndexJson>) -> HashMap<String, &Node> {
    j.map(|j| j.nodes.iter().filter(|n| n.path != "/").map(|n| (key_of(&n.path), n)).collect()).unwrap_or_default()
}

fn obj<'a>(v: Option<&'a Map<String, Value>>, k: &str) -> Option<&'a Map<String, Value>> {
    v.and_then(|m| m.get(k)).and_then(|x| x.as_object())
}
fn num(v: Option<&Value>, k: &str) -> i64 {
    v.and_then(|x| x.get(k)).and_then(|x| x.as_i64().or_else(|| x.as_f64().map(|f| f as i64))).unwrap_or(0)
}

fn mesclar_meta(base: Option<&Map<String, Value>>, local: Option<&Map<String, Value>>, remoto: Option<&Map<String, Value>>) -> Map<String, Value> {
    let mut out = remoto.cloned().unwrap_or_default();
    for (k, v) in local.cloned().unwrap_or_default() {
        out.insert(k, v);
    }
    // chats being synced: the most recently edited wins, lastId = the largest
    let sync = |m: Option<&Map<String, Value>>| obj(m, "sync").cloned();
    let chats_of = |m: Option<&Map<String, Value>>| sync(m).and_then(|s| s.get("chats").and_then(|c| c.as_object()).cloned()).unwrap_or_default();
    let (cb, cl, cr) = (chats_of(base), chats_of(local), chats_of(remoto));
    let mut chats = Map::new();
    let mut keys: Vec<&String> = cl.keys().collect();
    keys.extend(cr.keys().filter(|k| !cl.contains_key(*k)));
    for k in keys {
        let (l, r) = (cl.get(k), cr.get(k));
        let esc = match (l, r) {
            (Some(l), Some(r)) => if num(Some(l), "at") >= num(Some(r), "at") { l } else { r },
            (Some(l), None) => l,
            (None, Some(r)) => r,
            _ => continue,
        };
        let mut esc = esc.clone();
        let last = num(l, "lastId").max(num(r, "lastId")).max(num(cb.get(k), "lastId"));
        if let Some(o) = esc.as_object_mut() {
            o.insert("lastId".into(), Value::from(last));
        }
        chats.insert(k.clone(), esc);
    }
    let mut s = sync(remoto).unwrap_or_default();
    for (k, v) in sync(local).unwrap_or_default() {
        s.insert(k, v);
    }
    s.insert("chats".into(), Value::Object(chats));
    out.insert("sync".into(), Value::Object(s));
    // encryption key: the newest one wins (password changed on another PC)
    let (lc, rc) = (local.and_then(|m| m.get("cifra")), remoto.and_then(|m| m.get("cifra")));
    if lc.is_some() || rc.is_some() {
        let c = match (lc, rc) {
            (Some(l), Some(r)) => if num(Some(l), "at") >= num(Some(r), "at") { l } else { r },
            (Some(l), None) => l,
            (None, Some(r)) => r,
            _ => unreachable!(),
        };
        out.insert("cifra".into(), c.clone());
    }
    // folders = channels: merged per channel (the most recent wins; lastId = the largest)
    let mut por_canal: HashMap<String, Value> = HashMap::new();
    for lado in [base, remoto, local] {
        for e in obj(lado, "pastas").map(|m| m.values().cloned().collect::<Vec<_>>()).unwrap_or_default() {
            let Some(id) = e.get("ref").and_then(|r| r.get("id")).map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string())) else { continue };
            let atual = por_canal.get(&id);
            let last = num(atual, "lastId").max(num(Some(&e), "lastId"));
            let mut esc = match atual {
                Some(a) if num(Some(&e), "at") < num(Some(a), "at") => a.clone(),
                _ => e.clone(),
            };
            if let Some(o) = esc.as_object_mut() {
                o.insert("lastId".into(), Value::from(last));
            }
            por_canal.insert(id, esc);
        }
    }
    let mut ids: Vec<String> = Vec::new();
    for lado in [local, remoto] {
        for e in obj(lado, "pastas").map(|m| m.values().cloned().collect::<Vec<_>>()).unwrap_or_default() {
            if let Some(id) = e.get("ref").and_then(|r| r.get("id")).map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string())) {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
    }
    let mut pastas = Map::new();
    for id in ids {
        if let Some(e) = por_canal.get(&id) {
            let p = e.get("path").and_then(|p| p.as_str()).unwrap_or("/");
            pastas.insert(key_of(p), e.clone());
        }
    }
    out.insert("pastas".into(), Value::Object(pastas));
    out
}

/// 3-way merge: returns the merged index and whether it equals the remote one.
pub fn mesclar(base: Option<&IndexJson>, local: &IndexJson, remoto: &IndexJson) -> (IndexJson, bool) {
    let (b, l, r) = (mapa(base), mapa(Some(local)), mapa(Some(remoto)));
    let mut keys: Vec<&String> = l.keys().collect();
    keys.extend(r.keys().filter(|k| !l.contains_key(*k)));
    let mut nodes: Vec<Node> = Vec::new();
    for k in keys {
        let (nb, nl, nr) = (b.get(k).copied(), l.get(k).copied(), r.get(k).copied());
        let (sb, sl, sr) = (assinatura(nb), assinatura(nl), assinatura(nr));
        let pega = match (nl, nr) {
            (Some(lv), Some(rv)) => {
                if sl == sr { Some(lv) } else if sl == sb { Some(rv) } else if sr == sb { Some(lv) } else if rv.mtime > lv.mtime { Some(rv) } else { Some(lv) }
            }
            (Some(lv), None) => if nb.is_some() && sl == sb { None } else { Some(lv) }, // deleted on the other computer
            (None, Some(rv)) => if nb.is_some() && sr == sb { None } else { Some(rv) }, // deleted on this computer
            _ => None,
        };
        if let Some(n) = pega {
            nodes.push(n.clone());
        }
    }
    let meta = mesclar_meta(base.map(|b| &b.meta), Some(&local.meta), Some(&remoto.meta));
    let mut igual = nodes.len() == r.len() && nodes.iter().all(|n| assinatura(r.get(&key_of(&n.path)).copied()) == assinatura(Some(n)));
    if igual {
        let pick = |m: &Map<String, Value>, a: &str, b: Option<&str>| -> Value {
            let v = m.get(a);
            match b {
                Some(b) => v.and_then(|x| x.get(b)).cloned().unwrap_or(json!({})),
                None => v.cloned().unwrap_or(Value::Null),
            }
        };
        igual = pick(&meta, "sync", Some("chats")) == pick(&remoto.meta, "sync", Some("chats"))
            && meta.get("pastas").cloned().unwrap_or(json!({})) == remoto.meta.get("pastas").cloned().unwrap_or(json!({}))
            && pick(&meta, "cifra", None) == pick(&remoto.meta, "cifra", None);
    }
    let rev = local.rev.max(remoto.rev) + if igual { 0 } else { 1 };
    (IndexJson { app: Some("teledisk".into()), version: Some(1), rev, saved_at: None, nodes, meta }, igual)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ix(nodes: Value) -> IndexJson {
        serde_json::from_value(json!({"rev": 1, "nodes": nodes, "meta": {}})).unwrap()
    }

    #[test]
    fn three_way() {
        let f = |p: &str, id: i64, t: i64| json!({"path": p, "type": "file", "size": 1, "parts": [{"msgId": id, "size": 1}], "mtime": t});
        let base = ix(json!([f("/a", 1, 1), f("/b", 2, 1), f("/c", 3, 1)]));
        // local: edited /a, deleted /b. remote: deleted /c, added /d
        let local = ix(json!([f("/a", 9, 5), f("/c", 3, 1)]));
        let remoto = ix(json!([f("/a", 1, 1), f("/b", 2, 1), f("/d", 4, 2)]));
        let (m, igual) = mesclar(Some(&base), &local, &remoto);
        let mut paths: Vec<_> = m.nodes.iter().map(|n| n.path.clone()).collect();
        paths.sort();
        assert_eq!(paths, vec!["/a", "/d"]);
        assert_eq!(m.nodes.iter().find(|n| n.path == "/a").unwrap().parts()[0].msg_id, 9);
        assert!(!igual);
    }
}
