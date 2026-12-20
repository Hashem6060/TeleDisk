//! The Rust version must read what the JS version writes (same channel, same index, same encryption).
//! Fixtures were made by the JS implementation (old Electron edition, now retired) and are kept frozen.
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use serde_json::Value;
use teledisk_core::{cifra, index, merge};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/js-compat.json")).unwrap()
}

#[test]
fn opens_js_vault_and_decrypts_js_files() {
    let f = fixture();
    let cofre: cifra::Cofre = serde_json::from_value(f["cofre"].clone()).unwrap();
    let k = cifra::abrir_cofre(&cofre, f["senha"].as_str().unwrap()).unwrap();
    assert_eq!(B64.encode(k), f["chave"].as_str().unwrap());
    assert_eq!(cifra::id_chave(&k), f["idChave"].as_str().unwrap());
    assert!(cifra::abrir_cofre(&cofre, "wrong-password").is_err());
    let plain = B64.decode(f["plain"].as_str().unwrap()).unwrap();
    let enc = B64.decode(f["enc"].as_str().unwrap()).unwrap();
    let iv = f["iv"].as_str().unwrap();
    for (a, b) in [(0usize, enc.len()), (17, 1000), (1048, 65000), (69999, 70000)] {
        let mut part = enc[a..b].to_vec();
        cifra::aplicar_ctr(&k, iv, a as u64, &mut part).unwrap();
        assert_eq!(part, &plain[a..b], "range {a}..{b}");
    }
}

#[test]
fn merge_matches_js() {
    let f = fixture();
    let m = &f["merge"];
    let p = |k: &str| -> index::IndexJson { serde_json::from_value(m[k].clone()).unwrap() };
    let (out, igual) = merge::mesclar(Some(&p("base")), &p("local"), &p("remoto"));
    let js = p("merged");
    let paths = |j: &index::IndexJson| { let mut v: Vec<_> = j.nodes.iter().map(|n| (n.path.clone(), n.parts()[0].msg_id)).collect(); v.sort(); v };
    assert_eq!(paths(&out), paths(&js));
    assert_eq!(igual, m["igual"].as_bool().unwrap());
    assert_eq!(out.rev, js.rev);
    assert_eq!(out.meta.get("cifra"), js.meta.get("cifra"));
}

#[test]
fn reads_js_backup() {
    let f = fixture();
    let gz = B64.decode(f["backupGz"].as_str().unwrap()).unwrap();
    let j = index::parse_backup(&gz).unwrap();
    assert_eq!(j.nodes.len(), 3);
    let again = index::parse_backup(&index::gzip_json(&j).unwrap()).unwrap();
    assert_eq!(again.nodes.len(), 3);
}
