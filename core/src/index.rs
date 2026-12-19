//! Drive index: tree of folders/files -> Telegram messages. Same JSON format as the JS version
//! (src/index-store.js), so both versions can share one channel.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};

/// Error kinds of tree operations (mapped to WebDAV status codes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    NotFound,
    Exists,
    IsDir,
    NotDir,
    Perm,
    Inval,
}

#[derive(Debug, Clone)]
pub struct FsError {
    pub kind: Kind,
    pub msg: String,
}

impl fmt::Display for FsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.msg)
    }
}
impl std::error::Error for FsError {}

fn err<T>(kind: Kind, msg: &str) -> Result<T, FsError> {
    Err(FsError { kind, msg: msg.to_string() })
}

/// Accepts any JSON number (or null) as an integer: the JS version writes milliseconds as numbers.
fn num_i64<'de, D: Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    let v = Value::deserialize(d)?;
    Ok(v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)).unwrap_or(0))
}
fn num_opt<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    let v = Value::deserialize(d)?;
    Ok(v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
}
fn id_str<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let v = Value::deserialize(d)?;
    Ok(match v {
        Value::String(s) => Some(s),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

/// Where a message lives when it is not in TeleDisk's main channel.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ChatRef {
    #[serde(rename = "type")]
    pub kind: String, // self | channel | chat | user
    #[serde(default, deserialize_with = "id_str", skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, deserialize_with = "id_str", skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// One Telegram message holding (a piece of) a file.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Part {
    #[serde(rename = "msgId", deserialize_with = "num_i64")]
    pub msg_id: i64,
    #[serde(default, deserialize_with = "num_i64")]
    pub size: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<ChatRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dono: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumb: Option<String>,
    /// CTR IV (base64) when the file was uploaded encrypted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cx: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Part {
    /// Identifies the message of a part: "tdc:12" (main channel), "c123:45" (channel), "self:9"...
    pub fn tag(&self) -> String {
        match &self.chat {
            None => format!("tdc:{}", self.msg_id),
            Some(c) => {
                let p = match c.kind.as_str() {
                    "self" => "self".to_string(),
                    "channel" => format!("c{}", c.id.as_deref().unwrap_or("")),
                    "chat" => format!("g{}", c.id.as_deref().unwrap_or("")),
                    _ => format!("u{}", c.id.as_deref().unwrap_or("")),
                };
                format!("{p}:{}", self.msg_id)
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Node {
    pub path: String,
    #[serde(rename = "type")]
    pub kind: String, // "dir" | "file"
    #[serde(default, deserialize_with = "num_opt", skip_serializing_if = "Option::is_none")]
    pub size: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parts: Option<Vec<Part>>,
    #[serde(default, deserialize_with = "num_i64")]
    pub mtime: i64,
    #[serde(default, deserialize_with = "num_opt", skip_serializing_if = "Option::is_none")]
    pub ctime: Option<i64>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Node {
    pub fn is_dir(&self) -> bool {
        self.kind == "dir"
    }
    pub fn dir(path: String, now: i64) -> Node {
        Node { path, kind: "dir".into(), size: None, parts: None, mtime: now, ctime: Some(now), extra: Map::new() }
    }
    pub fn parts(&self) -> &[Part] {
        self.parts.as_deref().unwrap_or(&[])
    }
    pub fn size(&self) -> u64 {
        self.size.unwrap_or(0).max(0) as u64
    }
}

/// The JSON file (index.json and the backups in the channel).
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct IndexJson {
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub version: Option<i64>,
    #[serde(default, deserialize_with = "num_i64")]
    pub rev: i64,
    #[serde(default, rename = "savedAt", skip_serializing_if = "Option::is_none")]
    pub saved_at: Option<i64>,
    #[serde(default)]
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub meta: Map<String, Value>,
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub fn norm(p: &str) -> String {
    let p = p.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    format!("/{}", parts.join("/"))
}
/// Names are case-insensitive (as on Windows), on every platform, so the index means the same everywhere.
pub fn key_of(p: &str) -> String {
    norm(p).to_lowercase()
}
pub fn parent_of(p: &str) -> String {
    let n = norm(p);
    match n.rfind('/') {
        Some(i) if i > 0 => n[..i].to_string(),
        _ => "/".to_string(),
    }
}
pub fn base_of(p: &str) -> String {
    let n = norm(p);
    n[n.rfind('/').map(|i| i + 1).unwrap_or(0)..].to_string()
}
/// True if `a` is the same path as `b` or inside it (case-insensitive).
pub fn dentro_de(a: &str, b: &str) -> bool {
    let (ka, kb) = (key_of(a), key_of(b));
    ka == kb || kb == "/" || ka.starts_with(&(kb + "/"))
}

#[derive(Clone, Copy, Debug, Default, Serialize, PartialEq)]
pub struct Stats {
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
}

pub struct IndexStore {
    pub file: PathBuf,
    nodes: HashMap<String, Node>,
    children: HashMap<String, HashSet<String>>,
    /// Insertion order of keys, so the JSON keeps a stable order (parents before children).
    pub rev: i64,
    /// Bumped on every change to the tree (memo key for stats).
    pub versao: u64,
    pub meta: Map<String, Value>,
    stats: Option<Stats>,
    usados: Option<HashSet<String>>,
}

impl IndexStore {
    pub fn new(file: impl Into<PathBuf>) -> Self {
        let mut s = IndexStore {
            file: file.into(),
            nodes: HashMap::new(),
            children: HashMap::new(),
            rev: 0,
            versao: 0,
            meta: Map::new(),
            stats: None,
            usados: None,
        };
        s.reset();
        s
    }

    pub fn reset(&mut self) {
        self.mudou();
        self.nodes.clear();
        self.children.clear();
        self.meta = Map::new();
        self.rev = 0;
        let now = now_ms();
        self.nodes.insert("/".into(), Node::dir("/".into(), now));
        self.children.insert("/".into(), HashSet::new());
    }

    fn mudou(&mut self) {
        self.versao += 1;
        self.stats = None;
        self.usados = None;
    }

    /// Call after editing the tree (bumps the revision). Saving is the caller's job (debounced).
    pub fn changed(&mut self) {
        self.mudou();
        self.rev += 1;
    }

    pub fn load(&mut self) -> bool {
        match std::fs::read(&self.file).ok().and_then(|b| serde_json::from_slice::<IndexJson>(&b).ok()) {
            Some(j) => {
                self.from_json(j);
                true
            }
            None => false,
        }
    }

    pub fn from_json(&mut self, data: IndexJson) {
        self.reset();
        self.rev = data.rev;
        self.meta = data.meta;
        let mut list = data.nodes;
        list.sort_by_key(|n| n.path.len());
        for n in list {
            if n.path == "/" {
                continue;
            }
            self.insert(n);
        }
    }

    pub fn to_json(&self) -> IndexJson {
        // parents before children (stable and easy to diff)
        let mut nodes: Vec<Node> = self.nodes.values().cloned().collect();
        nodes.sort_by(|a, b| a.path.len().cmp(&b.path.len()).then_with(|| a.path.cmp(&b.path)));
        IndexJson {
            app: Some("teledisk".into()),
            version: Some(1),
            rev: self.rev,
            saved_at: Some(now_ms()),
            nodes,
            meta: self.meta.clone(),
        }
    }

    /// Synchronous write through a temp file (startup, merges and shutdown).
    pub fn save_now(&self) -> std::io::Result<()> {
        write_atomic(&self.file, &serde_json::to_vec(&self.to_json())?)
    }

    fn insert(&mut self, node: Node) {
        self.mudou();
        let k = key_of(&node.path);
        let parent = parent_of(&node.path);
        let pk = key_of(&parent);
        if !self.nodes.contains_key(&pk) {
            let _ = self.mkdirp_inner(&parent);
        }
        if node.is_dir() && !self.children.contains_key(&k) {
            self.children.insert(k.clone(), HashSet::new());
        }
        self.nodes.insert(k.clone(), node);
        self.children.entry(pk).or_default().insert(k);
    }

    pub fn get(&self, p: &str) -> Option<&Node> {
        self.nodes.get(&key_of(p))
    }

    pub fn list(&self, p: &str) -> Vec<&Node> {
        match self.children.get(&key_of(p)) {
            Some(set) => set.iter().filter_map(|k| self.nodes.get(k)).collect(),
            None => Vec::new(),
        }
    }

    fn mkdirp_inner(&mut self, p: &str) -> Result<(), FsError> {
        let n = norm(p);
        if n == "/" {
            return Ok(());
        }
        if let Some(e) = self.get(&n) {
            return if e.is_dir() { Ok(()) } else { err(Kind::NotDir, "A file with that name already exists") };
        }
        self.mkdirp_inner(&parent_of(&n))?;
        self.insert(Node::dir(n, now_ms()));
        self.rev += 1;
        Ok(())
    }

    /// Creates a folder and its parents (no error if it exists).
    pub fn mkdirp(&mut self, p: &str) -> Result<(), FsError> {
        self.mkdirp_inner(p)
    }

    pub fn mkdir(&mut self, p: &str) -> Result<(), FsError> {
        let n = norm(p);
        if self.get(&n).is_some() {
            return err(Kind::Exists, "Already exists");
        }
        match self.get(&parent_of(&n)) {
            Some(par) if par.is_dir() => {}
            _ => return err(Kind::NotFound, "Parent folder does not exist"),
        }
        self.mkdirp_inner(&n)?;
        self.changed();
        Ok(())
    }

    /// Writes/updates a file. Returns the old parts (to delete on Telegram if they become orphans).
    pub fn put_file(&mut self, p: &str, size: u64, parts: Vec<Part>, mtime: Option<i64>) -> Result<Vec<Part>, FsError> {
        let n = norm(p);
        match self.get(&parent_of(&n)) {
            Some(par) if par.is_dir() => {}
            _ => return err(Kind::NotFound, "Parent folder does not exist"),
        }
        let now = now_ms();
        let old = self.get(&n).cloned();
        if let Some(o) = &old {
            if o.is_dir() {
                return err(Kind::IsDir, "It is a folder");
            }
        }
        let node = Node {
            path: old.as_ref().map(|o| o.path.clone()).unwrap_or(n.clone()),
            kind: "file".into(),
            size: Some(size as i64),
            parts: Some(parts),
            mtime: mtime.unwrap_or(now),
            ctime: Some(old.as_ref().and_then(|o| o.ctime).unwrap_or(now)),
            extra: Map::new(),
        };
        if old.is_some() {
            self.nodes.insert(key_of(&n), node);
        } else {
            self.insert(node);
        }
        self.changed();
        Ok(old.map(|o| o.parts.unwrap_or_default()).unwrap_or_default())
    }

    fn subtree(&self, key: &str, out: &mut Vec<String>) {
        out.push(key.to_string());
        if let Some(set) = self.children.get(key) {
            for c in set {
                self.subtree(c, out);
            }
        }
    }

    /// Removes a file or folder (recursively). Returns all the parts removed.
    pub fn remove(&mut self, p: &str) -> Result<Vec<Part>, FsError> {
        let k = key_of(p);
        if k == "/" {
            return err(Kind::Perm, "Cannot delete the root");
        }
        let Some(node) = self.nodes.get(&k) else { return err(Kind::NotFound, "Not found") };
        let parent = key_of(&parent_of(&node.path));
        let mut keys = Vec::new();
        self.subtree(&k, &mut keys);
        let mut removed = Vec::new();
        for key in keys {
            if let Some(nd) = self.nodes.remove(&key) {
                removed.extend(nd.parts.unwrap_or_default());
            }
            self.children.remove(&key);
        }
        if let Some(s) = self.children.get_mut(&parent) {
            s.remove(&k);
        }
        self.changed();
        Ok(removed)
    }

    /// Moves/renames. Only touches the index: nothing is re-uploaded.
    pub fn move_(&mut self, from: &str, to: &str, overwrite: bool) -> Result<Vec<Part>, FsError> {
        let Some(src) = self.get(from).cloned() else { return err(Kind::NotFound, "Source does not exist") };
        let dst = norm(to);
        let (kf, kd) = (key_of(from), key_of(&dst));
        if kd == kf && src.path == dst {
            return Ok(Vec::new());
        }
        if kd != kf && (kd.clone() + "/").starts_with(&(kf.clone() + "/")) {
            return err(Kind::Inval, "Cannot move into itself");
        }
        // overwriting a folder that contains the source would delete the source itself
        if kd != kf && dentro_de(from, &dst) {
            return err(Kind::Inval, "Cannot overwrite a folder with something inside it");
        }
        match self.get(&parent_of(&dst)) {
            Some(par) if par.is_dir() => {}
            _ => return err(Kind::NotFound, "Destination folder does not exist"),
        }
        let mut removed = Vec::new();
        if self.get(&dst).is_some() && kd != kf {
            if !overwrite {
                return err(Kind::Exists, "Destination exists");
            }
            removed = self.remove(&dst)?;
        }
        let mut keys = Vec::new();
        self.subtree(&kf, &mut keys);
        let items: Vec<Node> = keys.iter().filter_map(|k| self.nodes.get(k).cloned()).collect();
        for k in &keys {
            self.nodes.remove(k);
            self.children.remove(k);
        }
        if let Some(s) = self.children.get_mut(&key_of(&parent_of(&src.path))) {
            s.remove(&kf);
        }
        let src_len = src.path.len();
        for mut nd in items {
            nd.path = format!("{}{}", dst, &nd.path[src_len..]);
            self.insert(nd);
        }
        self.changed();
        Ok(removed)
    }

    pub fn copy(&mut self, from: &str, to: &str, overwrite: bool) -> Result<Vec<Part>, FsError> {
        let Some(src) = self.get(from).cloned() else { return err(Kind::NotFound, "Source does not exist") };
        let dst = norm(to);
        if dentro_de(&dst, from) || dentro_de(from, &dst) {
            return err(Kind::Inval, "Cannot copy a file or folder onto or into itself");
        }
        let mut removed = Vec::new();
        if self.get(&dst).is_some() {
            if !overwrite {
                return err(Kind::Exists, "Destination exists");
            }
            removed = self.remove(&dst)?;
        }
        let mut keys = Vec::new();
        self.subtree(&key_of(from), &mut keys);
        let items: Vec<Node> = keys.iter().filter_map(|k| self.nodes.get(k).cloned()).collect();
        let src_len = src.path.len();
        for mut nd in items {
            nd.path = format!("{}{}", dst, &nd.path[src_len..]);
            self.insert(nd); // the copy shares the same messages (no re-upload)
        }
        self.changed();
        Ok(removed)
    }

    /// Messages still used by some file (copies share messages).
    pub fn used_tags(&mut self) -> &HashSet<String> {
        if self.usados.is_none() {
            let mut s = HashSet::new();
            for n in self.nodes.values() {
                for p in n.parts() {
                    s.insert(p.tag());
                }
            }
            self.usados = Some(s);
        }
        self.usados.as_ref().unwrap()
    }

    pub fn stats(&mut self) -> Stats {
        if let Some(s) = self.stats {
            return s;
        }
        let mut s = Stats::default();
        for n in self.nodes.values() {
            if n.is_dir() {
                s.dirs += 1;
            } else {
                s.files += 1;
                s.bytes += n.size();
            }
        }
        s.dirs = s.dirs.saturating_sub(1);
        self.stats = Some(s);
        s
    }

    pub fn files(&self) -> impl Iterator<Item = &Node> {
        self.nodes.values().filter(|n| !n.is_dir())
    }

    /// Replaces part `i` of the file at `p` (a file moved to another channel). Returns the old part.
    pub fn trocar_parte(&mut self, p: &str, i: usize, nova: Part) -> Option<Part> {
        let n = self.nodes.get_mut(&key_of(p))?;
        let parts = n.parts.as_mut()?;
        let velha = std::mem::replace(parts.get_mut(i)?, nova);
        self.changed();
        Some(velha)
    }
}

/// Writes a file through a temp file + rename, so a crash never leaves half a file.
pub fn write_atomic(file: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(d) = file.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = file.with_extension("tmp");
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, file)
}

/// An index backup never expands beyond this (guards against a corrupt or hostile file).
pub const INDEX_MAX: u64 = 512 * 1024 * 1024;

/// Index backups in the channel are gzip (magic 1f 8b); older ones are plain JSON.
pub fn parse_backup(buf: &[u8]) -> anyhow::Result<IndexJson> {
    use std::io::Read;
    if buf.len() > 2 && buf[0] == 0x1f && buf[1] == 0x8b {
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(buf).take(INDEX_MAX + 1).read_to_end(&mut out)?;
        if out.len() as u64 > INDEX_MAX {
            anyhow::bail!("index backup too large");
        }
        Ok(serde_json::from_slice(&out)?)
    } else {
        Ok(serde_json::from_slice(buf)?)
    }
}

/// Compresses an index for the backup in the channel.
pub fn gzip_json(j: &IndexJson) -> anyhow::Result<Vec<u8>> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    serde_json::to_writer(&mut e, j)?;
    Ok(e.finish()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(id: i64, size: i64) -> Part {
        Part { msg_id: id, size, chat: None, dono: None, thumb: None, cx: None, extra: Map::new() }
    }

    #[test]
    fn paths() {
        assert_eq!(norm("a\\b/../c/./d/"), "/a/c/d");
        assert_eq!(parent_of("/a/b"), "/a");
        assert_eq!(parent_of("/a"), "/");
        assert_eq!(base_of("/a/b.txt"), "b.txt");
        assert!(dentro_de("/A/b", "/a"));
        assert!(!dentro_de("/ab", "/a"));
    }

    #[test]
    fn tree_ops() {
        let mut ix = IndexStore::new("x.json");
        ix.mkdir("/Docs").unwrap();
        ix.put_file("/Docs/a.txt", 5, vec![part(1, 5)], None).unwrap();
        assert_eq!(ix.stats(), Stats { files: 1, dirs: 1, bytes: 5 });
        assert!(ix.mkdir("/Docs").is_err());
        ix.copy("/Docs", "/Copy", false).unwrap();
        assert!(ix.get("/copy/A.TXT").is_some());
        // copy/move onto or into itself must fail and leave the source alone
        assert_eq!(ix.copy("/Docs", "/Docs/x", true).unwrap_err().kind, Kind::Inval);
        assert_eq!(ix.move_("/Docs/a.txt", "/Docs", true).unwrap_err().kind, Kind::Inval);
        ix.move_("/Docs", "/Moved", false).unwrap();
        assert!(ix.get("/Docs").is_none() && ix.get("/Moved/a.txt").is_some());
        let removed = ix.remove("/Moved").unwrap();
        assert_eq!(removed.len(), 1);
        assert!(ix.used_tags().contains("tdc:1")); // still used by the copy
    }

    #[test]
    fn json_roundtrip_keeps_unknown_fields() {
        let src = r#"{"app":"teledisk","version":1,"rev":7,"nodes":[
            {"path":"/","type":"dir","mtime":1,"ctime":1},
            {"path":"/A","type":"dir","mtime":2,"ctime":2},
            {"path":"/A/f.bin","type":"file","size":10,"parts":[{"msgId":3,"size":10,"chat":{"type":"channel","id":"55","hash":"-9"},"dono":true,"cx":"AAAA","novo":1}],"mtime":1700000000000.0,"ctime":3}
        ],"meta":{"cifra":{"v":1},"pastas":{"/a":{"x":1}}}}"#;
        let mut ix = IndexStore::new("x.json");
        ix.from_json(serde_json::from_str(src).unwrap());
        let f = ix.get("/a/F.BIN").unwrap();
        assert_eq!(f.mtime, 1700000000000);
        assert_eq!(f.parts()[0].tag(), "c55:3");
        assert_eq!(f.parts()[0].extra.get("novo"), Some(&Value::from(1)));
        let out = serde_json::to_value(ix.to_json()).unwrap();
        assert_eq!(out["meta"]["pastas"]["/a"]["x"], 1);
        assert_eq!(out["rev"], 7);
    }
}
